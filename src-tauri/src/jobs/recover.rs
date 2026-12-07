//! Startup recovery for the canonical Job store.
//!
//! A clean shutdown leaves `queued` work that must run again, and any Job that
//! was mid-stage must not pretend it still has a worker. Ownership is a single
//! row write per Job; the engine and provider calls of the previous process are
//! already gone, so no callback can resurrect them.

use std::sync::Arc;

use transly_core::{ApiError, Id, JobState, Stage, TerminalOutcome};
use transly_store::{Database, StoreError};

use crate::jobs::error::JobFailure;
use crate::jobs::host::Host;
use crate::jobs::util::now;

/// Interrupt every Job that claimed a running stage. `queued` Jobs are left for
/// [`JobHost::open`](crate::jobs::host::JobHost::open) to enqueue again; a
/// `cancelling` Job finishes as `cancelled` with its terminal transition
/// (`stage=cleanup`, `finished_at`, `terminal_outcome`) exactly as the worker's
/// `finish` would, so a Job never sticks in a half-written terminal state.
pub(crate) fn interrupt_stale(host: &Arc<Host>) -> Result<(), ApiError> {
    let ids = nonterminal_job_ids(host.db.as_ref()).map_err(|error| {
        let failure = JobFailure::from(error);
        failure.to_api()
    })?;
    for id in ids {
        let database = Arc::clone(&host.db);
        let at = now();
        let job_id = id.clone();
        let cancelled: bool = database
            .write(move |tx| {
                let Some(mut job) = tx.job(&job_id)? else {
                    return Ok(false);
                };
                let next = match job.state {
                    JobState::Running => JobState::Interrupted,
                    JobState::Cancelling => JobState::Cancelled,
                    _ => return Ok(false),
                };
                job.state = next;
                job.cancel_requested = true;
                if next == JobState::Cancelled {
                    job.stage = Stage::Cleanup;
                    job.finished_at = Some(at.clone());
                    job.terminal_outcome = Some(TerminalOutcome::Cancelled);
                }
                job.event_seq = job.event_seq.saturating_add(1);
                job.updated_at = at.clone();
                tx.update_job(&job, job.generation)?;
                Ok(next == JobState::Cancelled)
            })
            .map_err(|error| {
                let failure = JobFailure::from(error);
                failure.to_api()
            })?;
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

fn nonterminal_job_ids(database: &Database) -> Result<Vec<Id>, StoreError> {
    database.read(|connection| {
        let mut statement = connection.prepare(
            "SELECT id FROM job
             WHERE state IN ('running','cancelling')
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
