//! Install orchestration: admission, reservation, locks, bounded downloads,
//! verification, receipt and the completed-install event.
//!
//! Runtime never writes SQLite. A verified installation produces
//! `CompletedInstall`, which the app stores as an `Asset(kind=model)`.
//! Downloads are paused by `models_pause`, retained by `models_cancel`, paused
//! on app exit, and never resumed automatically on the next launch.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::catalog::{
    admit, Catalog, Digest, FileMember, HardwareSnapshot, LicenseAcceptance, Manifest, Provenance,
};

use super::download::{
    mirror_url, FetchResult, HttpClient, NetworkConfig, RetryPolicy, TransferControl,
    TransferObserver,
};
use super::error::ModelError;
use super::receipt::{
    digest_bytes, file_key, installed_dir, sha256_file, staging_dir, sync_dir, sync_file,
    write_resume_at, CompletedInstall, InstallWorkspace, InstalledModel, LicenseAcceptanceRecord,
    MemberVerification, Receipt, ResumeFile, ResumeIntent, ResumeMember, StagedFile, StagedInstall,
    StructureVerifier,
};
use super::space::{FreeSpaceProbe, SpaceLedger, SpacePlan, SystemSpace};
use super::state::{
    FilePosition, NoopSink, OperationControl, OperationKind, OperationPhase, OperationSnapshot,
    ProgressSink, ProgressUpdate, Registry, UiState,
};

/// Configuration for one manager. Production wiring passes the real GGUF
/// verifier; tests may pass `NoStructureCheck` and still exercise real hashing
/// and real HTTP bytes.
pub struct ManagerConfig {
    pub client: HttpClient,
    pub verifier: Arc<dyn StructureVerifier>,
    pub sink: Arc<dyn ProgressSink>,
    pub space: Arc<dyn FreeSpaceProbe>,
    pub retry: RetryPolicy,
    pub network: NetworkConfig,
}

impl ManagerConfig {
    pub fn new(client: HttpClient, verifier: Arc<dyn StructureVerifier>) -> Self {
        Self {
            client,
            verifier,
            sink: Arc::new(NoopSink),
            space: Arc::new(SystemSpace),
            retry: RetryPolicy::default(),
            network: NetworkConfig::default(),
        }
    }

    pub fn with_sink(mut self, sink: Arc<dyn ProgressSink>) -> Self {
        self.sink = sink;
        self
    }

    pub fn with_space(mut self, space: Arc<dyn FreeSpaceProbe>) -> Self {
        self.space = space;
        self
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    pub fn with_network(mut self, network: NetworkConfig) -> Self {
        self.network = network;
        self
    }
}

/// `models_download`.
#[derive(Clone)]
pub struct DownloadRequest {
    pub catalog_id: String,
    /// Optional source filter (host or URL prefix). `None` uses every source in
    /// manifest order.
    pub source_id: Option<String>,
    pub intent_key: String,
    pub hardware: HardwareSnapshot,
    pub acceptance: Option<LicenseAcceptanceRecord>,
}

#[derive(Debug)]
pub struct InstallOutcome {
    pub operation: OperationSnapshot,
    pub completed: CompletedInstall,
}

/// References as the app knows them. The runtime cannot read SQLite; the app
/// supplies this callback for `models_remove_plan`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AssetReferences {
    pub provider_profiles: Vec<String>,
    pub job_ids: Vec<String>,
    pub active_jobs: Vec<String>,
}

pub trait ReferenceProbe: Send + Sync {
    fn references(&self, asset_id: &Uuid) -> Result<AssetReferences, ModelError>;
}

#[derive(Debug, Clone, Serialize)]
pub struct RemovalPlan {
    pub confirmation_token: String,
    pub asset_id: Uuid,
    pub bytes: u64,
    pub references: AssetReferences,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemovalOutcome {
    pub operation_id: Uuid,
    pub asset_id: Uuid,
    pub relative_path: String,
    pub bytes: u64,
    pub removed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupScope {
    Partials,
    Quarantine,
    Trash,
}

#[derive(Debug, Clone, Serialize)]
pub struct CleanupPlan {
    pub confirmation_token: String,
    pub scope: CleanupScope,
    pub files: Vec<String>,
    pub bytes: u64,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CleanupOutcome {
    pub scope: CleanupScope,
    pub files_removed: u64,
    pub bytes_removed: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StartupScan {
    pub installed: Vec<InstalledModel>,
    pub paused: Vec<OperationSnapshot>,
    pub unreadable: Vec<String>,
}

/// `models_migrate_root` outcome. `from` is the old root, which stays on disk
/// until the user deletes it deliberately; `to` is the root now in effect.
#[derive(Debug, Clone, Serialize)]
pub struct RootMigration {
    pub operation_id: Uuid,
    pub from: String,
    pub to: String,
    /// Asset ids whose `installed/<asset_id>` tree was copied and verified.
    pub models: Vec<String>,
    /// Paused operations whose staging partial was carried over.
    pub staging_operations: Vec<Uuid>,
    pub bytes: u64,
}

/// A reservation held while the import module copies files into staging.
pub struct ImportReservation {
    inner: Arc<ManagerInner>,
    operation_id: Uuid,
    catalog_id: String,
    manifest: Manifest,
    _lock: File,
}

impl ImportReservation {
    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }
}

impl Drop for ImportReservation {
    fn drop(&mut self) {
        // Releasing here covers success, failure and an abandoned caller. The
        // staging tree itself is never deleted implicitly.
        self.inner.space.release(self.operation_id);
    }
}

struct DownloadJob {
    manifest: Manifest,
    source_id: Option<String>,
    acceptance: Option<LicenseAcceptanceRecord>,
    /// Dependency operations that must reach `Installed` before this job
    /// fetches any member. A dependency that was already completely installed
    /// contributes no id.
    prerequisites: Vec<Uuid>,
}

enum WorkerOutcome {
    Installed(CompletedInstall),
    Stopped,
}

struct ManagerInner {
    /// The models root. It moves only through `migrate_root`, after every
    /// managed tree has been copied and verified under the target.
    models_root: RwLock<PathBuf>,
    catalog: Arc<Catalog>,
    verifier: Arc<dyn StructureVerifier>,
    registry: Arc<Registry>,
    space: Arc<SpaceLedger>,
    client: HttpClient,
    retry: RetryPolicy,
    network: NetworkConfig,
    slots: FileSlots,
    threads: Mutex<BTreeMap<Uuid, JoinHandle<()>>>,
    jobs: Mutex<BTreeMap<Uuid, DownloadJob>>,
    intent_lock: Mutex<()>,
    acceptances: Mutex<BTreeMap<Uuid, LicenseAcceptanceRecord>>,
    plans: Mutex<BTreeMap<String, Confirmation>>,
    closed: AtomicBool,
}

impl ManagerInner {
    fn root(&self) -> PathBuf {
        self.models_root
            .read()
            .map(|root| root.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    fn set_root(&self, root: PathBuf) {
        if let Ok(mut current) = self.models_root.write() {
            *current = root;
        }
    }

    /// Exclusive per-operation and per-asset lock file. The `File` must stay
    /// alive for the whole operation; dropping it releases the lock.
    fn acquire_lock(&self, key: &str) -> Result<File, ModelError> {
        let directory = self.root().join("locks");
        fs::create_dir_all(&directory).map_err(|source| ModelError::io(&directory, source))?;
        let path = directory.join(format!("{key}.lock"));
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|source| ModelError::io(&path, source))?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Err(ModelError::Locked(key.to_string()))
            }
            Err(source) => Err(ModelError::io(&path, source)),
        }
    }
}

pub struct ModelManager {
    inner: Arc<ManagerInner>,
}

impl ModelManager {
    /// `models_root` is the app-local `models` directory. Every managed path is
    /// built under it; nothing outside is read or written.
    pub fn new(
        models_root: impl Into<PathBuf>,
        catalog: Arc<Catalog>,
        config: ManagerConfig,
    ) -> Result<Self, ModelError> {
        let models_root = models_root.into();
        for directory in ["installed", "staging", "quarantine", "trash", "locks"] {
            let path = models_root.join(directory);
            fs::create_dir_all(&path).map_err(|source| ModelError::denied(&path, source))?;
        }
        let models_root =
            fs::canonicalize(&models_root).map_err(|source| ModelError::denied(&models_root, source))?;
        let registry = Arc::new(Registry::new(config.sink));
        let inner = Arc::new(ManagerInner {
            models_root: RwLock::new(models_root.clone()),
            catalog,
            verifier: config.verifier,
            registry,
            space: Arc::new(SpaceLedger::new(models_root, config.space)),
            client: config.client,
            retry: config.retry,
            network: config.network,
            slots: FileSlots::new(2),
            threads: Mutex::new(BTreeMap::new()),
            jobs: Mutex::new(BTreeMap::new()),
            intent_lock: Mutex::new(()),
            acceptances: Mutex::new(BTreeMap::new()),
            plans: Mutex::new(BTreeMap::new()),
            closed: AtomicBool::new(false),
        });
        let manager = Self { inner };
        manager.recover_staging()?;
        Ok(manager)
    }

    pub fn catalog(&self) -> &Catalog {
        &self.inner.catalog
    }

    pub fn models_root(&self) -> PathBuf {
        self.inner.root()
    }

    pub fn plan(&self, catalog_id: &str) -> Result<SpacePlan, ModelError> {
        let manifest = self.inner.catalog.require(catalog_id)?.clone();
        manifest.validate()?;
        self.inner.space.plan(manifest.size_bytes, 0)
    }

    pub fn operation(&self, operation_id: Uuid) -> Option<OperationSnapshot> {
        self.inner.registry.snapshot(operation_id)
    }

    pub fn operations(&self) -> Vec<OperationSnapshot> {
        self.inner.registry.list()
    }

    /// `models_download`. A repeated `intent_key` returns the same active
    /// operation. An already-installed aggregate returns a completed snapshot
    /// instead of downloading again.
    ///
    /// Catalog `dependencies` are started first as companion operations (#149).
    pub fn start_download(&self, request: DownloadRequest) -> Result<OperationSnapshot, ModelError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(ModelError::Worker("manager is shutting down".to_string()));
        }
        let manifest = self.inner.catalog.require(&request.catalog_id)?.clone();
        manifest.validate()?;
        self.start_missing_dependencies(&request)?;
        // `intent_key` is idempotent even when two commands arrive at once.
        let _intent = self
            .inner
            .intent_lock
            .lock()
            .map_err(|_| ModelError::Worker("intent lock poisoned".into()))?;
        if let Some(snapshot) = self.inner.registry.find_active_intent(&request.intent_key) {
            return Ok(snapshot);
        }
        let catalog_acceptance = match request.acceptance.as_ref() {
            Some(acceptance) => Some(LicenseAcceptance {
                catalog_id: acceptance.catalog_id.clone(),
                license_text_sha256: acceptance.license_text_sha256.clone(),
                accepted_at: transly_core::Time::try_from(
                    acceptance
                        .accepted_at
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                )
                .map_err(|_| ModelError::Worker("acceptance timestamp".to_string()))?,
                declaration: acceptance.declaration,
            }),
            None => None,
        };
        admit(
            &manifest,
            &self.inner.catalog,
            &request.hardware,
            catalog_acceptance.as_ref(),
        )?;
        if let Some(installed) = self.find_installed(&manifest.aggregate_sha256)? {
            if installed.complete {
                return self.completed_existing(&manifest, installed);
            }
        }

        let prerequisites = self.start_prerequisites(&manifest, Some(&request.hardware))?;
        self.begin_download(
            manifest,
            request.source_id,
            request.intent_key,
            request.acceptance,
            prerequisites,
        )
    }

