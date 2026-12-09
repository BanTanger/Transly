//! Tauri command implementations for the model manager
//! (`docs/design/16-model-manager.md` §5, §9 and §10). T31 owns command
//! registration and `lib.rs`; this module only exposes real functions plus
//! their argument/result types.
//!
//! # Prerequisite: the T06 file-grant surface
//!
//! The native picker hands Rust a path; only Rust may read it. This module is
//! written against the T06 `transly_store::assets` API and must not open a path
//! itself:
//!
//! ```text
//! FileGrants::issue_file(scope: &Id, picked: impl AsRef<Path>) -> Result<GrantId, GrantError>
//! FileGrants::issue_directory(scope: &Id, picked: impl AsRef<Path>) -> Result<GrantId, GrantError>
//! FileGrants::open_file(scope: &Id, grant: &GrantId) -> Result<AuthorizedFile, GrantError>
//! FileGrants::open_directory(scope: &Id, grant: &GrantId) -> Result<AuthorizedDirectory, GrantError>
//! AuthorizedFile::file_name(&self) -> &str          // display name for the member
//! AuthorizedFile::byte_size(&self) -> u64
//! AuthorizedFile::read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize>
//! ```
//!
//! No path string ever crosses back to the WebView; grant handles are opaque.
//!
//! # Runtime vs app
//!
//! `ModelManager` writes the receipt, renames the directory and emits the
//! completed event. It never writes SQLite. `register_model_asset` is the app's
//! side of that contract: it turns `CompletedInstall` into one
//! `Asset(kind=model)` insertion through the single T05 writer.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use transly_core::{
    ApiError, Asset, AssetKind, AssetMetadata, Digest, ErrorCode, Id, Label, ModelFile, ModelFormat,
    ModelMetadata, ModelRole, Retention, Time,
};
use transly_runtime::catalog::{
    Arch, Backend, Catalog, CpuFeature, FileKind, HardwareSnapshot, LicenseDeclaration, Manifest,
    ManifestError, OriginKind, Os, RuntimeKind,
};
use transly_runtime::model_install::check_license;
use transly_runtime::model_install::error::ModelError;
use transly_runtime::model_install::import::{
    AuthorizedSources, ImportError, ImportSessions, InspectionSummary, InspectOptions,
    LicenseConfirmation, SourceFileInfo,
};
use transly_runtime::model_install::manager::ModelManager;
use transly_runtime::model_install::offline;
use transly_runtime::model_install::receipt::CompletedInstall;
use transly_runtime::model_install::{
    AssetReferences, CleanupOutcome, CleanupPlan, CleanupScope, DownloadRequest, HttpClient,
    LicenseAcceptanceRecord, ManagerConfig, NetworkConfig, NoStructureCheck, OperationSnapshot,
    ReferenceProbe, RemovalOutcome, RemovalPlan, RootMigration,
};
use transly_runtime::hardware::{
    BackendKind, HardwareSnapshot as ProbeSnapshot, LlamaBinary, ProbeResult, SystemProcessRunner,
};
use transly_store::assets::{AuthorizedFile, FileGrants, GrantError, GrantId};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use transly_store::model_license::ModelLicenseAcceptance;
use transly_store::{Database, LicenseDeclaration as StoredDeclaration};

/// The WebView-facing phase-one request. `handles` are opaque grant tokens from
/// the native picker; `scope_id` is the opaque grant scope the picker issued
/// them under, never a path.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImportInspectRequest {
    pub scope_id: String,
    pub handles: Vec<String>,
    pub template_id: Option<String>,
}

/// Phase two. `license_declaration` is required when the inspection says the
/// license needs acceptance; the text digest must be the one shown to the user.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImportCommitRequest {
    pub inspection_id: String,
    pub confirmed_aggregate_sha256: String,
    pub license_declaration: Option<LicenseDeclaration>,
    pub license_text_sha256: Option<String>,
}

/// Offline package request: a published non-GGUF catalog entry plus the
/// authorized files of that package.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OfflineInspectRequest {
    pub catalog_id: String,
    pub scope_id: String,
    pub handles: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportCommitResult {
    pub operation_id: String,
    pub asset_id: String,
    pub state: String,
    pub bundle_relative_path: String,
}

/// Hardware facts as the probe hands them to `models_download`. The catalog
/// admission gate needs the same shape the probe produces (T09 owns the probe).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HardwareRequest {
    pub os: Os,
    pub arch: Arch,
    pub physical_ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub cpu_features: Vec<CpuFeature>,
    pub device_budget_bytes: BTreeMap<Backend, u64>,
}

impl From<HardwareRequest> for HardwareSnapshot {
    fn from(request: HardwareRequest) -> Self {
        Self {
            os: request.os,
            arch: request.arch,
            physical_ram_bytes: request.physical_ram_bytes,
            available_ram_bytes: request.available_ram_bytes,
            cpu_features: request.cpu_features,
            device_budget_bytes: request.device_budget_bytes,
        }
    }
}

/// `models_accept_license`. `license_text_sha256` is the hex digest the UI was
/// shown; it must equal the bundled manifest's license text digest.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AcceptLicenseRequest {
    pub catalog_id: String,
    pub license_text_sha256: String,
    pub declaration: LicenseDeclaration,
}

#[derive(Clone, Debug, Serialize)]
pub struct LicenseAcceptanceReceipt {
    pub catalog_id: String,
    pub license_text_sha256: String,
    pub declaration: LicenseDeclaration,
    pub accepted_at: String,
}

/// `models_download`. The optional license pair is required only for a gated
/// entry; it is verified, persisted and then carried into the install receipt.
///
/// `hardware` is measured by the app when the WebView omits it: the design's
/// command signature is `(catalog_id, source_id, intent_key)`, and a WebView
/// cannot supply trustworthy device budgets anyway.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DownloadArgs {
    pub catalog_id: String,
    pub source_id: Option<String>,
    pub intent_key: String,
    #[serde(default)]
    pub hardware: Option<HardwareRequest>,
    pub license_text_sha256: Option<String>,
    pub declaration: Option<LicenseDeclaration>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OperationArgs {
    pub operation_id: String,
}

/// `models_open_download`. The catalog key selects the pinned URL inside the
/// embedded catalog; the WebView never supplies a URL to open.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CatalogArgs {
    pub catalog_id: String,
}

