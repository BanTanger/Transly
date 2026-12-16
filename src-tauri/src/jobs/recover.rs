//! Startup recovery for the canonical Job store.
//!
//! The old worker and its in-memory link inputs are gone. Recover the affected
//! rows before the new worker can claim any queued work.

use std::sync::Arc;

use transly_core::{ApiError, Id, JobState, Stage, TerminalOutcome};
use transly_store::{Database, StoreError};

use crate::jobs::error::JobFailure;
use crate::jobs::host::Host;
use crate::jobs::util::now;

/// Interrupt unfinished runs and queued links. Only a cancellation is terminal
/// and discards its temporary recording.
pub(crate) fn interrupt_stale(host: &Arc<Host>) -> Result<(), ApiError> {
    let ids = stale_job_ids(host.db.as_ref()).map_err(|error| {
        let failure = JobFailure::from(error);
        failure.to_api()
    })?;
    for id in ids {
        let database = Arc::clone(&host.db);
        let at = now();
        let job_id = id.clone();
        let (cancelled, video) = database
            .write(move |tx| {
                let Some(mut job) = tx.job(&job_id)? else {
                    return Ok((false, false));
                };
                let next = match job.state {
                    JobState::Running | JobState::Queued => JobState::Interrupted,
                    JobState::Interrupted if job.error.as_ref().is_some_and(|error| {
                        error.details.model_download.is_some() || error.details.model_install_error.is_some()
                    }) => JobState::Interrupted,
                    JobState::Cancelling => JobState::Cancelled,
                    _ => return Ok((false, false)),
                };
                job.state = next;
                job.cancel_requested = next == JobState::Cancelled;
                // A link prompt without its in-memory input cannot be approved.
                if next == JobState::Cancelled || matches!(job.pipeline,
                    transly_core::Pipeline::VideoLink | transly_core::Pipeline::WebLink)
                {
                    job.error = None;
                }
                if next == JobState::Cancelled {
                    job.stage = Stage::Cleanup;
                    job.finished_at = Some(at.clone());
                    job.terminal_outcome = Some(TerminalOutcome::Cancelled);
                } else {
                    job.finished_at = None;
                    job.terminal_outcome = None;
                }
                job.event_seq = job.event_seq.saturating_add(1);
                job.updated_at = at;
                tx.update_job(&job, job.generation)?;
                Ok((next == JobState::Cancelled, job.pipeline == transly_core::Pipeline::VideoLink))
            })
            .map_err(|error| {
                let failure = JobFailure::from(error);
                failure.to_api()
            })?;
        if video {
            crate::jobs::worker::release_video_source(host, &id);
        }
        // A cancelled Job's unsaved `job_temp` recording is deleted here, exactly
        // as the worker's `finish` would on a clean cancellation, so a crash
        // restart never leaks the row or the WAV.
        if cancelled {
            let _ = host.delete_job_temp_assets(&id);
        }
    }
    Ok(())
}

/// Jobs a restarted process may safely run again.
pub(crate) fn queued_job_ids(database: &Database) -> Result<Vec<Id>, ApiError> {
    let ids = database
        .read(|connection| {
            let mut statement =
                connection.prepare("SELECT id FROM job WHERE state = 'queued' ORDER BY created_at, id")?;
            let mut rows = statement.query([])?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next()? {
                ids.push(Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?);
            }
            Ok(ids)
        })
        .map_err(|error| {
            let failure = JobFailure::from(error);
            failure.to_api()
        })?;
    Ok(ids)
}

fn stale_job_ids(database: &Database) -> Result<Vec<Id>, StoreError> {
    database.read(|connection| {
        let mut statement = connection.prepare(
            "SELECT id FROM job
             WHERE state IN ('running','cancelling')
                OR (state = 'queued' AND pipeline IN ('web_link','video_link'))
                OR (state = 'interrupted' AND pipeline IN ('web_link','video_link') AND error_json IS NOT NULL)
             ORDER BY updated_at, id",
        )?;
        let mut rows = statement.query([])?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next()? {
            ids.push(Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?);
        }
        Ok(ids)
    })
}