    /// Starts one operation per dependency that is not completely installed and
    /// returns the ids this job waits on: its direct dependencies' operations.
    ///
    /// The intent key is `dependency:<catalog id>`, so a repeated
    /// `models_download` adopts a running dependency instead of restarting it.
    /// Dependencies install with no license acceptance of their own; a gate
    /// that still refuses is reported against the dependency's id.
    fn start_prerequisites(
        &self,
        manifest: &Manifest,
        hardware: Option<&HardwareSnapshot>,
    ) -> Result<Vec<Uuid>, ModelError> {
        let mut started: BTreeMap<String, Uuid> = BTreeMap::new();
        for dependency in self.inner.catalog.resolve_dependencies(&manifest.id)? {
            if self.installed_complete(&dependency.aggregate_sha256)? {
                continue;
            }
            let intent_key = format!("dependency:{}", dependency.id);
            let operation_id = match self.inner.registry.find_active_intent(&intent_key) {
                Some(snapshot) => snapshot.operation_id,
                None => {
                    if let Some(hardware) = hardware {
                        admit(dependency, &self.inner.catalog, hardware, None).map_err(
                            |error| ModelError::DependencyMissing {
                                catalog_id: dependency.id.clone(),
                                reason: error.to_string(),
                            },
                        )?;
                    }
                    let prerequisites = dependency
                        .dependencies
                        .iter()
                        .filter_map(|id| started.get(id).copied())
                        .collect();
                    self.begin_download(
                        dependency.clone(),
                        None,
                        intent_key,
                        None,
                        prerequisites,
                    )
                    .map_err(|error| ModelError::DependencyMissing {
                        catalog_id: dependency.id.clone(),
                        reason: error.to_string(),
                    })?
                    .operation_id
                }
            };
            started.insert(dependency.id.clone(), operation_id);
        }
        Ok(manifest
            .dependencies
            .iter()
            .filter_map(|id| started.get(id).copied())
            .collect())
    }

    /// Registers, reserves and starts one download operation. Admission belongs
    /// to the caller: the aggregate runs it in `start_download`, and a resumed
    /// operation was already admitted when it started.
    fn begin_download(
        &self,
        manifest: Manifest,
        source_id: Option<String>,
        intent_key: String,
        acceptance: Option<LicenseAcceptanceRecord>,
        prerequisites: Vec<Uuid>,
    ) -> Result<OperationSnapshot, ModelError> {
        let detail = if prerequisites.is_empty() {
            "downloading"
        } else {
            "prerequisites"
        };
        let operation_id = Uuid::now_v7();
        self.inner.space.reserve(operation_id, manifest.size_bytes, 0)?;
        let lock = match self.inner.acquire_lock(&format!("operation-{operation_id}")) {
            Ok(lock) => lock,
            Err(error) => {
                self.inner.space.release(operation_id);
                return Err(error);
            }
        };
        if let Err(error) =
            InstallWorkspace::create(&self.inner.root(), operation_id, manifest.clone())
        {
            self.inner.space.release(operation_id);
            return Err(error);
        }
        let control = Arc::new(OperationControl::default());
        let now = Utc::now();
        let snapshot = OperationSnapshot {
            operation_id,
            kind: OperationKind::Download,
            catalog_id: Some(manifest.id.clone()),
            manifest_id: Some(manifest.id.clone()),
            model_asset_id: None,
            intent_key: Some(intent_key.clone()),
            phase: OperationPhase::Queued,
            ui_state: UiState::Downloading,
            seq: 0,
            file: None,
            bytes_done: 0,
            bytes_total: manifest.size_bytes,
            transfer_bytes_per_second: None,
            eta_seconds: None,
            queue_position: None,
            error: None,
            completed: None,
            partial_retained: false,
            created_at: now,
            updated_at: now,
        };
        self.inner.registry.register(snapshot, control);
        if let Some(acceptance) = acceptance.clone() {
            if let Ok(mut acceptances) = self.inner.acceptances.lock() {
                acceptances.insert(operation_id, acceptance.clone());
            }
        }
        if let Ok(mut jobs) = self.inner.jobs.lock() {
            jobs.insert(
                operation_id,
                DownloadJob {
                    manifest,
                    source_id,
                    acceptance,
                    prerequisites,
                },
            );
        }
        let inner = self.inner.clone();
        let handle = std::thread::spawn(move || {
            let _operation_lock = lock;
            run_download(inner, operation_id);
        });
        if let Ok(mut threads) = self.inner.threads.lock() {
            threads.insert(operation_id, handle);
        }
        self.inner.registry.set_phase(
            operation_id,
            OperationPhase::Downloading,
            false,
            Some(detail),
        );
        self.inner
            .registry
            .snapshot(operation_id)
            .ok_or(ModelError::OperationNotFound(operation_id))
    }

    /// `models_pause`. The partial and `resume.json` stay on disk.
    pub fn pause(&self, operation_id: Uuid) -> Result<OperationSnapshot, ModelError> {
        let snapshot = self.require_operation(operation_id)?;
        match snapshot.phase {
            OperationPhase::Queued | OperationPhase::Downloading => {
                if let Some(control) = self.inner.registry.control(operation_id) {
                    control.pause();
                }
                self.wait_for_stop(operation_id, Duration::from_secs(10));
                self.wait_thread_exit(operation_id, Duration::from_secs(10));
            }
            OperationPhase::Verifying => {
                if let Some(control) = self.inner.registry.control(operation_id) {
                    control.pause();
                }
            }
            _ => {}
        }
        self.require_operation(operation_id)
    }

    /// `models_cancel`. Like pause, it retains the partial; only an explicit
    /// cleanup removes it.
    pub fn cancel(&self, operation_id: Uuid) -> Result<OperationSnapshot, ModelError> {
        let snapshot = self.require_operation(operation_id)?;
        if snapshot.phase.is_active() {
            if let Some(control) = self.inner.registry.control(operation_id) {
                control.cancel();
            }
            self.wait_for_stop(operation_id, Duration::from_secs(10));
            self.wait_thread_exit(operation_id, Duration::from_secs(10));
        }
        self.require_operation(operation_id)
    }