/// `models_resume`. Without a fresh acceptance pair the persisted one for the
/// current license text is used; a changed text yields `LICENSE_REQUIRED`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResumeArgs {
    pub operation_id: String,
    pub license_text_sha256: Option<String>,
    pub declaration: Option<LicenseDeclaration>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AssetArgs {
    pub asset_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TokenArgs {
    pub confirmation_token: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CleanupPlanArgs {
    pub scope: CleanupScope,
}

/// `models_migrate_root`. The target is a directory grant from the native
/// picker, never a WebView path; `intent_key` makes a repeat click return the
/// same outcome.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MigrateRootArgs {
    pub scope_id: String,
    pub handle: String,
    pub intent_key: String,
}

struct InspectionGrants {
    scope: Id,
    handles: BTreeMap<String, GrantId>,
    files: Vec<SourceFileInfo>,
    license_text_sha256: Option<Digest>,
    manifest: Manifest,
}

/// Model-import state the app owns for one process.
pub struct ModelOperations {
    manager: Arc<ModelManager>,
    grants: Arc<FileGrants>,
    sessions: Mutex<ImportSessions>,
    inspections: Mutex<BTreeMap<String, InspectionGrants>>,
    migrations: Mutex<BTreeMap<String, RootMigration>>,
    /// Packaged resource directory: where the staged `llama-server` lives for
    /// the hardware probe. `None` keeps host facts only.
    resources: Option<PathBuf>,
    /// Measured hardware for the catalog admission gate, probed once. Shared
    /// with the warm-up thread `build` starts so the first download click does
    /// not pay for the probe on the command thread.
    hardware: Arc<Mutex<Option<HardwareRequest>>>,
}

impl ModelOperations {
    pub fn new(manager: Arc<ModelManager>, grants: Arc<FileGrants>) -> Self {
        Self {
            manager,
            grants,
            sessions: Mutex::new(ImportSessions::new()),
            inspections: Mutex::new(BTreeMap::new()),
            migrations: Mutex::new(BTreeMap::new()),
            resources: None,
            hardware: Arc::new(Mutex::new(None)),
        }
    }

    /// Attach the packaged resource directory so the admission probe can list
    /// devices through the staged `llama-server`.
    pub fn with_resources(mut self, resources: impl Into<PathBuf>) -> Self {
        self.resources = Some(resources.into());
        self
    }

    pub fn manager(&self) -> &ModelManager {
        &self.manager
    }

    /// The measured hardware facts `models_download` hands to the catalog
    /// admission gate. The probe runs the staged `llama-server --list-devices`
    /// under its own deadline, so it runs once: `build` warms it on a worker
    /// thread and this method reuses the result.
    fn hardware(&self) -> HardwareRequest {
        if let Some(hardware) = self
            .hardware
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            return hardware.clone();
        }
        let measured = probe_hardware(self.resources.as_deref());
        let mut cached = self
            .hardware
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        cached.get_or_insert_with(|| measured.clone());
        cached.clone().unwrap_or(measured)
    }
}

/// The staged `llama-server` under `runtime/llama/<backend>/`, if this package
/// ships one. The shipped macOS and Windows packages each carry exactly one
/// backend; a development tree may carry none.
fn staged_llama_server(resources: &Path) -> Option<LlamaBinary> {
    let root = resources.join("runtime").join("llama");
    let executable = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let mut backends: Vec<PathBuf> = std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    backends.sort();
    backends
        .into_iter()
        .map(|directory| directory.join(executable))
        .find(|candidate| candidate.is_file())
        .map(LlamaBinary::new)
}

/// Probe this host once for the admission gate. A package without a staged
/// runtime still reports the measured host memory; the device rows then match
/// nothing, which is the honest answer rather than an invented budget.
fn probe_hardware(resources: Option<&Path>) -> HardwareRequest {
    let binary = resources
        .and_then(staged_llama_server)
        .unwrap_or_else(|| {
            LlamaBinary::new(if cfg!(windows) {
                "llama-server-absent.exe"
            } else {
                "llama-server-absent"
            })
        });
    hardware_request(&transly_runtime::hardware::probe_system(
        &binary,
        &SystemProcessRunner,
        env!("CARGO_PKG_VERSION"),
    ))
}

/// Project the measured snapshot onto the catalog's admission shape. An
/// unmeasured value stays `0`, so it matches no `minimum_hardware` row.
fn hardware_request(snapshot: &ProbeSnapshot) -> HardwareRequest {
    let mut device_budget_bytes: BTreeMap<Backend, u64> = BTreeMap::new();
    for device in &snapshot.devices {
        if device.probe_result != ProbeResult::Available {
            continue;
        }
        let Some(backend) = admission_backend(device.backend) else {
            continue;
        };
        let budget = device_budget_bytes.entry(backend).or_insert(0);
        *budget = (*budget).max(device.effective_budget_bytes);
    }
    let mut cpu_features: Vec<CpuFeature> = Vec::new();
    for feature in &snapshot.cpu_features {
        let parsed = match feature.to_ascii_uppercase().as_str() {
            "AVX2" => Some(CpuFeature::Avx2),
            "NEON" => Some(CpuFeature::Neon),
            _ => None,
        };
        if let Some(parsed) = parsed {
            if !cpu_features.contains(&parsed) {
                cpu_features.push(parsed);
            }
        }
    }
    HardwareRequest {
        os: if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Windows
        },
        arch: if cfg!(target_arch = "aarch64") {
            Arch::Aarch64
        } else {
            Arch::X86_64
        },
        physical_ram_bytes: snapshot.physical_ram_bytes.unwrap_or(0),
        available_ram_bytes: snapshot.available_ram_bytes.unwrap_or(0),
        cpu_features,
        device_budget_bytes,
    }
}

fn admission_backend(backend: BackendKind) -> Option<Backend> {
    match backend {
        BackendKind::Metal => Some(Backend::Metal),
        BackendKind::Vulkan => Some(Backend::Vulkan),
        BackendKind::Cuda => Some(Backend::Cuda),
        BackendKind::Rocm => Some(Backend::Rocm),
        BackendKind::Cpu => Some(Backend::Cpu),
        BackendKind::Unknown => None,
    }
}

/// Build the resident model service over `models_root`. `None` means the model
/// service is not connected this session (no catalog, no HTTP client, or an
/// unwritable root); the command surface reports that honestly instead of
/// fabricating a ready model list.
pub fn build(models_root: &Path, resources: Option<&Path>) -> Option<ModelOperations> {
    let catalog = match Catalog::embedded() {
        Ok(catalog) => Arc::new(catalog.clone()),
        Err(error) => {
            eprintln!("transly-app warn model_service_catalog {error}");
            crate::logging::log_event(crate::logging::LogEvent::new(
                "warn",
                "model_service",
                "model_service_catalog",
            ));
            return None;
        }
    };
    let client = match HttpClient::production(&NetworkConfig::default()) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("transly-app warn model_service_http {error}");
            crate::logging::log_event(crate::logging::LogEvent::new(
                "warn",
                "model_service",
                "model_service_http",
            ));
            return None;
        }
    };
    let config = ManagerConfig::new(client, Arc::new(NoStructureCheck));
    let manager = match ModelManager::new(models_root, catalog, config) {
        Ok(manager) => Arc::new(manager),
        Err(error) => {
            eprintln!("transly-app warn model_service_manager {error}");
            crate::logging::log_event(crate::logging::LogEvent::new(
                "warn",
                "model_service",
                "model_service_manager",
            ));
            return None;
        }
    };
    let operations = ModelOperations::new(manager, Arc::new(FileGrants::new()));
    let Some(resources) = resources else {
        return Some(operations);
    };
    let operations = operations.with_resources(resources);
    // Warm the admission probe off the command thread: the first download
    // click must not block on `llama-server --list-devices`.
    let cache = Arc::clone(&operations.hardware);
    let resource_dir = resources.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("transly-hardware-probe".to_owned())
        .spawn(move || {
            let measured = probe_hardware(Some(&resource_dir));
            let mut cached = cache.lock().unwrap_or_else(|poison| poison.into_inner());
            if cached.is_none() {
                *cached = Some(measured);
            }
        });
    Some(operations)
}

