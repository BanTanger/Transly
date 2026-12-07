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
pub mod backup;
pub mod database;
pub mod model_license;
pub mod portable;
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
pub use backup::{
    apply_pending_restore, clear_pending_restore, injected_backup_fault, injected_restore_fault,
    list_backups, read_pending_restore, restore_backup, restore_backup_with_fault,
    verify_backup, write_pending_restore, BackupAsset, BackupFaultHook, BackupFaultPoint,
    BackupManifest, BackupReport, BackupSummary, PendingRestore, RestoreFaultHook,
    RestoreFaultPoint, RestoreReport, VerifyReport, PENDING_RESTORE_FILE,
};
pub use portable::{
    delete_glossary_term, export_glossary, export_history, export_settings, history_snapshot_digest,
    import_glossary, import_history, import_settings, list_glossary_terms, list_history,
    parse_glossary, parse_history, parse_settings, upsert_glossary_term, GlossaryConflict,
    GlossaryImportReport, HistoryImportReport, HistorySummary, SettingsImportReport,
    HISTORY_FIRST_SCREEN, MAX_FILE_BYTES, MAX_FIELD_BYTES, MAX_RECORDS,
};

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