    /// `models_resume`. `acceptance` is required again after a restart when the
    /// manifest gates on a license.
    pub fn resume(
        &self,
        operation_id: Uuid,
        acceptance: Option<LicenseAcceptanceRecord>,
    ) -> Result<OperationSnapshot, ModelError> {
        let snapshot = self.require_operation(operation_id)?;
        if !snapshot.phase.is_resumable() {
            return Err(ModelError::OperationConflict(
                operation_id,
                snapshot.phase.as_str(),
            ));
        }
        if snapshot.kind != OperationKind::Download {
            return Err(ModelError::OperationConflict(operation_id, "import"));
        }
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(ModelError::Worker("manager is shutting down".to_string()));
        }
        self.wait_thread_exit(operation_id, Duration::from_secs(10));
        let job = self.take_or_rebuild_job(operation_id, acceptance)?;
        if !self.inner.space.is_reserved(operation_id) {
            let already_present = InstallWorkspace::open(&self.inner.root(), operation_id)
                .ok()
                .and_then(|workspace| workspace.read_resume().ok().flatten())
                .map(|resume| resume.received_total())
                .unwrap_or(0);
            self.inner
                .space
                .reserve(operation_id, job.manifest.size_bytes, already_present)?;
        }
        let lock = self.inner.acquire_lock(&format!("operation-{operation_id}"))?;
        let control = match self.inner.registry.control(operation_id) {
            Some(control) => {
                control.reset();
                control
            }
            None => return Err(ModelError::OperationNotFound(operation_id)),
        };
        if let Ok(mut jobs) = self.inner.jobs.lock() {
            jobs.insert(operation_id, job);
        }
        let inner = self.inner.clone();
        let handle = std::thread::spawn(move || {
            let _operation_lock = lock;
            run_download(inner, operation_id);
        });
        if let Ok(mut threads) = self.inner.threads.lock() {
            threads.insert(operation_id, handle);
        }
        let _ = control;
        self.inner.registry.set_phase(
            operation_id,
            OperationPhase::Queued,
            false,
            Some("resuming"),
        );
        self.require_operation(operation_id)
    }

    /// App exit: pause every active operation and wait for its thread. Nothing
    /// resumes automatically on the next launch.
    pub fn shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        let handles: Vec<(Uuid, JoinHandle<()>)> = self
            .inner
            .threads
            .lock()
            .map(|mut threads| std::mem::take(&mut *threads).into_iter().collect())
            .unwrap_or_default();
        for (operation_id, _) in &handles {
            if let Some(control) = self.inner.registry.control(*operation_id) {
                control.pause();
            }
        }
        for (_, handle) in handles {
            let _ = handle.join();
        }
    }

    /// Installed receipts found on disk.
    pub fn installed(&self) -> Vec<InstalledModel> {
        self.scan_installed().0
    }

    /// Startup reconciliation data. Staging operations are already registered
    /// as paused by the constructor.
    pub fn startup_scan(&self) -> Result<StartupScan, ModelError> {
        self.recover_staging()?;
        let (installed, unreadable) = self.scan_installed();
        let paused = self
            .inner
            .registry
            .list()
            .into_iter()
            .filter(|snapshot| snapshot.phase == OperationPhase::Paused)
            .collect();
        Ok(StartupScan {
            installed,
            paused,
            unreadable,
        })
    }

    /// Reserves space and the operation lock before the import module copies
    /// into `staging/<operation_id>`.
    pub fn reserve_import(
        &self,
        operation_id: Uuid,
        catalog_id: &str,
        manifest: &Manifest,
    ) -> Result<ImportReservation, ModelError> {
        manifest.validate()?;
        if self.inner.registry.snapshot(operation_id).is_some() {
            return Err(ModelError::OperationConflict(operation_id, "duplicate"));
        }
        self.inner
            .space
            .reserve(operation_id, manifest.size_bytes, 0)?;
        let lock = match self.inner.acquire_lock(&format!("operation-{operation_id}")) {
            Ok(lock) => lock,
            Err(error) => {
                self.inner.space.release(operation_id);
                return Err(error);
            }
        };
        let now = Utc::now();
        let snapshot = OperationSnapshot {
            operation_id,
            kind: OperationKind::Import,
            catalog_id: Some(catalog_id.to_string()),
            manifest_id: Some(manifest.id.clone()),
            model_asset_id: None,
            intent_key: None,
            phase: OperationPhase::Verifying,
            ui_state: UiState::Verifying,
            seq: 0,
            file: None,
            bytes_done: 0,
            bytes_total: manifest.size_bytes,
            transfer_bytes_per_second: None,
            eta_seconds: None,
            queue_position: None,
            error: None,
            completed: None,
            partial_retained: false,
            created_at: now,
            updated_at: now,
        };
        self.inner
            .registry
            .register(snapshot, Arc::new(OperationControl::default()));
        self.inner.registry.set_phase(
            operation_id,
            OperationPhase::Verifying,
            false,
            Some("copying"),
        );
        Ok(ImportReservation {
            inner: self.inner.clone(),
            operation_id,
            catalog_id: catalog_id.to_string(),
            manifest: manifest.clone(),
            _lock: lock,
        })
    }

    /// Verifies the staged copy, writes the receipt and renames it into
    /// `installed/<asset_id>`. This is the only receipt writer.
    pub fn install_staged(
        reservation: ImportReservation,
        staged: StagedInstall,
    ) -> Result<InstallOutcome, ModelError> {
        let operation_id = reservation.operation_id();
        match reservation.install_inner(staged) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                reservation
                    .inner
                    .registry
                    .fail(operation_id, false, &error);
                Err(error)
            }
        }
    }

    /// Fails a reserved import whose staging copy never reached
    /// `install_staged`. Releases the reservation and publishes the error; the
    /// `ImportReservation` drop then only releases the file lock.
    pub fn fail_import(
        &self,
        operation_id: Uuid,
        error: &ModelError,
    ) -> Result<OperationSnapshot, ModelError> {
        self.inner.space.release(operation_id);
        self.inner.registry.fail(operation_id, false, error);
        self.require_operation(operation_id)
    }

    fn require_operation(&self, operation_id: Uuid) -> Result<OperationSnapshot, ModelError> {
        self.inner
            .registry
            .snapshot(operation_id)
            .ok_or(ModelError::OperationNotFound(operation_id))
    }

    fn take_or_rebuild_job(
        &self,
        operation_id: Uuid,
        acceptance: Option<LicenseAcceptanceRecord>,
    ) -> Result<DownloadJob, ModelError> {
        if let Ok(mut jobs) = self.inner.jobs.lock() {
            if let Some(job) = jobs.remove(&operation_id) {
                return Ok(job);
            }
        }
        let workspace = InstallWorkspace::open(&self.inner.root(), operation_id)?;
        let manifest = workspace.manifest().clone();
        let acceptance = acceptance.or_else(|| {
            self.inner
                .acceptances
                .lock()
                .ok()
                .and_then(|acceptances| acceptances.get(&operation_id).cloned())
        });
        if let Some(acceptance) = acceptance.clone() {
            if let Ok(mut acceptances) = self.inner.acceptances.lock() {
                acceptances.insert(operation_id, acceptance);
            }
        }
        // A resumed aggregate still owes its dependencies: adopt whatever is
        // already running or installed, and start what is missing. No
        // admission runs here, exactly as for the resumed operation itself.
        let prerequisites = self.start_prerequisites(&manifest, None)?;
        Ok(DownloadJob {
            manifest,
            source_id: None,
            acceptance,
            prerequisites,
        })
    }

    fn wait_thread_exit(&self, operation_id: Uuid, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let running = self
                .inner
                .threads
                .lock()
                .map(|threads| threads.contains_key(&operation_id))
                .unwrap_or(false);
            if !running || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_stop(&self, operation_id: Uuid, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            match self.inner.registry.phase(operation_id) {
                Some(OperationPhase::Queued)
                | Some(OperationPhase::Downloading)
                | Some(OperationPhase::Verifying) => {}
                _ => return,
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn start_missing_dependencies(&self, request: &DownloadRequest) -> Result<(), ModelError> {
        let dependencies = self.inner.catalog.resolve_dependencies(&request.catalog_id)?;
        for dependency in dependencies {
            if self
                .find_installed(&dependency.aggregate_sha256)?
                .is_some_and(|installed| installed.complete)
            {
                continue;
            }
            let dep_request = DownloadRequest {
                catalog_id: dependency.id.clone(),
                source_id: request.source_id.clone(),
                intent_key: format!("{}::dep::{}", request.intent_key, dependency.id),
                hardware: request.hardware.clone(),
                acceptance: None,
            };
            self.start_download(dep_request)?;
        }
        Ok(())
    }

    fn find_installed(&self, aggregate: &Digest) -> Result<Option<InstalledModel>, ModelError> {
        for model in self.scan_installed().0 {
            if &model.aggregate_sha256 == aggregate {
                return Ok(Some(model));
            }
        }
        Ok(None)
    }

    /// Whether this exact aggregate already has a complete receipt on disk.
    fn installed_complete(&self, aggregate: &Digest) -> Result<bool, ModelError> {
        Ok(self
            .find_installed(aggregate)?
            .is_some_and(|model| model.complete))
    }

    fn completed_existing(
        &self,
        manifest: &Manifest,
        model: InstalledModel,
    ) -> Result<OperationSnapshot, ModelError> {
        let operation_id = Uuid::now_v7();
        let completed = CompletedInstall::from_receipt(operation_id, manifest, model.receipt.clone());
        let now = Utc::now();
        let snapshot = OperationSnapshot {
            operation_id,
            kind: OperationKind::Download,
            catalog_id: Some(manifest.id.clone()),
            manifest_id: Some(manifest.id.clone()),
            model_asset_id: Some(model.asset_id),
            intent_key: None,
            phase: OperationPhase::Installed,
            ui_state: UiState::Ready,
            seq: 0,
            file: None,
            bytes_done: manifest.size_bytes,
            bytes_total: manifest.size_bytes,
            transfer_bytes_per_second: None,
            eta_seconds: None,
            queue_position: None,
            error: None,
            completed: Some(completed.clone()),
            partial_retained: false,
            created_at: now,
            updated_at: now,
        };
        self.inner
            .registry
            .register(snapshot, Arc::new(OperationControl::default()));
        self.inner.registry.complete(operation_id, completed);
        self.require_operation(operation_id)
    }

    fn scan_installed(&self) -> (Vec<InstalledModel>, Vec<String>) {
        let mut models = Vec::new();
        let mut unreadable = Vec::new();
        let installed = self.inner.root().join("installed");
        let Ok(entries) = fs::read_dir(&installed) else {
            return (models, unreadable);
        };
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            match read_installed(&entry.path()) {
                Ok(model) => models.push(model),
                Err(_) => unreadable.push(entry.file_name().to_string_lossy().to_string()),
            }
        }
        (models, unreadable)
    }

    /// Registers every staging operation as paused, rewrites `intent=paused`
    /// and never starts a network request. Idempotent.
    fn recover_staging(&self) -> Result<(), ModelError> {
        let staging = self.inner.root().join("staging");
        let entries = match fs::read_dir(&staging) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(source) => return Err(ModelError::io(&staging, source)),
        };
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let Ok(operation_id) = entry.file_name().to_string_lossy().parse::<Uuid>() else {
                continue;
            };
            if self.inner.registry.snapshot(operation_id).is_some() {
                continue;
            }
            let mut resume = match fs::read(entry.path().join("resume.json")) {
                Ok(bytes) => match serde_json::from_slice::<ResumeFile>(&bytes) {
                    Ok(resume) => resume,
                    Err(_) => continue,
                },
                Err(_) => continue,
            };
            let manifest = match InstallWorkspace::open(&self.inner.root(), operation_id) {
                Ok(workspace) => workspace.manifest().clone(),
                Err(_) => continue,
            };
            resume.intent = ResumeIntent::Paused;
            let _ = write_resume_at(&entry.path(), &resume);
            let now = Utc::now();
            let snapshot = OperationSnapshot {
                operation_id,
                kind: OperationKind::Download,
                catalog_id: Some(manifest.id.clone()),
                manifest_id: Some(manifest.id.clone()),
                model_asset_id: None,
                intent_key: None,
                phase: OperationPhase::Paused,
                ui_state: UiState::NotDownloaded,
                seq: 0,
                file: None,
                bytes_done: resume.received_total(),
                bytes_total: manifest.size_bytes,
                transfer_bytes_per_second: None,
                eta_seconds: None,
                queue_position: None,
                error: None,
                completed: None,
                partial_retained: resume.received_total() > 0,
                created_at: now,
                updated_at: now,
            };
            self.inner
                .registry
                .register(snapshot, Arc::new(OperationControl::default()));
        }
        Ok(())
    }

    /// `models_remove_plan`. Active jobs block removal with `MODEL_IN_USE`;
    /// profile references are shown and must be unbound before `remove`.
    pub fn remove_plan(
        &self,
        asset_id: &Uuid,
        references: &dyn ReferenceProbe,
    ) -> Result<RemovalPlan, ModelError> {
        let model = self
            .scan_installed()
            .0
            .into_iter()
            .find(|model| &model.asset_id == asset_id)
            .ok_or(ModelError::MissingModel(*asset_id))?;
        let refs = references.references(asset_id)?;
        if !refs.active_jobs.is_empty() {
            return Err(ModelError::ModelInUse(asset_id.to_string()));
        }
        let bytes = model.size_bytes;
        let digest = removal_digest(asset_id, bytes, &refs, &model.receipt);
        let token = new_token();
        let expires_at = Utc::now() + ChronoDuration::minutes(10);
        self.inner.plans.lock().map_err(|_| ModelError::Worker("plan store poisoned".into()))?.insert(
            token.clone(),
            Confirmation {
                operation: ConfirmationKind::Remove {
                    asset_id: *asset_id,
                    bytes,
                },
                digest,
                expires_at,
            },
        );
        Ok(RemovalPlan {
            confirmation_token: token,
            asset_id: *asset_id,
            bytes,
            references: refs,
            expires_at,
        })
    }

    /// Moves the installation into `trash/<operation_id>`. Files are only
    /// deleted by an explicit `cleanup(scope=trash)`.
    pub fn remove(
        &self,
        confirmation_token: &str,
        references: &dyn ReferenceProbe,
    ) -> Result<RemovalOutcome, ModelError> {
        let plan = self
            .inner
            .plans
            .lock()
            .map_err(|_| ModelError::Worker("plan store poisoned".into()))?
            .remove(confirmation_token)
            .ok_or(ModelError::ConfirmationInvalid)?;
        if plan.expires_at <= Utc::now() {
            return Err(ModelError::ConfirmationInvalid);
        }
        let (asset_id, bytes) = match plan.operation {
            ConfirmationKind::Remove { asset_id, bytes } => (asset_id, bytes),
            _ => return Err(ModelError::ConfirmationInvalid),
        };
        let model = self
            .scan_installed()
            .0
            .into_iter()
            .find(|model| model.asset_id == asset_id)
            .ok_or(ModelError::MissingModel(asset_id))?;
        let refs = references.references(&asset_id)?;
        if !refs.active_jobs.is_empty() || !refs.provider_profiles.is_empty() {
            return Err(ModelError::ModelInUse(asset_id.to_string()));
        }
        if removal_digest(&asset_id, bytes, &refs, &model.receipt) != plan.digest {
            return Err(ModelError::ConfirmationStale);
        }
        let root = self.inner.root();
        let source = installed_dir(&root, asset_id);
        ensure_managed(&root, &source)?;
        let _asset_lock = self.inner.acquire_lock(&format!("asset-{asset_id}"))?;
        let operation_id = Uuid::now_v7();
        let destination = root.join("trash").join(operation_id.to_string());
        fs::create_dir_all(destination.parent().unwrap_or(&root))
            .map_err(|source| ModelError::io(&destination, source))?;
        fs::rename(&source, &destination).map_err(|error| ModelError::io(&source, error))?;
        sync_dir(&root)?;
        Ok(RemovalOutcome {
            operation_id,
            asset_id,
            relative_path: format!("trash/{operation_id}"),
            bytes,
            removed_at: Utc::now(),
        })
    }

    /// `models_cleanup_plan`. Only explicit cleanup deletes partials,
    /// quarantine or trash.
    pub fn cleanup_plan(&self, scope: CleanupScope) -> Result<CleanupPlan, ModelError> {
        let mut files = Vec::new();
        let mut bytes = 0u64;
        let root = self.inner.root();
        let base = match scope {
            CleanupScope::Partials => root.join("staging"),
            CleanupScope::Quarantine => root.join("quarantine"),
            CleanupScope::Trash => root.join("trash"),
        };
        if scope == CleanupScope::Partials {
            if let Ok(entries) = fs::read_dir(&base) {
                for entry in entries.flatten() {
                    if !entry.path().is_dir() {
                        continue;
                    }
                    let active = entry
                        .file_name()
                        .to_string_lossy()
                        .parse::<Uuid>()
                        .ok()
                        .and_then(|operation_id| self.inner.registry.snapshot(operation_id))
                        .map(|snapshot| snapshot.phase.is_active())
                        .unwrap_or(false);
                    if !active {
                        let size = path_bytes(&entry.path());
                        files.push(entry.path().display().to_string());
                        bytes += size;
                    }
                }
            }
        } else if base.exists() {
            if let Ok(entries) = fs::read_dir(&base) {
                for entry in entries.flatten() {
                    let size = path_bytes(&entry.path());
                    files.push(entry.path().display().to_string());
                    bytes += size;
                }
            }
        }
        let token = new_token();
        let expires_at = Utc::now() + ChronoDuration::minutes(10);
        self.inner.plans.lock().map_err(|_| ModelError::Worker("plan store poisoned".into()))?.insert(
            token.clone(),
            Confirmation {
                operation: ConfirmationKind::Cleanup {
                    scope,
                    paths: files.clone(),
                },
                digest: digest_bytes(files.join("\n").as_bytes()),
                expires_at,
            },
        );
        Ok(CleanupPlan {
            confirmation_token: token,
            scope,
            files,
            bytes,
            expires_at,
        })
    }

    pub fn cleanup(&self, confirmation_token: &str) -> Result<CleanupOutcome, ModelError> {
        let plan = self
            .inner
            .plans
            .lock()
            .map_err(|_| ModelError::Worker("plan store poisoned".into()))?
            .remove(confirmation_token)
            .ok_or(ModelError::ConfirmationInvalid)?;
        if plan.expires_at <= Utc::now() {
            return Err(ModelError::ConfirmationInvalid);
        }
        let (scope, paths) = match plan.operation {
            ConfirmationKind::Cleanup { scope, paths } => (scope, paths),
            _ => return Err(ModelError::ConfirmationInvalid),
        };
        if digest_bytes(paths.join("\n").as_bytes()) != plan.digest {
            return Err(ModelError::ConfirmationStale);
        }
        let mut files_removed = 0u64;
        let mut bytes_removed = 0u64;
        for raw in paths {
            let path = PathBuf::from(raw);
            if ensure_managed(&self.inner.root(), &path).is_err() {
                continue;
            }
            if !path.exists() {
                continue;
            }
            bytes_removed += path_bytes(&path);
            files_removed += 1;
            if path.is_dir() {
                fs::remove_dir_all(&path).map_err(|source| ModelError::io(&path, source))?;
            } else {
                fs::remove_file(&path).map_err(|source| ModelError::io(&path, source))?;
            }
            if scope == CleanupScope::Partials {
                if let Some(operation_id) = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.parse::<Uuid>().ok())
                {
                    self.inner.space.release(operation_id);
                    self.inner.registry.clear(operation_id);
                }
            }
        }
        Ok(CleanupOutcome {
            scope,
            files_removed,
            bytes_removed,
        })
    }

    /// `models_migrate_root` (`design/16` §4).
    ///
    /// Pauses every active download and waits for its worker, refuses to run
    /// while an import is still copying, copies `installed`, `staging` and
    /// `quarantine` to `target`, re-verifies every installed receipt against the
    /// copied bytes, and only then switches the root pointer. A failure before
    /// the switch leaves the old root authoritative and removes the target
    /// trees this call created. `Asset.id`, receipts and digests never change.
    ///
    /// Unit-level `Asset` ids live in the receipt, so the app must move any
    /// root-dependent setting in the same transaction as this call returns.
    pub fn migrate_root(&self, target: &Path) -> Result<RootMigration, ModelError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(ModelError::Worker("manager is shutting down".to_string()));
        }
        let from = self.inner.root();
        let target = fs::canonicalize(target)
            .map_err(|source| ModelError::denied(target, source))?;
        if !target.is_dir() {
            return Err(ModelError::RootMigrationFailed {
                stage: "target",
                message: "target is not a directory".to_string(),
            });
        }
        if target == from || target.starts_with(&from) || from.starts_with(&target) {
            return Err(ModelError::RootMigrationFailed {
                stage: "target",
                message: "target overlaps the current models root".to_string(),
            });
        }
        // Pause downloads; an import that is already copying cannot be drained
        // without corrupting its staging tree, so it blocks the migration.
        for snapshot in self.inner.registry.list() {
            if !snapshot.phase.is_active() {
                continue;
            }
            if snapshot.kind != OperationKind::Download {
                return Err(ModelError::OperationConflict(
                    snapshot.operation_id,
                    snapshot.phase.as_str(),
                ));
            }
            self.pause(snapshot.operation_id)?;
        }
        if let Some(active) = self
            .inner
            .registry
            .list()
            .into_iter()
            .find(|snapshot| snapshot.phase.is_active())
        {
            return Err(ModelError::OperationConflict(
                active.operation_id,
                active.phase.as_str(),
            ));
        }
        // Only an empty target is accepted: two model roots must never be
        // mixed, and this call may delete what it created.
        for directory in MIGRATED_TREES {
            let path = target.join(directory);
            if !path.exists() {
                continue;
            }
            let mut entries = fs::read_dir(&path).map_err(|source| ModelError::RootMigrationFailed {
                stage: "target",
                message: source.to_string(),
            })?;
            if entries.next().is_some() {
                return Err(ModelError::RootMigrationFailed {
                    stage: "target",
                    message: format!("{directory} is not empty"),
                });
            }
        }
        for directory in ["installed", "staging", "quarantine", "trash", "locks"] {
            fs::create_dir_all(target.join(directory)).map_err(|source| {
                ModelError::RootMigrationFailed {
                    stage: "layout",
                    message: source.to_string(),
                }
            })?;
        }
        let copied = match copy_managed_trees(&from, &target) {
            Ok(copied) => copied,
            Err(error) => {
                remove_migrated_trees(&target);
                return Err(error);
            }
        };
        self.inner.set_root(target.clone());
        self.inner.space.set_root(target.clone());
        Ok(RootMigration {
            operation_id: Uuid::now_v7(),
            from: from.display().to_string(),
            to: target.display().to_string(),
            models: copied.models,
            staging_operations: copied.staging_operations,
            bytes: copied.bytes,
        })
    }
}