/// Serialize a command result into the §2.9 envelope payload.
fn to_json<T: Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|_| api_error(ErrorCode::InternalError, "command.serialize", false))
}

/// Dispatch one `models_*` command to its operation. `None` model service is a
/// classified, retryable `MODEL_UNAVAILABLE`, never a silent success and never
/// `command.unknown`; the WebView renders the actionable remedy.
pub fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    let Some(operations) = host.model_operations() else {
        return Err(api_error(
            ErrorCode::ModelUnavailable,
            "error.model_service_unavailable",
            true,
        ));
    };
    let invalid = || api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false);
    macro_rules! call_db {
        ($ty:ty, $func:path) => {{
            let args = serde_json::from_value::<$ty>(arguments).map_err(|_| invalid())?;
            to_json($func(&operations, host.db.as_ref(), args).map_err(model_error_to_api)?)
        }};
    }
    macro_rules! call {
        ($ty:ty, $func:path) => {{
            let args = serde_json::from_value::<$ty>(arguments).map_err(|_| invalid())?;
            to_json($func(&operations, args).map_err(model_error_to_api)?)
        }};
    }
    match command {
        "models_list" => to_json(models_list(&operations, host.db.as_ref()).map_err(model_error_to_api)?),
        "models_get_operation" => {
            let args = serde_json::from_value::<OperationArgs>(arguments).map_err(|_| invalid())?;
            to_json(models_get_operation(&operations, args).map_err(model_error_to_api)?)
        }
        "models_download" => call_db!(DownloadArgs, models_download),
        "models_open_download" => call!(CatalogArgs, models_open_download),
        "models_pause" => call!(OperationArgs, models_pause),
        "models_resume" => call_db!(ResumeArgs, models_resume),
        "models_cancel" => call!(OperationArgs, models_cancel),
        "models_accept_license" => call_db!(AcceptLicenseRequest, models_accept_license),
        "models_remove_plan" => call_db!(AssetArgs, models_remove_plan),
        "models_remove" => call_db!(TokenArgs, models_remove),
        "models_cleanup_plan" => call!(CleanupPlanArgs, models_cleanup_plan),
        "models_cleanup" => call!(TokenArgs, models_cleanup),
        "models_migrate_root" => call!(MigrateRootArgs, models_migrate_root),
        "models_import_inspect" => call!(ImportInspectRequest, models_import_inspect),
        "models_import_offline_inspect" => call!(OfflineInspectRequest, models_import_offline_inspect),
        "models_import_commit" => call_db!(ImportCommitRequest, models_import_commit),
        _ => Err(api_error(ErrorCode::InvalidArgument, "command.unknown", false)),
    }
}

fn model_error_to_api(error: ModelError) -> ApiError {
    // The specific install error travels in the operation snapshot the UI
    // re-reads; at the command boundary it collapses to a classified, generic
    // model failure so a raw code or source never leaks through the envelope.
    let code = match error.code() {
        "MODEL_IN_USE" => ErrorCode::ModelInUse,
        "DEPENDENCY_MISSING" => ErrorCode::DependencyMissing,
        "PERMISSION_DENIED" | "PATH_DENIED" => ErrorCode::PermissionDenied,
        "INVALID_ARGUMENT" | "MANIFEST_INVALID" => ErrorCode::InvalidArgument,
        _ => ErrorCode::ModelUnavailable,
    };
    api_error(code, "error.model_operation", error.retryable())
}

/// `models_list`. Project the bundled catalog onto the WebView row shape. The
/// runtime machine is not delivered by this ticket, so `runtime` is always
/// `null` and `capabilities.runtime` is `false`; a row is never invented for a
/// catalog entry that fails to project.
pub fn models_list(
    operations: &ModelOperations,
    database: &Database,
) -> Result<ModelListResult, ModelError> {
    let installed: BTreeMap<String, u64> = operations
        .manager()
        .installed()
        .into_iter()
        .filter(|model| model.complete)
        .map(|model| (model.catalog_id.clone(), model.size_bytes))
        .collect();
    let operations_by_catalog: BTreeMap<String, OperationSnapshot> = operations
        .manager()
        .operations()
        .into_iter()
        .filter_map(|snapshot| snapshot.catalog_id.clone().map(|id| (id, snapshot)))
        .collect();
    let mut items = Vec::new();
    for manifest in operations.manager().catalog().manifests() {
        let installed_bytes = installed.get(&manifest.id).copied().unwrap_or(0);
        let install = operations_by_catalog
            .get(&manifest.id)
            .map(project_install)
            .or_else(|| (installed_bytes > 0).then(project_installed_snapshot));
        items.push(ModelEntryProjection {
            catalog_id: manifest.id.clone(),
            asset_id: None,
            name: manifest.family.clone(),
            role: manifest.role.as_str(),
            dependencies: manifest.dependencies.clone(),
            size_bytes: manifest.size_bytes,
            installed_bytes,
            downloadable: is_downloadable(manifest),
            license: project_license(manifest, database),
            install,
            runtime: None,
            download_url: if manifest.origin.kind == OriginKind::Local {
                None
            } else {
                first_weights_source(manifest).ok().map(str::to_owned)
            },
            download_blocked: download_blocked(manifest),
        });
    }
    Ok(ModelListResult {
        items,
        capabilities: ModelCapabilities {
            runtime: false,
            import: true,
        },
    })
}

/// `models_get_operation`.
pub fn models_get_operation(
    operations: &ModelOperations,
    request: OperationArgs,
) -> Result<OperationSnapshot, ModelError> {
    let operation_id = parse_operation_id(&request.operation_id)?;
    operations
        .manager()
        .operation(operation_id)
        .ok_or(ModelError::OperationNotFound(operation_id))
}

#[derive(Serialize)]
pub struct ModelListResult {
    pub items: Vec<ModelEntryProjection>,
    pub capabilities: ModelCapabilities,
}

#[derive(Serialize)]
pub struct ModelCapabilities {
    pub runtime: bool,
    pub import: bool,
}

/// Whether `models_download` can fetch this entry at all.
///
/// A `local` origin manifest names no member source by design (§3: controlled
/// builds and offline packages), so a download click could only ever end in
/// `SOURCE_NOT_FOUND`. The row must not offer that action at all.
fn is_downloadable(manifest: &Manifest) -> bool {
    !manifest.files.is_empty()
        && manifest
            .files
            .iter()
            .all(|file| !file.sources.is_empty())
}

