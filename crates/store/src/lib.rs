#![forbid(unsafe_code)]
//! Canonical SQLite persistence for Transly.
//!
//! - `database` owns the schema, the single writer thread, the read-only
//!   connection pool, migrations and the typed writer transactions.
//! - `queries` owns the projections from `docs/design/15-data-model.md` §2.9:
//!   summaries, cursor pagination and Unicode-scalar text ranges.
//! - `assets` owns the data-root layout, authorized picker copies, same-directory
//!   `.part` staging, opaque per-Job file grants and orphan cleanup.
//! - `units` owns the single-transaction commit of one unit's Translations,
//!   cues, Assets and the Job checkpoint.
//!
//! The application owns the long-lived data-root lock. Open one `Database` per
//! process; T06 and T10 build on `Database::write` / `WriterTx` and never open
//! their own writable connection.

pub mod assets;
pub mod database;
pub mod model_license;
pub mod queries;
pub mod units;

pub use database::{
    builtin_migrations, Database, Migration, OpenReport, SegmentRevision, SettingsRecord,
    StoreError, WriterTx, CURRENT_SCHEMA_VERSION,
};
pub use assets::{
    AssetError, Assets, AuthorizedDirectory, AuthorizedFile, ExportFile, FaultHook, FaultPoint,
    FileGrants, GrantError,
    GrantId, InputAssetSpec, OrphanReport, PreparedFile, StagedFile,
};
pub use units::{AssetContent, CommitOutcome, UnitAsset, UnitCommit};
pub use model_license::{LicenseDeclaration, ModelLicenseAcceptance};

/// Convenience aliases used by the app and pipeline layers.
pub type Db = Database;
pub type Store = Database;
pub use queries::{
    document_summary, execution_fingerprint, execution_parameters, fetch, glossary_fingerprint,
    job_summary, list_history_items,
    list_job_warnings, list_segments, list_text_blocks, read_text_range, HistoryItemPage,
    HistoryItemSummary, TextBlockPage, MAX_PAGE_ITEMS, MAX_RANGE_BYTES, MIN_RANGE_BYTES,
    PAGE_UTF8_BUDGET, TEXT_REF_THRESHOLD,
};