/// Trees moved by `models_migrate_root`; `trash` stays behind for the user to
/// delete with the old root, and `locks` are recreated empty.
const MIGRATED_TREES: [&str; 3] = ["installed", "staging", "quarantine"];

fn copy_managed_trees(from: &Path, to: &Path) -> Result<CopiedTrees, ModelError> {
    let mut copied = CopiedTrees::default();
    let installed = from.join("installed");
    if let Ok(entries) = fs::read_dir(&installed) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name();
            let destination = to.join("installed").join(&name);
            copied.bytes += copy_tree(&entry.path(), &destination)?;
            verify_copied_receipt(&destination)?;
            copied.models.push(name.to_string_lossy().to_string());
            sync_dir(&to.join("installed"))?;
        }
    }
    let staging = from.join("staging");
    if let Ok(entries) = fs::read_dir(&staging) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name();
            let destination = to.join("staging").join(&name);
            copied.bytes += copy_tree(&entry.path(), &destination)?;
            if let Ok(operation_id) = name.to_string_lossy().parse::<Uuid>() {
                copied.staging_operations.push(operation_id);
            }
            sync_dir(&to.join("staging"))?;
        }
    }
    let quarantine = from.join("quarantine");
    if let Ok(entries) = fs::read_dir(&quarantine) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let destination = to.join("quarantine").join(entry.file_name());
            copied.bytes += copy_tree(&entry.path(), &destination)?;
            sync_dir(&to.join("quarantine"))?;
        }
    }
    Ok(copied)
}