#[derive(Serialize)]
pub struct ModelEntryProjection {
    pub catalog_id: String,
    pub asset_id: Option<String>,
    pub name: String,
    /// Catalog role (`translate` / `asr` / `ocr` / `detect` / `inpaint`).
    pub role: &'static str,
    /// Other catalog ids this entry needs; empty when standalone.
    pub dependencies: Vec<String>,
    pub size_bytes: u64,
    pub installed_bytes: u64,
    pub downloadable: bool,
    pub license: Option<LicenseProjection>,
    pub install: Option<InstallProjection>,
    pub runtime: Option<RuntimeProjection>,
    /// The first pinned weights URL; `null` when this build pins no source.
    pub download_url: Option<String>,
    /// `offline_package`; `null` when a download can run.
    pub download_blocked: Option<&'static str>,
}

/// Why this build cannot fetch an entry, or `None` when a download can run.
/// A local built-in package has no remote source, and a manifest whose runtime
/// this build does not ship would install weights nothing can execute. A
/// restricted license still downloads after its own acceptance gate.
fn download_blocked(manifest: &Manifest) -> Option<&'static str> {
    if manifest.origin.kind == OriginKind::Local {
        return Some("offline_package");
    }
    if !PACKAGED_RUNTIMES.contains(&manifest.runtime) {
        return Some("runtime_missing");
    }
    None
}

/// Runtime kinds this build ships. `llama.cpp` is the bundled `llama-server`
/// sidecar under `runtime/llama/<backend>/` (enforced by
/// `scripts/audit-package.py`); the engine package collects `sherpa_onnx` and
/// `onnxruntime`. No package carries `faster-whisper`/CTranslate2,
/// `whisper-cli` or `transformers`, so those weights would install a model that
/// can never run.
const PACKAGED_RUNTIMES: [RuntimeKind; 3] = [
    RuntimeKind::LlamaCpp,
    RuntimeKind::SherpaOnnx,
    RuntimeKind::Onnxruntime,
];

/// The URL the row shows and `models_open_download` opens: the first source of
/// the first weights member. Both callers must agree, so the lookup lives here.
fn first_weights_source(manifest: &Manifest) -> Result<&str, ManifestError> {
    let member = manifest
        .files
        .iter()
        .find(|member| member.kind == FileKind::Weights)
        .ok_or_else(|| ManifestError::MissingSource(manifest.id.clone()))?;
    member
        .sources
        .first()
        .map(String::as_str)
        .ok_or_else(|| ManifestError::MissingSource(member.path.clone()))
}

#[derive(Serialize)]
pub struct LicenseProjection {
    pub requires_acceptance: bool,
    pub accepted: bool,
    pub text_sha256: Option<String>,
    pub declaration: Option<String>,
}

#[derive(Serialize)]
pub struct InstallProjection {
    pub phase: String,
    pub operation_id: Option<String>,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
    pub file_index: Option<u32>,
    pub file_count: Option<u32>,
    pub partial_retained: bool,
    pub queue_position: Option<u32>,
    pub error_code: Option<String>,
    pub retryable: bool,
    pub seq: u64,
}

#[derive(Serialize)]
pub struct RuntimeProjection {
    pub state: String,
    pub detail: Option<String>,
    pub error_code: Option<String>,
}

fn project_install(snapshot: &OperationSnapshot) -> InstallProjection {
    let (bytes_done, bytes_total) = if snapshot.bytes_total > 0 {
        (Some(snapshot.bytes_done), Some(snapshot.bytes_total))
    } else {
        (None, None)
    };
    InstallProjection {
        phase: snapshot.phase.as_str().to_owned(),
        operation_id: Some(snapshot.operation_id.to_string()),
        bytes_done,
        bytes_total,
        file_index: snapshot.file.as_ref().map(|file| file.index),
        file_count: snapshot.file.as_ref().map(|file| file.count),
        partial_retained: snapshot.partial_retained,
        queue_position: snapshot.queue_position,
        error_code: snapshot.error.as_ref().map(|error| error.code.clone()),
        retryable: snapshot.error.as_ref().is_some_and(|error| error.retryable),
        seq: snapshot.seq,
    }
}

fn project_installed_snapshot() -> InstallProjection {
    InstallProjection {
        phase: "installed".to_owned(),
        operation_id: None,
        bytes_done: None,
        bytes_total: None,
        file_index: None,
        file_count: None,
        partial_retained: false,
        queue_position: None,
        error_code: None,
        retryable: false,
        seq: 0,
    }
}

fn project_license(manifest: &Manifest, database: &Database) -> Option<LicenseProjection> {
    if !manifest.license.requires_acceptance {
        return None;
    }
    let accepted = database
        .license_acceptance(&manifest.id, &manifest.license.text_sha256)
        .ok()
        .flatten()
        .is_some();
    Some(LicenseProjection {
        requires_acceptance: true,
        accepted,
        text_sha256: Some(manifest.license.text_sha256.as_str()[7..].to_owned()),
        declaration: None,
    })
}

/// Issue grants for files a native picker returned. T22/T31 call this from the
/// picker callback, never from a WebView-supplied path.
pub fn authorize_picked_files(
    grants: &FileGrants,
    scope: &Id,
    picked: &[PathBuf],
) -> Result<Vec<String>, ModelError> {
    let mut handles = Vec::with_capacity(picked.len());
    for path in picked {
        let grant = grants.issue_file(scope, path).map_err(|error| {
            ModelError::PathDenied {
                // Never echo the picked path: this error can reach the WebView.
                path: "model import source".to_owned(),
                source: io::Error::new(io::ErrorKind::PermissionDenied, error.to_string()),
            }
        })?;
        handles.push(grant.as_str().to_owned());
    }
    Ok(handles)
}

/// `models_import_inspect`.
pub fn models_import_inspect(
    operations: &ModelOperations,
    request: ImportInspectRequest,
) -> Result<InspectionSummary, ModelError> {
    let scope = Id::try_from(request.scope_id).map_err(|_| ModelError::UnsafePath("scope".to_owned()))?;
    let sources = grant_sources(&operations.grants, &scope, &request.handles)?;
    let options = InspectOptions {
        template_id: request.template_id,
    };
    let inspection = operations
        .sessions
        .lock()
        .map_err(|_| ModelError::Worker("import sessions poisoned".to_owned()))?
        .inspect_gguf(
            operations.manager.catalog(),
            &sources,
            &options,
            current_time(),
        )
        .map_err(map_import_error)?;
    let summary = inspection.summary.clone();
    operations
        .inspections
        .lock()
        .map_err(|_| ModelError::Worker("inspection map poisoned".to_owned()))?
        .insert(
            summary.inspection_id.clone(),
            InspectionGrants {
                scope,
                handles: sources.handles.clone(),
                files: sources.files.clone(),
                license_text_sha256: summary
                    .license_text_sha256
                    .as_deref()
                    .and_then(|hex| Digest::of_hex(hex).ok()),
                manifest: inspection.manifest,
            },
        );
    Ok(summary)
}

