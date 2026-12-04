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

mod dispatch;
mod edit;
mod error;
mod export;
mod host;
mod keywords;
mod recover;
mod store_ext;
mod text;
mod types;
mod util;
mod worker;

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