#[derive(Default)]
struct CopiedTrees {
    models: Vec<String>,
    staging_operations: Vec<Uuid>,
    bytes: u64,
}

fn copy_tree(from: &Path, to: &Path) -> Result<u64, ModelError> {
    fs::create_dir_all(to).map_err(|source| ModelError::RootMigrationFailed {
        stage: "copy",
        message: source.to_string(),
    })?;
    let mut bytes = 0u64;
    let entries = fs::read_dir(from).map_err(|source| ModelError::RootMigrationFailed {
        stage: "copy",
        message: source.to_string(),
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        let metadata = entry.metadata().map_err(|source| ModelError::RootMigrationFailed {
            stage: "copy",
            message: source.to_string(),
        })?;
        let destination = to.join(entry.file_name());
        if metadata.is_dir() {
            bytes += copy_tree(&path, &destination)?;
        } else if metadata.is_file() {
            bytes += copy_file(&path, &destination)?;
        } else {
            return Err(ModelError::RootMigrationFailed {
                stage: "copy",
                message: "managed tree contains a non-regular entry".to_string(),
            });
        }
    }
    Ok(bytes)
}

fn copy_file(from: &Path, to: &Path) -> Result<u64, ModelError> {
    let mut source = File::open(from).map_err(|error| ModelError::io(from, error))?;
    let mut destination =
        File::create(to).map_err(|source| ModelError::io(to, source))?;
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut total = 0u64;
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| ModelError::io(from, error))?;
        if read == 0 {
            break;
        }
        destination
            .write_all(&buffer[..read])
            .map_err(|error| ModelError::io(to, error))?;
        total += read as u64;
    }
    destination
        .sync_all()
        .map_err(|error| ModelError::io(to, error))?;
    Ok(total)
}

/// Re-checks a copied receipt: manifest validity, aggregate, every recorded
/// file hash and size. A migration that cannot prove the copy is refused.
fn verify_copied_receipt(directory: &Path) -> Result<(), ModelError> {
    let manifest_path = directory.join("manifest.json");
    let manifest: Manifest = serde_json::from_slice(
        &fs::read(&manifest_path).map_err(|source| ModelError::io(&manifest_path, source))?,
    )?;
    manifest.validate()?;
    let receipt_path = directory.join("receipt.json");
    let receipt: Receipt = serde_json::from_slice(
        &fs::read(&receipt_path).map_err(|source| ModelError::io(&receipt_path, source))?,
    )?;
    let fail = |message: String| ModelError::RootMigrationFailed {
        stage: "verify",
        message,
    };
    if receipt.aggregate_sha256 != manifest.aggregate_sha256 {
        return Err(fail(format!(
            "receipt aggregate does not match manifest for {}",
            directory.display()
        )));
    }
    for member in &manifest.files {
        let path = directory.join("files").join(&member.path);
        let digest = sha256_file(&path)?;
        if digest != member.sha256 {
            return Err(fail(format!(
                "copied file {} does not match the manifest digest",
                member.path
            )));
        }
        let recorded = receipt
            .file_hashes
            .iter()
            .find(|hash| hash.path == member.path)
            .ok_or_else(|| fail(format!("receipt does not list {}", member.path)))?;
        if recorded.sha256 != digest || recorded.size_bytes != member.size_bytes {
            return Err(fail(format!(
                "receipt entry for {} does not match the copied file",
                member.path
            )));
        }
    }
    Ok(())
}

fn remove_migrated_trees(target: &Path) {
    for directory in ["installed", "staging", "quarantine", "trash", "locks"] {
        let _ = fs::remove_dir_all(target.join(directory));
    }
}

impl ImportReservation {
    fn install_inner(&self, staged: StagedInstall) -> Result<InstallOutcome, ModelError> {
        if staged.operation_id != self.operation_id {
            return Err(ModelError::OperationConflict(
                staged.operation_id,
                "mismatched import reservation",
            ));
        }
        if staged.catalog_id != self.catalog_id {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: "catalog_id".to_string(),
                    reason: "staged catalog id does not match the reservation",
                },
            ));
        }
        let manifest = &self.manifest;
        manifest.validate()?;
        staged.manifest.validate()?;
        if &staged.manifest != manifest {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: "manifest".to_string(),
                    reason: "staged manifest does not match the reserved manifest",
                },
            ));
        }
        let parsed: Manifest = serde_json::from_str(&staged.manifest_json)?;
        if &parsed != manifest {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: "manifest_json".to_string(),
                    reason: "staged manifest JSON does not match the manifest",
                },
            ));
        }
        if staged.provenance != manifest.origin.provenance {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: "provenance".to_string(),
                    reason: "staged provenance does not match the manifest origin",
                },
            ));
        }
        if staged.aggregate_sha256 != manifest.aggregate_sha256 {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::AggregateMismatch {
                    declared: staged.aggregate_sha256.to_string(),
                    computed: manifest.aggregate_sha256.to_string(),
                },
            ));
        }
        verify_staged_files(manifest, &staged.files)?;
        let expected = staging_dir(&self.inner.root(), self.operation_id);
        let expected_canonical = fs::canonicalize(&expected)
            .map_err(|source| ModelError::denied(&expected, source))?;
        let provided = fs::canonicalize(&staged.staging_dir)
            .map_err(|source| ModelError::denied(&staged.staging_dir, source))?;
        if provided != expected_canonical {
            return Err(ModelError::UnsafePath(
                staged.staging_dir.display().to_string(),
            ));
        }
        let workspace = InstallWorkspace::open(&self.inner.root(), self.operation_id)?;
        if workspace.manifest() != manifest {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: "manifest".to_string(),
                    reason: "staging manifest does not match the reserved manifest",
                },
            ));
        }
        self.inner.registry.set_phase(
            self.operation_id,
            OperationPhase::Verifying,
            false,
            Some("sha256"),
        );
        let hashes = workspace.verify_members()?;
        let asset_id = Uuid::now_v7();
        let _asset_lock = self
            .inner
            .acquire_lock(&format!("asset-{asset_id}"))?;
        let receipt = workspace.finish(
            asset_id,
            hashes,
            &*self.inner.verifier,
            staged.license_acceptance.as_ref(),
            Utc::now(),
        )?;
        let completed = CompletedInstall::from_receipt(self.operation_id, manifest, receipt);
        self.inner
            .registry
            .complete(self.operation_id, completed.clone());
        let operation = self
            .inner
            .registry
            .snapshot(self.operation_id)
            .ok_or(ModelError::OperationNotFound(self.operation_id))?;
        Ok(InstallOutcome {
            operation,
            completed,
        })
    }
}