/// `models_import_offline_inspect` for a built-in non-GGUF catalog package.
pub fn models_import_offline_inspect(
    operations: &ModelOperations,
    request: OfflineInspectRequest,
) -> Result<InspectionSummary, ModelError> {
    let scope = Id::try_from(request.scope_id).map_err(|_| ModelError::UnsafePath("scope".to_owned()))?;
    let sources = grant_sources(&operations.grants, &scope, &request.handles)?;
    let catalog = operations.manager.catalog();
    let mut sessions = operations
        .sessions
        .lock()
        .map_err(|_| ModelError::Worker("import sessions poisoned".to_owned()))?;
    let inspection = offline::inspect_offline(
        &mut sessions,
        catalog,
        &request.catalog_id,
        &sources,
        current_time(),
    )
    .map_err(map_import_error)?;
    let summary = inspection.summary.clone();
    operations
        .inspections
        .lock()
        .map_err(|_| ModelError::Worker("inspection map poisoned".to_owned()))?
        .insert(
            summary.inspection_id.clone(),
            InspectionGrants {
                scope,
                handles: sources.handles.clone(),
                files: sources.files.clone(),
                license_text_sha256: summary
                    .license_text_sha256
                    .as_deref()
                    .and_then(|hex| Digest::of_hex(hex).ok()),
                manifest: inspection.manifest,
            },
        );
    Ok(summary)
}

/// `models_import_commit`.
///
/// The copy and the install run on the caller's thread. T31 may move this onto
/// its task pool, but it must not return before `install_staged` has recorded
/// the operation: a copy failure is reported here and must not leave an
/// operation stuck in `verifying`.
pub fn models_import_commit(
    operations: &ModelOperations,
    database: &Database,
    request: ImportCommitRequest,
) -> Result<ImportCommitResult, ModelError> {
    let inspection = operations
        .inspections
        .lock()
        .map_err(|_| ModelError::Worker("inspection map poisoned".to_owned()))?
        .remove(&request.inspection_id)
        .ok_or_else(|| ModelError::Worker("inspection is unknown or expired".to_owned()))?;
    let sources = GrantSources {
        grants: operations.grants.clone(),
        scope: inspection.scope.clone(),
        files: inspection.files.clone(),
        handles: inspection.handles.clone(),
    };
    let confirmation = match request.license_declaration {
        Some(declaration) => {
            let digest = match request.license_text_sha256.as_deref() {
                Some(hex) => Digest::of_hex(hex)
                    .map_err(|_| ModelError::UnsafePath("license_text_sha256".to_owned()))?,
                None => inspection
                    .license_text_sha256
                    .clone()
                    .ok_or_else(|| ModelError::LicenseRequired(inspection.manifest.id.clone()))?,
            };
            Some(LicenseConfirmation {
                declaration,
                license_text_sha256: digest,
            })
        }
        None => None,
    };

    let mut sessions = operations
        .sessions
        .lock()
        .map_err(|_| ModelError::Worker("import sessions poisoned".to_owned()))?;
    let operation_id = Uuid::now_v7();
    let reservation = operations.manager.reserve_import(
        operation_id,
        &inspection.manifest.id,
        &inspection.manifest,
    )?;
    let staged = match sessions.commit(
        operation_id,
        &request.inspection_id,
        &request.confirmed_aggregate_sha256,
        confirmation,
        &sources,
        &operations.manager.models_root().join("staging"),
        current_time(),
    ) {
        Ok(staged) => staged,
        Err(error) => {
            let mapped = map_import_error(error);
            // Release the reservation, keep the operation visible as failed
            // instead of leaving it in `verifying` forever.
            let _ = operations.manager.fail_import(operation_id, &mapped);
            return Err(mapped);
        }
    };
    let outcome = ModelManager::install_staged(reservation, staged.into_staged_install())?;
    let asset_id = register_model_asset(
        database,
        &operations.manager.models_root(),
        &outcome.completed,
        current_time(),
    )?;
    Ok(ImportCommitResult {
        operation_id: outcome.operation.operation_id.to_string(),
        asset_id: asset_id.as_str().to_owned(),
        state: outcome.operation.phase.as_str().to_owned(),
        bundle_relative_path: outcome.completed.relative_path,
    })
}

/// The app side of the install event: one `Asset(kind=model)` row.
///
/// Idempotent: a crash between the directory rename and this insert is repaired
/// by calling it again for the same `CompletedInstall`.
pub fn register_model_asset(
    database: &Database,
    models_root: &Path,
    completed: &CompletedInstall,
    created_at: Time,
) -> Result<Id, ModelError> {
    let asset_id = Id::try_from(completed.asset_id.to_string())
        .map_err(|_| ModelError::Worker("asset id is not UUIDv7".to_owned()))?;
    let manifest_path = models_root
        .join(&completed.relative_path)
        .join("manifest.json");
    let manifest_json = std::fs::read_to_string(&manifest_path).map_err(|source| {
        ModelError::PathDenied {
            path: manifest_path.display().to_string(),
            source,
        }
    })?;
    let manifest: Manifest = serde_json::from_str(&manifest_json)
        .map_err(|error| ModelError::Worker(format!("installed manifest: {error}")))?;
    let manifest_hash = {
        let mut hasher = Sha256::new();
        hasher.update(manifest_json.as_bytes());
        let hex: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Digest::of_hex(&hex).map_err(|_| ModelError::Worker("manifest digest".to_owned()))?
    };
    let asset = model_asset(&asset_id, &manifest, manifest_hash, created_at)?;
    database
        .write(move |tx| {
            if tx.asset(&asset.id)?.is_some() {
                return Ok(());
            }
            tx.insert_asset(&asset)
        })
        .map_err(|error| ModelError::Worker(format!("model asset insert: {error}")))?;
    Ok(asset_id)
}

// ---------------------------------------------------------------------------
// Download, license, removal, cleanup and root migration commands
// ---------------------------------------------------------------------------

fn parse_operation_id(value: &str) -> Result<Uuid, ModelError> {
    Uuid::parse_str(value).map_err(|_| ModelError::UnsafePath("operation_id".to_owned()))
}

fn parse_asset_id(value: &str) -> Result<Uuid, ModelError> {
    Uuid::parse_str(value).map_err(|_| ModelError::UnsafePath("asset_id".to_owned()))
}

/// Accepts the hex digest the UI was shown, or the tagged `sha256:` form.
fn parse_digest(value: &str) -> Result<Digest, ModelError> {
    if value.starts_with("sha256:") {
        Digest::try_from(value.to_owned()).map_err(|_| ModelError::UnsafePath("digest".to_owned()))
    } else {
        Digest::of_hex(value).map_err(|_| ModelError::UnsafePath("digest".to_owned()))
    }
}

