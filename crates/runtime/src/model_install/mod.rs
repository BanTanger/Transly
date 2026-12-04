//! Model installation: space admission, locks, Range/ETag resume, member
//! verification, quarantine, receipt and the atomic staging-to-installed
//! rename (`docs/design/16-model-manager.md` §4, §5, §9 and §10).
//!
//! Module boundaries inside T08:
//!
//! * `state` owns the operation state machine and the six-state UI projection.
//! * `space` owns disk reservation (`remaining + max(10%, 512 MiB)` plus other
//!   active operations).
//! * `download` owns the real HTTPS transport, redirects, retries and partial
//!   file checkpoints.
//! * `receipt` owns `resume.json`, `receipt.json`, verification and the one
//!   atomic rename.
//! * `manager` wires admission, the file-slot budget, verification, quarantine
//!   and the completed-install event.
//!
//! The import module (`gguf`, `import`, `offline`) is registered next to these
//! modules and hands a `receipt::StagedInstall` to
//! `manager::ModelManager::install_staged`. Runtime never writes SQLite; the
//! app turns `receipt::CompletedInstall` into an `Asset(kind=model)`.

pub mod download;
pub mod error;
pub mod gguf;
pub mod import;
pub mod manager;
pub mod offline;
pub mod receipt;
pub mod space;
pub mod state;

pub use download::{
    is_strong_etag, mirror_url, ContentRange, FetchResult, HttpClient, MemberRequest,
    MemberTransfer, NetworkConfig, NetworkMode, NeverStop, NoopObserver, RetryPolicy,
    TransferControl, TransferObserver, MAX_REDIRECTS,
};
pub use error::{
    ModelError, CHECKSUM_MISMATCH, DISK_FULL, INCOMPLETE_SHARDS, LICENSE_REQUIRED,
    LICENSE_RESTRICTED, MANIFEST_INVALID, MODEL_IN_USE, NETWORK_OFFLINE, NETWORK_RETRY_EXHAUSTED,
    PATH_DENIED, SOURCE_CHANGED, SOURCE_NOT_FOUND, SOURCE_UNAUTHORIZED, TEMPLATE_UNSUPPORTED,
    UNSUPPORTED_MODEL,
};
pub use manager::{
    AssetReferences, CleanupOutcome, CleanupPlan, CleanupScope, DownloadRequest, ImportReservation,
    InstallOutcome, ManagerConfig, ModelManager, ReferenceProbe, RemovalOutcome, RemovalPlan,
    RootMigration, StartupScan,
};
pub use receipt::{
    check_license, digest_bytes, file_key, installed_dir, sha256_file, safe_join, staging_dir,
    sync_dir, sync_file, write_atomic, write_resume_at,
    CompletedInstall, FileHash, InstalledFile, InstalledModel, InstallWorkspace,
    LicenseAcceptanceRecord, MemberVerification, NoStructureCheck, Receipt, ResumeFile,
    ResumeIntent, ResumeMember, StagedFile, StagedInstall, StructureVerifier,
};
pub use space::{
    margin, required_free, FreeSpaceProbe, SpaceLedger, SpacePlan, SystemSpace, MIN_FREE_MARGIN,
};
pub use state::{
    project_ui, FilePosition, ModelErrorView, NoopSink, OperationControl, OperationKind,
    OperationPhase, OperationSnapshot, ProgressEvent, ProgressSink, UiState, PROGRESS_INTERVAL,
};
