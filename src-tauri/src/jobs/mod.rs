//! Canonical Job service for the text pipeline (T10).
//!
//! One [`JobHost`] owns the Rust-side job runtime: the canonical `Database` and
//! `Assets`, the single engine supervisor, the frozen provider credential and
//! the fixed [`StageDispatch`] seam. Commands in
//! `src-tauri/src/commands/jobs.rs` are thin decoders over this module, and the
//! developer driver calls the same functions through [`JobHost::invoke`].
//!
//! Business rules implemented here (not in the dispatcher):
//! - idempotent creation by `client_request_id` with fingerprint conflict
//! - Segment identity derived from the durable `origin_locator`
//! - keyword screening before any model call, blocked slots as `[blocked]`
//! - sentence-window context, glossary fingerprint, input fingerprints
//! - atomic unit commits through `transly_store::Database::commit_unit`
//! - cancellation persisted before the network/engine request is cancelled
//! - startup interruption, explicit resume with checkpoint validation
//! - source edit / manual version / reorder / selection / retranslate
//! - atomic `json` export Assets and export-only resume
//!
//! The dispatcher only routes a stage to its fixed handler and returns a typed
//! `UnitOutput`; no business state lives there.

pub(crate) mod dispatch;
pub(crate) mod edit;
pub(crate) mod error;
pub(crate) mod export;
pub(crate) mod host;
pub(crate) mod keywords;
pub(crate) mod recover;
pub(crate) mod store_ext;
pub(crate) mod text;
pub(crate) mod types;
pub(crate) mod util;
pub(crate) mod worker;

pub use dispatch::{
    InputSubtype, ModelCallOutcome, StageCall, StageDispatch, StageFailure, StageObserver,
    TranslationRun,
};
pub use error::{api_error, JobFailure};
pub use export::{export_asset_id, export_file_name, export_relative_path};
pub use host::{
    EngineDiagnostics, JobHost, JobHostConfig, JobHostEvent, LocalRuntimeFactory,
    ModelCallObservation,
};
pub use keywords::{
    driver_blocked_sentence, keyword_rules_version, screen as screen_keywords,
    KeywordScreen, RULE_TABLE_VERSION,
};
pub use types::{AssetSummary, JobListPage};

use transly_core::{Job, JobSummary};

/// The frozen IPC projection of one Job entity.
pub(crate) fn job_summary_of(job: &Job) -> JobSummary {
    JobSummary {
        id: job.id.clone(),
        document_id: job.document_id.clone(),
        provider_profile_id: job.provider_profile_id.clone(),
        pipeline: job.pipeline,
        state: job.state,
        stage: job.stage,
        attempt: job.attempt,
        generation: job.generation,
        progress: job.progress.clone(),
        warnings_count: u32::try_from(job.warnings.len()).unwrap_or(u32::MAX),
        error: job.error.clone(),
        event_seq: job.event_seq,
        created_at: job.created_at.clone(),
        updated_at: job.updated_at.clone(),
    }
}