fn stored_declaration(declaration: LicenseDeclaration) -> StoredDeclaration {
    match declaration {
        LicenseDeclaration::RegionApplicable => StoredDeclaration::RegionApplicable,
        LicenseDeclaration::RegionRestricted => StoredDeclaration::RegionRestricted,
        LicenseDeclaration::PrivateUse => StoredDeclaration::PrivateUse,
    }
}

fn catalog_declaration(declaration: StoredDeclaration) -> LicenseDeclaration {
    match declaration {
        StoredDeclaration::RegionApplicable => LicenseDeclaration::RegionApplicable,
        StoredDeclaration::RegionRestricted => LicenseDeclaration::RegionRestricted,
        StoredDeclaration::PrivateUse => LicenseDeclaration::PrivateUse,
    }
}

/// Verifies the shown text digest against the bundled manifest and applies the
/// same region/private-use gate the install boundary uses.
fn acceptance_record(
    manifest: &Manifest,
    license_text_sha256: &str,
    declaration: LicenseDeclaration,
) -> Result<LicenseAcceptanceRecord, ModelError> {
    let digest = parse_digest(license_text_sha256)?;
    if digest != manifest.license.text_sha256 {
        return Err(ModelError::LicenseTextChanged(manifest.id.clone()));
    }
    let record = LicenseAcceptanceRecord {
        catalog_id: manifest.id.clone(),
        license_text_sha256: digest,
        accepted_at: Utc::now(),
        declaration,
    };
    check_license(manifest, Some(&record))?;
    Ok(record)
}

fn persist_acceptance(
    database: &Database,
    record: &LicenseAcceptanceRecord,
) -> Result<(), ModelError> {
    let stored = ModelLicenseAcceptance {
        catalog_id: record.catalog_id.clone(),
        license_text_sha256: record.license_text_sha256.clone(),
        declaration: stored_declaration(record.declaration),
        accepted_at: Time::try_from(
            record
                .accepted_at
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        )
        .map_err(|_| ModelError::Worker("acceptance timestamp".to_owned()))?,
    };
    database
        .write(move |tx| tx.record_license_acceptance(&stored))
        .map_err(|error| ModelError::Worker(format!("license acceptance: {error}")))
}

fn persisted_acceptance(
    database: &Database,
    manifest: &Manifest,
) -> Result<LicenseAcceptanceRecord, ModelError> {
    let stored = database
        .license_acceptance(&manifest.id, &manifest.license.text_sha256)
        .map_err(|error| ModelError::Worker(format!("license acceptance: {error}")))?
        .ok_or_else(|| ModelError::LicenseRequired(manifest.id.clone()))?;
    let accepted_at = chrono::DateTime::parse_from_rfc3339(stored.accepted_at.as_str())
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| ModelError::Worker("acceptance timestamp".to_owned()))?;
    Ok(LicenseAcceptanceRecord {
        catalog_id: manifest.id.clone(),
        license_text_sha256: stored.license_text_sha256,
        accepted_at,
        declaration: catalog_declaration(stored.declaration),
    })
}

/// `models_accept_license`. Records the acceptance for the exact bundled text.
pub fn models_accept_license(
    operations: &ModelOperations,
    database: &Database,
    request: AcceptLicenseRequest,
) -> Result<LicenseAcceptanceReceipt, ModelError> {
    let manifest = operations
        .manager
        .catalog()
        .require(&request.catalog_id)?
        .clone();
    let record = acceptance_record(
        &manifest,
        &request.license_text_sha256,
        request.declaration,
    )?;
    persist_acceptance(database, &record)?;
    Ok(LicenseAcceptanceReceipt {
        catalog_id: record.catalog_id,
        license_text_sha256: record.license_text_sha256.to_string(),
        declaration: record.declaration,
        accepted_at: record.accepted_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    })
}

/// `models_download`. A repeated `intent_key` returns the same active
/// operation. A gated entry persists the acceptance before the first request.
pub fn models_download(
    operations: &ModelOperations,
    database: &Database,
    request: DownloadArgs,
) -> Result<OperationSnapshot, ModelError> {
    let manifest = operations
        .manager
        .catalog()
        .require(&request.catalog_id)?
        .clone();
    let acceptance = match (request.license_text_sha256.as_deref(), request.declaration) {
        (Some(text), Some(declaration)) => {
            let record = acceptance_record(&manifest, text, declaration)?;
            persist_acceptance(database, &record)?;
            Some(record)
        }
        _ => None,
    };
    operations.manager.start_download(DownloadRequest {
        catalog_id: request.catalog_id,
        source_id: request.source_id,
        intent_key: request.intent_key,
        hardware: request
            .hardware
            .map(HardwareSnapshot::from)
            .unwrap_or_else(|| operations.hardware().into()),
        acceptance,
    })
}

/// Why a Job must not auto-install a missing catalog model, or `None` when the
/// install may run. A Job may only fetch an entry this build can execute, and
/// it never auto-accepts a license: a gated entry whose exact license text has
/// no persisted acceptance stays blocked.
pub fn auto_install_blocked(
    operations: &ModelOperations,
    database: &Database,
    catalog_id: &str,
) -> Option<&'static str> {
    let manifest = match operations.manager.catalog().get(catalog_id) {
        Some(manifest) => manifest,
        None => return Some("unknown_catalog"),
    };
    if let Some(reason) = download_blocked(manifest) {
        return Some(reason);
    }
    if !is_downloadable(manifest) {
        return Some("not_downloadable");
    }
    if manifest.license.requires_acceptance && persisted_acceptance(database, manifest).is_err() {
        return Some("license_required");
    }
    None
}

/// `models_auto_install`. A Job whose stage failed on a missing catalog model
/// asks the model service to install that exact entry. No license is ever
/// auto-accepted: a gated entry reuses the persisted acceptance for the bundled
/// license text, and [`auto_install_blocked`] already refused an unaccepted
/// one. Download ownership stays in `ModelManager`; this only starts it.
pub fn models_auto_install(
    operations: &ModelOperations,
    database: &Database,
    catalog_id: &str,
    intent_key: &str,
) -> Result<OperationSnapshot, ModelError> {
    let manifest = operations.manager.catalog().require(catalog_id)?.clone();
    let acceptance = if manifest.license.requires_acceptance {
        Some(persisted_acceptance(database, &manifest)?)
    } else {
        None
    };
    operations.manager.start_download(DownloadRequest {
        catalog_id: catalog_id.to_owned(),
        source_id: None,
        intent_key: intent_key.to_owned(),
        hardware: operations.hardware().into(),
        acceptance,
    })
}

/// `models_open_download`. Opens the entry's pinned weights URL in the user's
/// browser. The URL is resolved from the embedded catalog by `catalog_id`, so
/// this can never become an opener for a URL the WebView chooses.
pub fn models_open_download(
    operations: &ModelOperations,
    request: CatalogArgs,
) -> Result<(), ModelError> {
    let manifest = operations
        .manager()
        .catalog()
        .require(&request.catalog_id)?;
    let url = first_weights_source(manifest)?;
    crate::update::open_external(url).map_err(|source| ModelError::Io {
        path: "open download page".to_owned(),
        source,
    })
}

