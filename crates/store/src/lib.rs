#![forbid(unsafe_code)]
//! Canonical SQLite persistence for Transly.
//!
//! - `database` owns the schema, the single writer thread, the read-only
//!   connection pool, migrations and the typed writer transactions.
//! - `queries` owns the projections from `docs/design/15-data-model.md` §2.9:
//!   summaries, cursor pagination and Unicode-scalar text ranges.
//!
//! The application owns the long-lived data-root lock. Open one `Database` per
//! process; T06 and T10 build on `Database::write` / `WriterTx` and never open
//! their own writable connection.

pub mod database;
pub mod queries;

pub use database::{
    builtin_migrations, Database, Migration, OpenReport, SegmentRevision, SettingsRecord,
    StoreError, WriterTx, CURRENT_SCHEMA_VERSION,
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
