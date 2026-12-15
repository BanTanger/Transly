//! Thin command decoders over the canonical Job host.
//!
//! The driver and the Tauri bridge call the same functions. No command owns
//! business state: it deserializes frozen DTOs, calls one Job function and
//! serializes the frozen result. Unknown names are refused, never ignored.

use serde::Deserialize;
use serde_json::Value;

use transly_core::{ApiError, ErrorCode, Id, JobState, JobSummary, Pipeline};

use crate::jobs::edit;
use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::store_ext;
use crate::jobs::text;
use crate::jobs::types::{
    CreateAudioJobArgs, CreateImageJobArgs, CreateJobArgs, CreatePdfJobArgs, CreateSubtitleJobArgs,
    CreateTextJobArgs, CreateWebJobArgs,
    EditSourceArgs, ExportDocumentArgs,
    JobIdArgs, ListJobsArgs, ListSegmentsArgs, ListTextBlocksArgs, ReadTextRangeArgs,
    ReorderArgs, RetranslateArgs, SelectTranslationArgs, SubmitManualArgs,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentIdArgs {
    document_id: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobWarningsArgs {
    job_id: Id,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default = "default_limit")]
    limit: u32,
}

fn default_limit() -> u32 {
    50
}

/// Handle one product command. Names and payloads are the frozen command table.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    macro_rules! call {
        ($ty:ty, $func:path) => {
            decode::<$ty>(arguments)
                .and_then(|args| $func(host, args).map_err(|failure| failure.to_api()))
                .and_then(to_value)
        };
    }
    match command {
        "create_text_job" => call!(CreateTextJobArgs, text::create_text_job),
        "create_pdf_job" => call!(CreatePdfJobArgs, text::create_pdf_job),
        "create_subtitle_job" => call!(CreateSubtitleJobArgs, text::create_subtitle_job),
        "create_web_job" => call!(CreateWebJobArgs, text::create_web_job),
        "create_audio_job" => call!(CreateAudioJobArgs, text::create_audio_job),
        "create_image_job" => call!(CreateImageJobArgs, text::create_image_job),
        "create_job" => call!(CreateJobArgs, text::create_job),
        "get_job" => call!(JobIdArgs, text::get_job),
        "cancel_job" => call!(JobIdArgs, cancel_job),
        "resume_job" => call!(JobIdArgs, resume_job),
        "delete_job" => call!(JobIdArgs, delete_job),
        "list_jobs" => decode::<ListJobsArgs>(arguments)
            .and_then(|args| edit::list_jobs(host, args).map_err(|failure| failure.to_api())),
        "get_document" => decode::<DocumentIdArgs>(arguments)
            .and_then(|args| {
                host.db.get_document(&args.document_id).map_err(|error| {
                    let failure: crate::jobs::JobFailure = error.into();
                    failure.to_api()
                })
            })
            .and_then(to_value),
        "list_segments" => call!(ListSegmentsArgs, edit::list_segments),
        "list_text_blocks" => call!(ListTextBlocksArgs, edit::list_text_blocks),
        "read_text_range" => call!(ReadTextRangeArgs, edit::read_text_range),
        "edit_source" => call!(EditSourceArgs, edit::edit_source),
        "submit_manual_translation" => call!(SubmitManualArgs, edit::submit_manual),
        "reorder_segments" => call!(ReorderArgs, edit::reorder_segments),
        "select_translation" => call!(SelectTranslationArgs, edit::select_translation),
        "retranslate" => call!(RetranslateArgs, text::retranslate),
        "export_document" => call!(ExportDocumentArgs, text::export_document),
        "list_job_warnings" => decode::<JobWarningsArgs>(arguments)
            .and_then(|args| {
                edit::list_job_warnings(
                    host,
                    JobIdArgs { job_id: args.job_id },
                    args.cursor,
                    args.limit,
                )
                .map_err(|failure| failure.to_api())
            })
            .and_then(to_value),
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

fn cancel_job(host: &Host, args: JobIdArgs) -> Result<JobSummary, crate::jobs::JobFailure> {
    let mut job = host
        .db
        .get_job_entity(&args.job_id)
        .map_err(crate::jobs::JobFailure::from)?;
    if job.state.is_terminal() {
        return host
            .db
            .get_job(&args.job_id)
            .map_err(crate::jobs::JobFailure::from);
    }
    job.cancel_requested = true;
    if job.state == JobState::Queued && host.cancel_pending_local(&args.job_id) {
        crate::jobs::worker::finish(host, &mut job, JobState::Cancelled, None);
        return host.db.get_job(&args.job_id).map_err(crate::jobs::JobFailure::from);
    }
    if job.state == JobState::Queued || job.state == JobState::Running {
        job.state = JobState::Cancelling;
    }
    job.updated_at = crate::jobs::util::now();
    job.event_seq = job.event_seq.saturating_add(1);
    let generation = job.generation;
    let stage = job.stage;
    host.db
        .update_job(job, generation)
        .map_err(crate::jobs::JobFailure::from)?;
    host.cancel_token(&args.job_id);
    let mut event = crate::logging::LogEvent::new("info", "jobs", "cancel_requested");
    event.job_id = Some(args.job_id.as_str().to_owned());
    event.stage = Some(stage.as_str());
    crate::logging::log_event(event);
    host.db
        .get_job(&args.job_id)
        .map_err(crate::jobs::JobFailure::from)
}

fn delete_job(host: &Host, args: JobIdArgs) -> Result<JobSummary, crate::jobs::JobFailure> {
    let job = host
        .db
        .get_job_entity(&args.job_id)
        .map_err(crate::jobs::JobFailure::from)?;
    if matches!(
        job.state,
        JobState::Queued | JobState::Running | JobState::Cancelling
    ) {
        let _ = cancel_job(
            host,
            JobIdArgs {
                job_id: args.job_id.clone(),
            },
        )?;
    }
    store_ext::hide_job(host.db.as_ref(), &args.job_id).map_err(crate::jobs::JobFailure::from)?;
    host.db
        .get_job(&args.job_id)
        .map_err(crate::jobs::JobFailure::from)
}

fn resume_job(host: &Host, args: JobIdArgs) -> Result<JobSummary, crate::jobs::JobFailure> {
    let mut job = host
        .db
        .get_job_entity(&args.job_id)
        .map_err(crate::jobs::JobFailure::from)?;
    match job.state {
        JobState::Interrupted | JobState::Failed | JobState::Cancelled => {}
        _ => return Err(crate::jobs::JobFailure::conflict("job.not_resumable")),
    }
    if matches!(job.pipeline, Pipeline::VideoLink | Pipeline::WebLink)
        && host.video_ref(&job.id).is_none()
    {
        return Err(crate::jobs::JobFailure::new(
            ErrorCode::SourceUnavailable,
            "job.source_reacquire_required",
            false,
        ));
    }
    job.state = JobState::Queued;
    job.stage = job.checkpoint.stage;
    job.error = None;
    job.terminal_outcome = None;
    job.cancel_requested = false;
    job.finished_at = None;
    let expected_generation = job.generation;
    job.attempt = job.attempt.saturating_add(1);
    job.generation = job.generation.saturating_add(1);
    job.event_seq = job.event_seq.saturating_add(1);
    job.updated_at = crate::jobs::util::now();
    let id = job.id.clone();
    host.db
        .update_job(job, expected_generation)
        .map_err(crate::jobs::JobFailure::from)?;
    host.enqueue(id);
    host.db
        .get_job(&args.job_id)
        .map_err(crate::jobs::JobFailure::from)
}

fn decode<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments).map_err(|_| {
        api_error(
            ErrorCode::InvalidArgument,
            "command.invalid_arguments",
            false,
        )
    })
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|_| {
        api_error(
            ErrorCode::InternalError,
            "command.serialize",
            false,
        )
    })
}