/// `models_pause`. Keeps the partial and `resume.json`; nothing else pauses a
/// download, so closing the settings surface cannot cancel one.
pub fn models_pause(
    operations: &ModelOperations,
    request: OperationArgs,
) -> Result<OperationSnapshot, ModelError> {
    operations
        .manager
        .pause(parse_operation_id(&request.operation_id)?)
}

/// `models_cancel`. Retains the partial like pause; only explicit cleanup
/// deletes bytes.
pub fn models_cancel(
    operations: &ModelOperations,
    request: OperationArgs,
) -> Result<OperationSnapshot, ModelError> {
    operations
        .manager
        .cancel(parse_operation_id(&request.operation_id)?)
}

/// `models_resume`. Re-uses the persisted acceptance for the current license
/// text when the caller did not just accept a new one.
pub fn models_resume(
    operations: &ModelOperations,
    database: &Database,
    request: ResumeArgs,
) -> Result<OperationSnapshot, ModelError> {
    let operation_id = parse_operation_id(&request.operation_id)?;
    let snapshot = operations
        .manager
        .operation(operation_id)
        .ok_or(ModelError::OperationNotFound(operation_id))?;
    let catalog_id = snapshot
        .catalog_id
        .clone()
        .ok_or(ModelError::OperationNotFound(operation_id))?;
    let manifest = operations.manager.catalog().require(&catalog_id)?.clone();
    let acceptance = if let (Some(text), Some(declaration)) =
        (request.license_text_sha256.as_deref(), request.declaration)
    {
        let record = acceptance_record(&manifest, text, declaration)?;
        persist_acceptance(database, &record)?;
        Some(record)
    } else if manifest.license.requires_acceptance {
        Some(persisted_acceptance(database, &manifest)?)
    } else {
        None
    };
    operations.manager.resume(operation_id, acceptance)
}

struct DatabaseReferences<'a> {
    database: &'a Database,
}

impl ReferenceProbe for DatabaseReferences<'_> {
    fn references(&self, asset_id: &Uuid) -> Result<AssetReferences, ModelError> {
        let asset_id = Id::try_from(asset_id.to_string())
            .map_err(|_| ModelError::Worker("asset id is not UUIDv7".to_owned()))?;
        let references = self
            .database
            .model_references(&asset_id)
            .map_err(|error| ModelError::Worker(format!("model references: {error}")))?;
        Ok(AssetReferences {
            provider_profiles: references
                .provider_profiles
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect(),
            job_ids: references.jobs.iter().map(|id| id.as_str().to_owned()).collect(),
            active_jobs: references
                .active_jobs
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect(),
        })
    }
}

/// `models_remove_plan`. Active jobs block with `MODEL_IN_USE`; bound Profiles
/// are listed and must be unbound before `models_remove`.
pub fn models_remove_plan(
    operations: &ModelOperations,
    database: &Database,
    request: AssetArgs,
) -> Result<RemovalPlan, ModelError> {
    let asset_id = parse_asset_id(&request.asset_id)?;
    operations
        .manager
        .remove_plan(&asset_id, &DatabaseReferences { database })
}

/// `models_remove`. Moves the managed installation to trash; the user's
/// imported source files are outside the managed root and are never touched.
pub fn models_remove(
    operations: &ModelOperations,
    database: &Database,
    request: TokenArgs,
) -> Result<RemovalOutcome, ModelError> {
    operations
        .manager
        .remove(&request.confirmation_token, &DatabaseReferences { database })
}

pub fn models_cleanup_plan(
    operations: &ModelOperations,
    request: CleanupPlanArgs,
) -> Result<CleanupPlan, ModelError> {
    operations.manager.cleanup_plan(request.scope)
}

pub fn models_cleanup(
    operations: &ModelOperations,
    request: TokenArgs,
) -> Result<CleanupOutcome, ModelError> {
    operations.manager.cleanup(&request.confirmation_token)
}

/// `models_migrate_root`. The target comes from a directory grant; a repeat
/// `intent_key` returns the stored outcome instead of migrating twice.
pub fn models_migrate_root(
    operations: &ModelOperations,
    request: MigrateRootArgs,
) -> Result<RootMigration, ModelError> {
    if let Ok(migrations) = operations.migrations.lock() {
        if let Some(outcome) = migrations.get(&request.intent_key) {
            return Ok(outcome.clone());
        }
    }
    let scope =
        Id::try_from(request.scope_id).map_err(|_| ModelError::UnsafePath("scope".to_owned()))?;
    let grant = GrantId::parse(&request.handle)
        .map_err(|_| ModelError::UnsafePath("grant handle".to_owned()))?;
    let directory = operations
        .grants
        .open_directory(&scope, &grant)
        .map_err(|error| permission_error(Path::new("model root"), error))?;
    let outcome = operations.manager.migrate_root(directory.path())?;
    operations
        .migrations
        .lock()
        .map_err(|_| ModelError::Worker("migration map poisoned".to_owned()))?
        .insert(request.intent_key, outcome.clone());
    Ok(outcome)
}

fn model_asset(
    asset_id: &Id,
    manifest: &Manifest,
    manifest_hash: Digest,
    created_at: Time,
) -> Result<Asset, ModelError> {
    let files = manifest
        .files
        .iter()
        .map(|member| ModelFile {
            path: member.path.clone(),
            sha256: member.sha256.clone(),
            byte_size: member.size_bytes,
        })
        .collect();
    Ok(Asset {
        id: asset_id.clone(),
        document_id: None,
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Model,
        retention: Retention::Persistent,
        relative_path: format!("models/installed/{asset_id}/manifest.json"),
        sha256: Some(manifest.aggregate_sha256.clone()),
        mime_type: "application/octet-stream".to_owned(),
        byte_size: manifest.size_bytes,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: Some(ModelMetadata {
                catalog_id: Label::try_from(manifest.id.as_str())
                    .map_err(|_| ModelError::Worker("manifest id is not a label".to_owned()))?,
                format: model_format(manifest.format),
                role: model_role(manifest.role),
                verified: true,
                manifest_hash,
                files,
            }),
        },
        created_at,
    })
}

fn model_format(format: transly_runtime::catalog::Format) -> ModelFormat {
    use transly_runtime::catalog::Format;
    match format {
        Format::Gguf => ModelFormat::Gguf,
        Format::WhisperGgml => ModelFormat::WhisperGgml,
        Format::Onnx => ModelFormat::Onnx,
        Format::Ctranslate2 => ModelFormat::Ctranslate2,
        Format::Safetensors => ModelFormat::Safetensors,
        Format::Torchscript => ModelFormat::Torchscript,
    }
}