fn verify_staged_files(manifest: &Manifest, staged: &[StagedFile]) -> Result<(), ModelError> {
    if staged.len() != manifest.files.len() {
        return Err(ModelError::Manifest(
            crate::catalog::ManifestError::InvalidMember {
                path: "files".to_string(),
                reason: "staged file set size differs from the manifest",
            },
        ));
    }
    let mut expected: BTreeMap<&str, (&Digest, u64)> = BTreeMap::new();
    for member in &manifest.files {
        expected.insert(member.path.as_str(), (&member.sha256, member.size_bytes));
    }
    for file in staged {
        let Some((sha256, size_bytes)) = expected.remove(file.path.as_str()) else {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: "files".to_string(),
                    reason: "staged file is not a manifest member",
                },
            ));
        };
        if sha256 != &file.sha256 || size_bytes != file.size_bytes {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::InvalidMember {
                    path: file.path.clone(),
                    reason: "staged file digest or size differs from the manifest",
                },
            ));
        }
    }
    if !expected.is_empty() {
        return Err(ModelError::Manifest(
            crate::catalog::ManifestError::InvalidMember {
                path: "files".to_string(),
                reason: "staged file set is incomplete",
            },
        ));
    }
    Ok(())
}

fn run_download(inner: Arc<ManagerInner>, operation_id: Uuid) {
    let job = inner
        .jobs
        .lock()
        .ok()
        .and_then(|mut jobs| jobs.remove(&operation_id));
    let Some(job) = job else {
        inner
            .registry
            .fail(operation_id, false, &ModelError::OperationNotFound(operation_id));
        if let Ok(mut threads) = inner.threads.lock() {
            threads.remove(&operation_id);
        }
        return;
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        download_worker(&inner, operation_id, &job)
    }));
    match outcome {
        Ok(Ok(WorkerOutcome::Installed(completed))) => {
            inner.registry.complete(operation_id, completed);
            inner.space.release(operation_id);
        }
        Ok(Ok(WorkerOutcome::Stopped)) => {}
        Ok(Err(error)) => {
            let phase = if error.code() == super::error::DISK_FULL {
                OperationPhase::Paused
            } else {
                OperationPhase::Failed
            };
            inner
                .registry
                .fail_with_phase(operation_id, false, &error, phase);
        }
        Err(_) => {
            inner.registry.fail(
                operation_id,
                false,
                &ModelError::Worker("install worker panicked".to_string()),
            );
        }
    }
    if let Ok(mut threads) = inner.threads.lock() {
        threads.remove(&operation_id);
    }
}

/// Holds the aggregate until every prerequisite operation reaches `Installed`.
///
/// There is no wall-clock cap: a paused dependency is a state the user resumes,
/// and cancelling the aggregate leaves this loop. A prerequisite that fails or
/// is cancelled fails the aggregate, naming the catalog id.
fn wait_for_prerequisites(
    inner: &ManagerInner,
    operation_id: Uuid,
    job: &DownloadJob,
    workspace: &InstallWorkspace,
    control: &Arc<OperationControl>,
) -> Result<Option<WorkerOutcome>, ModelError> {
    for &prerequisite in &job.prerequisites {
        loop {
            if control.is_cancelled() || control.is_paused() {
                return stop_verification(inner, workspace, operation_id, control).map(Some);
            }
            match inner.registry.phase(prerequisite) {
                Some(OperationPhase::Installed) => break,
                Some(OperationPhase::Failed) | Some(OperationPhase::Cancelled) => {
                    return Err(ModelError::DependencyMissing {
                        catalog_id: dependency_name(inner, prerequisite),
                        reason: "the dependency install did not complete".to_string(),
                    });
                }
                Some(_) => {}
                None => {
                    return Err(ModelError::DependencyMissing {
                        catalog_id: dependency_name(inner, prerequisite),
                        reason: "the dependency operation is no longer known".to_string(),
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(None)
}

fn dependency_name(inner: &ManagerInner, operation_id: Uuid) -> String {
    inner
        .registry
        .snapshot(operation_id)
        .and_then(|snapshot| snapshot.catalog_id)
        .unwrap_or_else(|| operation_id.to_string())
}

fn download_worker(
    inner: &ManagerInner,
    operation_id: Uuid,
    job: &DownloadJob,
) -> Result<WorkerOutcome, ModelError> {
    let control = inner
        .registry
        .control(operation_id)
        .ok_or(ModelError::OperationNotFound(operation_id))?;
    let workspace = open_workspace(inner, operation_id, job)?;
    let resume = workspace.reconcile_resume()?;
    if let Some(outcome) =
        wait_for_prerequisites(inner, operation_id, job, &workspace, &control)?
    {
        return Ok(outcome);
    }
    inner.registry.set_phase(
        operation_id,
        OperationPhase::Downloading,
        false,
        Some("downloading"),
    );
    let stopped = download_members(inner, operation_id, job, &workspace, &resume, &control)?;
    if let Some(stop) = stopped {
        let mut resume = workspace
            .read_resume()?
            .unwrap_or_else(|| ResumeFile::new(
                operation_id,
                workspace.manifest_digest(),
                workspace.manifest(),
                ResumeIntent::Paused,
            ));
        resume.intent = ResumeIntent::Paused;
        workspace.write_resume(&resume)?;
        let phase = match stop {
            FetchResult::Paused => OperationPhase::Paused,
            FetchResult::Cancelled => OperationPhase::Cancelled,
            FetchResult::Complete(_) => OperationPhase::Paused,
        };
        inner.registry.set_phase(operation_id, phase, false, None);
        return Ok(WorkerOutcome::Stopped);
    }

    inner
        .registry
        .set_phase(operation_id, OperationPhase::Verifying, false, Some("sha256"));
    let mut alternate_used = false;
    loop {
        if control.is_cancelled() || control.is_paused() {
            return stop_verification(inner, &workspace, operation_id, &control);
        }
        match workspace
            .verify_members_interruptible(|| control.is_cancelled() || control.is_paused())
        {
            Ok(MemberVerification::Stopped) => {
                return stop_verification(inner, &workspace, operation_id, &control);
            }
            Ok(MemberVerification::Complete(hashes)) => {
                let asset_id = Uuid::now_v7();
                let _asset_lock = inner.acquire_lock(&format!("asset-{asset_id}"))?;
                let receipt = workspace.finish(
                    asset_id,
                    hashes,
                    &*inner.verifier,
                    job.acceptance.as_ref(),
                    Utc::now(),
                )?;
                let completed =
                    CompletedInstall::from_receipt(operation_id, &job.manifest, receipt);
                return Ok(WorkerOutcome::Installed(completed));
            }
            Err(ModelError::ChecksumMismatch { member }) => {
                if alternate_used || job.manifest.origin.provenance != Provenance::Catalog {
                    return Err(ModelError::ChecksumMismatch { member });
                }
                alternate_used = true;
                quarantine_member(&inner.root(), operation_id, &workspace, &member)?;
                let mut resume = workspace
                    .read_resume()?
                    .ok_or(ModelError::OperationNotFound(operation_id))?;
                let failed_index = resume
                    .member(&member)
                    .map(|entry| entry.source_index)
                    .unwrap_or(0);
                let member_def = job
                    .manifest
                    .file(&member)
                    .cloned()
                    .ok_or_else(|| ModelError::ChecksumMismatch {
                        member: member.clone(),
                    })?;
                let candidates = source_candidates(
                    &member_def,
                    job.source_id.as_deref(),
                    inner.network.mirror_base_url.as_deref(),
                )?;
                let alternate = candidates
                    .iter()
                    .find(|candidate| candidate.index != failed_index)
                    .cloned()
                    .ok_or_else(|| ModelError::ChecksumMismatch {
                        member: member.clone(),
                    })?;
                if let Some(entry) = resume.member_mut(&member) {
                    entry.received_bytes = 0;
                    entry.etag = None;
                    entry.last_modified = None;
                    entry.source_index = alternate.index;
                }
                workspace.write_resume(&resume)?;
                let final_path = workspace.member_path(&member_def)?;
                let part_path = workspace.part_path(&member_def);
                let _ = fs::remove_file(&final_path);
                let _ = fs::remove_file(&part_path);
                inner.registry.set_phase(
                    operation_id,
                    OperationPhase::Downloading,
                    false,
                    Some("alternate_source"),
                );
                let shared = SharedDownload::new(
                    resume.clone(),
                    job.manifest.size_bytes,
                    inner.registry.clone(),
                    workspace.staging_dir().to_path_buf(),
                    inner.space.clone(),
                    operation_id,
                );
                let index = job
                    .manifest
                    .files
                    .iter()
                    .position(|candidate| candidate.path == member)
                    .unwrap_or(0);
                let position = FilePosition {
                    path: member_def.path.clone(),
                    index: member_def.shard_index,
                    count: member_def.shard_count,
                };
                let result = download_one(
                    inner,
                    operation_id,
                    &workspace,
                    &member_def,
                    index,
                    &[alternate],
                    resume
                        .member(&member)
                        .map(|entry| entry.source_index)
                        .unwrap_or(0),
                    &control,
                    &shared,
                    position,
                );
                match result {
                    Ok(FetchResult::Complete(_)) => {}
                    Ok(other) => shared.set_stop(other),
                    Err(error) => shared.set_error(error),
                }
                if let Some(stop) = shared.into_result()? {
                    let mut resume = workspace
                        .read_resume()?
                        .ok_or(ModelError::OperationNotFound(operation_id))?;
                    resume.intent = ResumeIntent::Paused;
                    workspace.write_resume(&resume)?;
                    inner.registry.set_phase(
                        operation_id,
                        match stop {
                            FetchResult::Cancelled => OperationPhase::Cancelled,
                            _ => OperationPhase::Paused,
                        },
                        false,
                        None,
                    );
                    return Ok(WorkerOutcome::Stopped);
                }
                inner.registry.set_phase(
                    operation_id,
                    OperationPhase::Verifying,
                    false,
                    Some("sha256"),
                );
                continue;
            }
            Err(other) => return Err(other),
        }
    }
}

fn stop_verification(
    inner: &ManagerInner,
    workspace: &InstallWorkspace,
    operation_id: Uuid,
    control: &Arc<OperationControl>,
) -> Result<WorkerOutcome, ModelError> {
    let mut resume = workspace
        .read_resume()?
        .ok_or(ModelError::OperationNotFound(operation_id))?;
    resume.intent = ResumeIntent::Paused;
    workspace.write_resume(&resume)?;
    inner.registry.set_phase(
        operation_id,
        if control.is_cancelled() {
            OperationPhase::Cancelled
        } else {
            OperationPhase::Paused
        },
        false,
        None,
    );
    Ok(WorkerOutcome::Stopped)
}

#[allow(clippy::too_many_arguments)]
fn download_members(
    inner: &ManagerInner,
    operation_id: Uuid,
    job: &DownloadJob,
    workspace: &InstallWorkspace,
    resume: &ResumeFile,
    control: &Arc<OperationControl>,
) -> Result<Option<FetchResult>, ModelError> {
    let manifest = &job.manifest;
    let shared = SharedDownload::new(
        resume.clone(),
        manifest.size_bytes,
        inner.registry.clone(),
        workspace.staging_dir().to_path_buf(),
        inner.space.clone(),
        operation_id,
    );
    let mirror = inner.network.mirror_base_url.as_deref();
    let mut sources: Vec<Vec<SourceCandidate>> = Vec::with_capacity(manifest.files.len());
    // A member counts as done only when its final file verifies. A `.part` that
    // reached its full length while pausing is not installed: it still needs
    // the rename, and skipping it would leave verification to hash a missing
    // file.
    let mut installed: Vec<bool> = Vec::with_capacity(manifest.files.len());
    for (index, member) in manifest.files.iter().enumerate() {
        let candidates = source_candidates(member, job.source_id.as_deref(), mirror)?;
        let verified = workspace.member_is_verified(member)?;
        if verified {
            shared.mark_complete_without_etag(index, member)?;
        }
        installed.push(verified);
        sources.push(candidates);
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let workers = manifest.files.len().min(2);
        for _ in 0..workers {
            scope.spawn(|| loop {
                if control.is_cancelled() {
                    shared.set_stop(FetchResult::Cancelled);
                    return;
                }
                if control.is_paused() {
                    shared.set_stop(FetchResult::Paused);
                    return;
                }
                if shared.aborted() {
                    return;
                }
                let index = next.fetch_add(1, Ordering::SeqCst);
                if index >= manifest.files.len() {
                    return;
                }
                let member = &manifest.files[index];
                if installed[index] {
                    continue;
                }
                let Some(_slot) = inner.slots.acquire(control.as_ref()) else {
                    shared.set_stop(if control.is_cancelled() {
                        FetchResult::Cancelled
                    } else {
                        FetchResult::Paused
                    });
                    return;
                };
                let resume_member = match shared.member(index) {
                    Some(member) => member,
                    None => return,
                };
                let position = FilePosition {
                    path: member.path.clone(),
                    index: member.shard_index,
                    count: member.shard_count,
                };
                inner.registry.set_file(operation_id, position.clone());
                let result = download_one(
                    inner,
                    operation_id,
                    workspace,
                    member,
                    index,
                    &sources[index],
                    resume_member.source_index,
                    control,
                    &shared,
                    position,
                );
                match result {
                    Ok(FetchResult::Complete(_)) => {}
                    Ok(stop) => {
                        shared.set_stop(stop);
                        return;
                    }
                    Err(error) => {
                        shared.set_error(error);
                        return;
                    }
                }
            });
        }
    });
    shared.into_result()
}

#[derive(Debug, Clone)]
struct SourceCandidate {
    index: usize,
    url: String,
}

fn source_candidates(
    member: &FileMember,
    source_id: Option<&str>,
    mirror: Option<&str>,
) -> Result<Vec<SourceCandidate>, ModelError> {
    let mut candidates = Vec::new();
    let mut matched_filter = false;
    for (index, source) in member.sources.iter().enumerate() {
        if let Some(filter) = source_id {
            if !source.contains(filter) {
                continue;
            }
        }
        matched_filter = true;
        if let Some(base) = mirror {
            let mirrored = mirror_url(base, source)?;
            let url = mirrored.to_string();
            if !candidates.iter().any(|candidate: &SourceCandidate| candidate.url == url) {
                candidates.push(SourceCandidate { index, url });
            }
        }
        if !candidates
            .iter()
            .any(|candidate: &SourceCandidate| candidate.url == *source)
        {
            candidates.push(SourceCandidate {
                index,
                url: source.clone(),
            });
        }
    }
    if source_id.is_some() && !matched_filter {
        return Err(ModelError::SourceNotFound {
            status: 0,
            host: source_id.unwrap_or_default().to_string(),
        });
    }
    if candidates.is_empty() {
        return Err(ModelError::SourceNotFound {
            status: 0,
            host: member.path.clone(),
        });
    }
    Ok(candidates)
}

#[allow(clippy::too_many_arguments)]
fn download_one(
    inner: &ManagerInner,
    operation_id: Uuid,
    workspace: &InstallWorkspace,
    member: &FileMember,
    index: usize,
    candidates: &[SourceCandidate],
    preferred_index: usize,
    control: &Arc<OperationControl>,
    shared: &SharedDownload,
    position: FilePosition,
) -> Result<FetchResult, ModelError> {
    let preferred = candidates
        .iter()
        .find(|candidate| candidate.index == preferred_index)
        .or_else(|| candidates.first())
        .ok_or(ModelError::SourceNotFound {
            status: 0,
            host: member.path.clone(),
        })?;
    let resume_member = shared.member(index).unwrap_or(ResumeMember {
        path: member.path.clone(),
        expected_sha256: member.sha256.clone(),
        expected_size_bytes: member.size_bytes,
        received_bytes: 0,
        source_index: preferred.index,
        etag: None,
        last_modified: None,
    });
    let part = workspace.part_path(member);
    let observer = MemberObserver {
        shared,
        index,
        position: position.clone(),
    };
    let headers: Vec<(String, String)> = Vec::new();
    let request = super::download::MemberRequest {
        url: &preferred.url,
        expected_size: member.size_bytes,
        part: &part,
        resume_etag: resume_member.etag.as_deref(),
        resume_last_modified: resume_member.last_modified.as_deref(),
        extra_headers: &headers,
    };
    let result = inner.client.fetch_member(&request, &inner.retry, control.as_ref(), &observer)?;
    if let FetchResult::Complete(transfer) = &result {
        let final_path = workspace.member_path(member)?;
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).map_err(|source| ModelError::io(parent, source))?;
        }
        if final_path.exists() {
            fs::remove_file(&final_path).map_err(|source| ModelError::io(&final_path, source))?;
        }
        sync_file(&part)?;
        fs::rename(&part, &final_path).map_err(|source| ModelError::io(&final_path, source))?;
        if let Some(parent) = final_path.parent() {
            sync_dir(parent)?;
        }
        shared.mark_complete(
            index,
            member,
            transfer.etag.as_deref(),
            transfer.last_modified.as_deref(),
        )?;
        inner
            .registry
            .set_file(operation_id, position);
    }
    Ok(result)
}

/// One operation's in-flight `resume.json` model, shared by the two member
/// workers. Every checkpoint rewrites the file atomically.
struct SharedDownload {
    state: Mutex<SharedState>,
    /// Serialises resume writes so a checkpoint can never overwrite a newer
    /// one with a stale snapshot.
    persist: Mutex<()>,
    operation_id: Uuid,
    total_bytes: u64,
    registry: Arc<Registry>,
    staging: PathBuf,
    space: Arc<SpaceLedger>,
}

struct SharedState {
    resume: ResumeFile,
    error: Option<Box<ModelError>>,
    stop: Option<FetchResult>,
    last_sample_at: Instant,
    last_sample_bytes: u64,
    bytes_per_second: Option<f64>,
}

impl SharedDownload {
    fn new(
        resume: ResumeFile,
        total_bytes: u64,
        registry: Arc<Registry>,
        staging: PathBuf,
        space: Arc<SpaceLedger>,
        operation_id: Uuid,
    ) -> Self {
        let received = resume.received_total();
        Self {
            state: Mutex::new(SharedState {
                resume,
                error: None,
                stop: None,
                last_sample_at: Instant::now(),
                last_sample_bytes: received,
                bytes_per_second: None,
            }),
            persist: Mutex::new(()),
            operation_id,
            total_bytes,
            registry,
            staging,
            space,
        }
    }

    fn member(&self, index: usize) -> Option<ResumeMember> {
        self.state
            .lock()
            .ok()?
            .resume
            .files
            .get(index)
            .cloned()
    }

    fn aborted(&self) -> bool {
        match self.state.lock() {
            Ok(state) => state.error.is_some() || state.stop.is_some(),
            Err(_) => true,
        }
    }

    fn set_error(&self, error: ModelError) {
        if let Ok(mut state) = self.state.lock() {
            if state.error.is_none() {
                state.error = Some(Box::new(error));
            }
        }
    }

    fn set_stop(&self, stop: FetchResult) {
        if let Ok(mut state) = self.state.lock() {
            if state.stop.is_none() {
                state.stop = Some(stop);
            }
        }
    }

    fn on_progress(&self, index: usize, done: u64, position: &FilePosition) {
        let (aggregate, bytes_per_second, eta_seconds) = match self.state.lock() {
            Ok(mut state) => {
                if let Some(member) = state.resume.files.get_mut(index) {
                    member.received_bytes = done;
                }
                let aggregate = state.resume.received_total();
                let now = Instant::now();
                let elapsed = now.duration_since(state.last_sample_at);
                if elapsed >= Duration::from_millis(200) {
                    let delta = aggregate.saturating_sub(state.last_sample_bytes) as f64;
                    state.bytes_per_second = Some(delta / elapsed.as_secs_f64());
                    state.last_sample_at = now;
                    state.last_sample_bytes = aggregate;
                }
                let bytes_per_second = state.bytes_per_second;
                let remaining = self.total_bytes.saturating_sub(aggregate);
                let eta_seconds = bytes_per_second
                    .filter(|rate| *rate > 1024.0)
                    .map(|rate| (remaining as f64 / rate).round() as u64);
                (aggregate, bytes_per_second, eta_seconds)
            }
            Err(_) => return,
        };
        self.registry.progress(
            self.operation_id,
            ProgressUpdate {
                bytes_done: aggregate,
                bytes_total: self.total_bytes,
                file: Some(position.clone()),
                queue_position: None,
                transfer_bytes_per_second: bytes_per_second,
                eta_seconds,
                force: false,
            },
        );
    }

    fn on_checkpoint(
        &self,
        index: usize,
        done: u64,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) {
        let _persist = match self.persist.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        let (resume, aggregate) = match self.state.lock() {
            Ok(mut state) => {
                if let Some(member) = state.resume.files.get_mut(index) {
                    member.received_bytes = done;
                    member.etag = etag.map(str::to_string);
                    member.last_modified = last_modified.map(str::to_string);
                }
                (state.resume.clone(), state.resume.received_total())
            }
            Err(_) => return,
        };
        if let Err(error) = write_resume_at(&self.staging, &resume) {
            self.set_error(error);
            return;
        }
        if let Err(error) = self.space.update(self.operation_id, aggregate) {
            self.set_error(error);
        }
    }

    fn mark_complete(
        &self,
        index: usize,
        member: &FileMember,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<(), ModelError> {
        let _persist = self
            .persist
            .lock()
            .map_err(|_| ModelError::Worker("download state poisoned".into()))?;
        let (resume, aggregate) = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| ModelError::Worker("download state poisoned".into()))?;
            if let Some(entry) = state.resume.files.get_mut(index) {
                entry.received_bytes = member.size_bytes;
                entry.etag = etag.map(str::to_string);
                entry.last_modified = last_modified.map(str::to_string);
            }
            (state.resume.clone(), state.resume.received_total())
        };
        write_resume_at(&self.staging, &resume)?;
        self.space.update(self.operation_id, aggregate)?;
        self.registry.progress(
            self.operation_id,
            ProgressUpdate {
                bytes_done: aggregate,
                bytes_total: self.total_bytes,
                file: Some(FilePosition {
                    path: member.path.clone(),
                    index: member.shard_index,
                    count: member.shard_count,
                }),
                queue_position: None,
                transfer_bytes_per_second: None,
                eta_seconds: None,
                force: true,
            },
        );
        Ok(())
    }

    fn mark_complete_without_etag(
        &self,
        index: usize,
        member: &FileMember,
    ) -> Result<(), ModelError> {
        let entry = self.member(index);
        let etag = entry.as_ref().and_then(|entry| entry.etag.clone());
        let last_modified = entry.and_then(|entry| entry.last_modified);
        self.mark_complete(index, member, etag.as_deref(), last_modified.as_deref())
    }

    fn into_result(self) -> Result<Option<FetchResult>, ModelError> {
        let state = self
            .state
            .into_inner()
            .map_err(|_| ModelError::Worker("download state poisoned".into()))?;
        if let Some(error) = state.error {
            return Err(*error);
        }
        Ok(state.stop)
    }
}

struct MemberObserver<'a> {
    shared: &'a SharedDownload,
    index: usize,
    position: FilePosition,
}

impl TransferObserver for MemberObserver<'_> {
    fn transfer_progress(&self, bytes_done: u64, _bytes_total: u64) {
        self.shared.on_progress(self.index, bytes_done, &self.position);
    }

    fn checkpoint(&self, bytes_done: u64, etag: Option<&str>, last_modified: Option<&str>) {
        self.shared
            .on_checkpoint(self.index, bytes_done, etag, last_modified);
    }
}