fn model_role(role: transly_runtime::catalog::Role) -> ModelRole {
    use transly_runtime::catalog::Role;
    match role {
        Role::Translate => ModelRole::Translate,
        Role::Asr => ModelRole::Asr,
        Role::Ocr => ModelRole::Ocr,
        Role::Detect => ModelRole::Detect,
        Role::Inpaint => ModelRole::Inpaint,
    }
}

struct GrantSources {
    grants: Arc<FileGrants>,
    scope: Id,
    files: Vec<SourceFileInfo>,
    handles: BTreeMap<String, GrantId>,
}

impl AuthorizedSources for GrantSources {
    fn files(&self) -> &[SourceFileInfo] {
        &self.files
    }

    fn open(&self, path: &str) -> Result<Box<dyn Read + Send + '_>, ImportError> {
        let grant = self
            .handles
            .get(path)
            .ok_or_else(|| ImportError::SourceChanged {
                path: path.to_owned(),
            })?;
        let file = self
            .grants
            .open_file(&self.scope, grant)
            .map_err(|error| match error {
                GrantError::SourceChanged => ImportError::SourceChanged {
                    path: path.to_owned(),
                },
                other => ImportError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    other.to_string(),
                )),
            })?;
        Ok(Box::new(GrantReader { file }))
    }
}

struct GrantReader {
    file: AuthorizedFile,
}

impl Read for GrantReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read_chunk(buffer)
    }
}

fn grant_sources(
    grants: &Arc<FileGrants>,
    scope: &Id,
    handles: &[String],
) -> Result<GrantSources, ModelError> {
    let mut files = Vec::with_capacity(handles.len());
    let mut map = BTreeMap::new();
    for handle in handles {
        let grant = GrantId::parse(handle)
            .map_err(|_| ModelError::UnsafePath("grant handle".to_owned()))?;
        let file = grants
            .open_file(scope, &grant)
            .map_err(|error| permission_error(Path::new(handle), error))?;
        let name = file.file_name().to_owned();
        let size_bytes = file.byte_size();
        files.push(SourceFileInfo {
            path: name.clone(),
            size_bytes,
        });
        map.insert(name, grant);
    }
    Ok(GrantSources {
        grants: grants.clone(),
        scope: scope.clone(),
        files,
        handles: map,
    })
}

fn permission_error(path: &Path, error: GrantError) -> ModelError {
    match error {
        GrantError::SourceChanged => ModelError::SourceChanged {
            member: "model import source".to_owned(),
        },
        other => ModelError::PathDenied {
            path: path.display().to_string(),
            source: io::Error::new(io::ErrorKind::PermissionDenied, other.to_string()),
        },
    }
}

fn map_import_error(error: ImportError) -> ModelError {
    let code = error.code();
    ModelError::from_import_code(code, error.to_string())
}

fn current_time() -> Time {
    Time::try_from(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .expect("current time is RFC3339")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(catalog_id: &str) -> Option<&'static str> {
        let catalog = Catalog::embedded().expect("catalog");
        download_blocked(catalog.require(catalog_id).expect("published entry"))
    }

    /// A model service over a fresh temp models root plus an empty store, so
    /// eligibility and the network-gated install run against the real bundled
    /// catalog without touching the developer's own models directory.
    fn operations_and_db() -> (tempfile::TempDir, ModelOperations, Database) {
        let dir = tempfile::tempdir().expect("temp root");
        let operations = build(&dir.path().join("models"), None).expect("model service");
        let data_root = dir.path().join("data");
        std::fs::create_dir_all(&data_root).expect("data root");
        let db = Database::open(&data_root).expect("store");
        (dir, operations, db)
    }

    #[test]
    fn auto_install_eligibility_matches_the_catalog_boundaries() {
        let (_dir, operations, db) = operations_and_db();
        // The engine can execute this one, it has no license gate, and its
        // origin is remote: a Job may install it.
        assert_eq!(auto_install_blocked(&operations, &db, "silero-vad-onnx"), None);
        // A local/offline package has no remote source.
        assert_eq!(
            auto_install_blocked(&operations, &db, "lama-onnx"),
            Some("offline_package")
        );
        // A gated entry without a persisted acceptance is never auto-accepted.
        assert_eq!(
            auto_install_blocked(&operations, &db, "comic-text-detector-onnx"),
            Some("license_required")
        );
        // A runtime this build does not ship would install unusable weights.
        assert_eq!(
            auto_install_blocked(&operations, &db, "whisper-turbo-ggml"),
            Some("runtime_missing")
        );
        // A name that is not a catalog id at all.
        assert_eq!(
            auto_install_blocked(&operations, &db, "onnxruntime"),
            Some("unknown_catalog")
        );
    }

    /// The real install primitive against the live network, run only when
    /// `TRANSLY_TEST_NETWORK=1` (the repo rule: tests that need external
    /// weights must skip with a stated reason otherwise).
    #[test]
    fn auto_install_reaches_installed_over_the_network() {
        if std::env::var("TRANSLY_TEST_NETWORK").as_deref() != Ok("1") {
            eprintln!(
                "skip: auto_install_reaches_installed_over_the_network needs \
                 TRANSLY_TEST_NETWORK=1 (downloads silero-vad-onnx)"
            );
            return;
        }
        let (_dir, operations, db) = operations_and_db();
        let snapshot = models_auto_install(&operations, &db, "silero-vad-onnx", "test-auto-install")
            .expect("start download");
        let operation_id = snapshot.operation_id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut phase = snapshot.phase;
        while phase != transly_runtime::model_install::OperationPhase::Installed {
            assert!(
                std::time::Instant::now() < deadline,
                "install did not reach Installed within 120s: {phase:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(250));
            match operations.manager().operation(operation_id) {
                Some(snapshot) => phase = snapshot.phase,
                None => panic!("operation {operation_id} disappeared"),
            }
        }
        let installed = operations.manager().installed();
        assert!(
            installed
                .iter()
                .any(|model| model.catalog_id == "silero-vad-onnx"),
            "installed list should contain silero-vad-onnx: {installed:?}"
        );
    }

    #[test]
    fn a_runtime_this_build_does_not_ship_blocks_the_download() {
        // `whisper-turbo-ct2` needs CTranslate2/faster-whisper, which no package
        // ships: installing its 1.6 GB would leave a model that can never run.
        assert_eq!(blocked("whisper-turbo-ct2"), Some("runtime_missing"));
        assert_eq!(blocked("whisper-turbo-ggml"), Some("runtime_missing"));
        // The models the engine can actually run stay downloadable.
        assert_eq!(blocked("silero-vad-onnx"), None);
        assert_eq!(blocked("sensevoice-small-int8"), None);
        // llama.cpp is the bundled `llama-server` sidecar.
        assert_eq!(blocked("qwen3-4b-q4_k_m"), None);
        // The local origin reason still wins over the runtime check.
        assert_eq!(blocked("lama-onnx"), Some("offline_package"));
    }
}