impl TransferControl for OperationControl {
    fn is_paused(&self) -> bool {
        OperationControl::is_paused(self)
    }

    fn is_cancelled(&self) -> bool {
        OperationControl::is_cancelled(self)
    }
}

fn open_workspace(
    inner: &ManagerInner,
    operation_id: Uuid,
    job: &DownloadJob,
) -> Result<InstallWorkspace, ModelError> {
    let root = inner.root();
    let staging = staging_dir(&root, operation_id);
    if staging.is_dir() {
        match InstallWorkspace::open(&root, operation_id) {
            Ok(workspace) if workspace.manifest() == &job.manifest => return Ok(workspace),
            _ => {
                fs::remove_dir_all(&staging).map_err(|source| ModelError::io(&staging, source))?;
            }
        }
    }
    InstallWorkspace::create(&root, operation_id, job.manifest.clone())
}

fn quarantine_member(
    models_root: &Path,
    operation_id: Uuid,
    workspace: &InstallWorkspace,
    member: &str,
) -> Result<(), ModelError> {
    let directory = models_root.join("quarantine").join(operation_id.to_string());
    fs::create_dir_all(&directory).map_err(|source| ModelError::io(&directory, source))?;
    // One bad file per operation: drop the previous copy before keeping a new
    // one, so a retry never holds two bad weights.
    if let Ok(entries) = fs::read_dir(&directory) {
        for entry in entries.flatten() {
            let _ = fs::remove_file(entry.path());
        }
    }
    let member_def = workspace
        .manifest()
        .files
        .iter()
        .find(|candidate| candidate.path == member)
        .ok_or_else(|| ModelError::ChecksumMismatch {
            member: member.to_string(),
        })?;
    let source = workspace.member_path(member_def)?;
    let part = workspace.part_path(member_def);
    let destination = directory.join(format!("{}.bad", file_key(member)));
    if source.exists() {
        fs::rename(&source, &destination)
            .map_err(|error| ModelError::io(&source, error))?;
    } else if part.exists() {
        fs::rename(&part, &destination).map_err(|error| ModelError::io(&part, error))?;
    }
    sync_dir(&directory)?;
    Ok(())
}

fn read_installed(directory: &Path) -> Result<InstalledModel, ModelError> {
    let manifest_path = directory.join("manifest.json");
    let manifest: Manifest = serde_json::from_slice(
        &fs::read(&manifest_path).map_err(|source| ModelError::io(&manifest_path, source))?,
    )?;
    manifest.validate()?;
    let receipt_path = directory.join("receipt.json");
    let receipt: Receipt = serde_json::from_slice(
        &fs::read(&receipt_path).map_err(|source| ModelError::io(&receipt_path, source))?,
    )?;
    let mut complete = true;
    for member in &manifest.files {
        let path = directory.join("files").join(&member.path);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.len() == member.size_bytes => {}
            _ => complete = false,
        }
    }
    Ok(InstalledModel {
        asset_id: receipt.asset_id,
        catalog_id: manifest.id.clone(),
        manifest_id: manifest.id.clone(),
        relative_path: format!("installed/{}", receipt.asset_id),
        aggregate_sha256: receipt.aggregate_sha256.clone(),
        size_bytes: manifest.size_bytes,
        provenance: receipt.provenance,
        complete,
        receipt,
    })
}

fn ensure_managed(models_root: &Path, path: &Path) -> Result<(), ModelError> {
    let root = fs::canonicalize(models_root)
        .map_err(|source| ModelError::denied(models_root, source))?;
    let canonical = fs::canonicalize(path).map_err(|source| ModelError::denied(path, source))?;
    if !canonical.starts_with(&root) || canonical == root {
        return Err(ModelError::UnsafePath(path.display().to_string()));
    }
    Ok(())
}

fn path_bytes(path: &Path) -> u64 {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return 0,
    };
    if metadata.is_file() {
        return metadata.len();
    }
    let mut total = 0;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            total += path_bytes(&entry.path());
        }
    }
    total
}

fn removal_digest(
    asset_id: &Uuid,
    bytes: u64,
    references: &AssetReferences,
    receipt: &Receipt,
) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(asset_id.as_bytes());
    hasher.update(bytes.to_le_bytes());
    hasher.update(receipt.aggregate_sha256.as_str().as_bytes());
    for profile in &references.provider_profiles {
        hasher.update(profile.as_bytes());
        hasher.update([0u8]);
    }
    for job in &references.job_ids {
        hasher.update(job.as_bytes());
        hasher.update([0u8]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Digest::of_hex(&hex).expect("sha256 output is valid")
}

fn new_token() -> String {
    format!(
        "{}{}",
        Uuid::now_v7().simple(),
        Uuid::now_v7().simple()
    )
}

enum ConfirmationKind {
    Remove { asset_id: Uuid, bytes: u64 },
    Cleanup {
        scope: CleanupScope,
        paths: Vec<String>,
    },
}

struct Confirmation {
    operation: ConfirmationKind,
    digest: Digest,
    expires_at: DateTime<Utc>,
}

struct FileSlots {
    capacity: usize,
    active: Mutex<usize>,
    available: Condvar,
}

impl FileSlots {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            active: Mutex::new(0),
            available: Condvar::new(),
        }
    }

    fn acquire<'a>(&'a self, control: &dyn TransferControl) -> Option<SlotGuard<'a>> {
        let mut active = self.active.lock().ok()?;
        loop {
            if control.is_cancelled() || control.is_paused() {
                return None;
            }
            if *active < self.capacity {
                *active += 1;
                return Some(SlotGuard { slots: self });
            }
            let (guard, _) = self
                .available
                .wait_timeout(active, Duration::from_millis(50))
                .ok()?;
            active = guard;
        }
    }
}

struct SlotGuard<'a> {
    slots: &'a FileSlots,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.slots.active.lock() {
            *active = active.saturating_sub(1);
        }
        self.slots.available.notify_one();
    }
}
