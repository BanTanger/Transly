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
    ApiError, Asset, AssetKind, AssetMetadata, AuthStyle, Digest, EffortLevel, ErrorCode, Id,
    KvCacheType, Label, ModelFile, ModelFormat, ModelMetadata, ModelRole, Protocol,
    ProviderCapabilities, ProviderDefaults, ProviderHeaders, ProviderKind, ProviderLimits,
    ProviderModels, ProviderPricing, ProviderProfile, ProviderRuntime, ProviderTransport,
    ResponseFormat, Retention, RuntimeBackend, Time,
};
use transly_runtime::catalog::{
    Arch, Backend, Catalog, CpuFeature, FileKind, HardwareSnapshot, LicenseDeclaration, Manifest,
    ManifestError, Os, OriginKind, RuntimeKind,
};
use transly_runtime::model_install::check_license;
use transly_runtime::model_install::error::ModelError;
use transly_runtime::model_install::import::{
    AuthorizedSources, ImportError, ImportSessions, InspectionSummary, InspectOptions,
    LicenseConfirmation, SourceFileInfo,
};
use transly_runtime::model_install::manager::ModelManager;
use transly_runtime::model_install::offline;
use transly_runtime::model_install::receipt::{CompletedInstall, InstalledModel};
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
use crate::jobs::JobFailure;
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

    /// Attach the packaged resource directory when one exists. The installer no
    /// longer bundles a runtime, so `None` is the normal release state and the
    /// models root is the only place a user-placed runtime is found.
    pub fn with_resources_opt(mut self, resources: Option<&Path>) -> Self {
        self.resources = resources.map(Path::to_path_buf);
        self
    }

    pub fn manager(&self) -> &ModelManager {
        &self.manager
    }

    pub(crate) fn grant_model_root(&self, path: &Path) -> Option<(Id, String)> {
        let scope = Id::try_from(uuid::Uuid::now_v7().to_string()).ok()?;
        let handle = self.grants.issue_directory(&scope, path).ok()?;
        Some((scope, handle.as_str().to_owned()))
    }

    /// Whether a runnable `llama-server` is present. The installer no longer
    /// bundles it; a user who downloads the runtime places it under the models
    /// root, and a dev tree may still stage one under `resources/`. The row
    /// never offers a load that cannot start.
    pub fn runtime_available(&self) -> bool {
        staged_llama_server(self.resources.as_deref(), &self.manager.models_root()).is_some()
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
        let measured = probe_hardware(self.resources.as_deref(), &self.manager.models_root());
        let mut cached = self
            .hardware
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        cached.get_or_insert_with(|| measured.clone());
        cached.clone().unwrap_or(measured)
    }
}

fn staged_llama_server(resources: Option<&Path>, models_root: &Path) -> Option<LlamaBinary> {
    crate::local_runtime::resolve_server(models_root, resources, "auto").map(LlamaBinary::new)
}

/// Probe this host once for the admission gate. A package without a runtime
/// still reports the measured host memory; the device rows then match nothing,
/// which is the honest answer rather than an invented budget.
fn probe_hardware(resources: Option<&Path>, models_root: &Path) -> HardwareRequest {
    let binary = staged_llama_server(resources, models_root).unwrap_or_else(|| {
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
    let operations = operations.with_resources_opt(resources);
    // Warm the admission probe off the command thread: the first download
    // click must not block on `llama-server --list-devices`.
    let cache = Arc::clone(&operations.hardware);
    let resource_dir = resources.map(Path::to_path_buf);
    let models_dir = models_root.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("transly-hardware-probe".to_owned())
        .spawn(move || {
            let measured = probe_hardware(resource_dir.as_deref(), &models_dir);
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
        "models_list" => {
            let default_profile = host
                .db
                .get_settings()
                .ok()
                .flatten()
                .and_then(|record| record.default_provider_profile_id);
            let local_asset = default_profile
                .and_then(|id| host.db.get_provider_profile(&id).ok())
                .filter(|profile| profile.kind == ProviderKind::Local)
                .and_then(|profile| profile.model_ref);
            let loaded = host.local_loaded_asset();
            let runtime = RuntimeView {
                available: operations.runtime_available(),
                local_asset: local_asset.as_ref(),
                loaded_asset: loaded.as_ref(),
            };
            to_json(models_list(&operations, host.db.as_ref(), runtime).map_err(model_error_to_api)?)
        }
        "models_load" => {
            let args = serde_json::from_value::<AssetArgs>(arguments).map_err(|_| invalid())?;
            to_json(models_load(&operations, host.db.as_ref(), host, args)?)
        }
        "models_unload" => {
            let args = serde_json::from_value::<AssetArgs>(arguments).map_err(|_| invalid())?;
            to_json(models_unload(host.db.as_ref(), host, args)?)
        }
        "models_get_operation" => {
            let args = serde_json::from_value::<OperationArgs>(arguments).map_err(|_| invalid())?;
            to_json(models_get_operation(&operations, args).map_err(model_error_to_api)?)
        }
        "models_download" => call_db!(DownloadArgs, models_download),
        "models_open_download" => call!(CatalogArgs, models_open_download),
        "models_open_runtime_download" => {
            to_json(models_open_runtime_download().map_err(model_error_to_api)?)
        }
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

/// The runtime facts `models_list` needs for one row. `local_asset` is the
/// model the default local profile selects; `loaded_asset` is the one the host
/// currently has running.
#[derive(Clone, Copy)]
pub struct RuntimeView<'a> {
    pub available: bool,
    pub local_asset: Option<&'a Id>,
    pub loaded_asset: Option<&'a Id>,
}

impl RuntimeView<'_> {
    fn projection(&self, asset_id: Option<&Id>) -> Option<RuntimeProjection> {
        let asset_id = asset_id?;
        if self.local_asset != Some(asset_id) && self.loaded_asset != Some(asset_id) {
            return None;
        }
        let state = if self.loaded_asset == Some(asset_id) {
            "ready"
        } else {
            "stopped"
        };
        Some(RuntimeProjection {
            state: state.to_owned(),
            detail: None,
            error_code: None,
        })
    }
}

/// `models_list`. Project the bundled catalog onto the WebView row shape.
///
/// An install whose `Asset(kind=model)` row is missing is reconciled here: the
/// receipt is the source of truth for the files, and a crash between the rename
/// and the insert must not leave a ready model with no asset id. The write is
/// idempotent and only runs when the row is absent.
pub fn models_list(
    operations: &ModelOperations,
    database: &Database,
    runtime: RuntimeView<'_>,
) -> Result<ModelListResult, ModelError> {
    let root = operations.manager().models_root();
    let bound: Vec<Id> = provider_profiles(database)?.into_iter()
        .filter(|profile| profile.kind == ProviderKind::Local)
        .filter_map(|profile| profile.model_ref)
        .collect();
    let installed_models: Vec<InstalledModel> = operations
        .manager()
        .installed()
        .into_iter()
        .filter(|model| catalog_receipt_matches(operations, model))
        .collect();
    let mut asset_by_catalog: BTreeMap<String, Id> = BTreeMap::new();
    for model in &installed_models {
        let Ok(asset_id) = Id::try_from(model.asset_id.to_string()) else {
            continue;
        };
        let present = database.get_asset(&asset_id).is_ok();
        if !present
            && register_installed_asset(database, &root, model, crate::jobs::util::now()).is_err()
        {
            continue;
        }
        asset_by_catalog.insert(model.catalog_id.clone(), asset_id);
    }
    let installed: BTreeMap<String, u64> = installed_models
        .iter()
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
        let asset_id = asset_by_catalog.get(&manifest.id).cloned();
        let blocked = download_blocked(manifest);
        // A row whose runtime this build does not ship has no executable path,
        // so offering its weights would only install something that can never
        // run. An already installed copy stays visible so the user can remove
        // it and reclaim the space.
        if blocked == Some("runtime_missing") && asset_id.is_none() && installed_bytes == 0 {
            continue;
        }
        let install = operations_by_catalog
            .get(&manifest.id)
            .map(project_install)
            .or_else(|| (installed_bytes > 0).then(project_installed_snapshot));
        items.push(ModelEntryProjection {
            catalog_id: manifest.id.clone(),
            asset_id: asset_id.as_ref().map(|id| id.as_str().to_owned()),
            name: manifest.family.clone(),
            role: manifest.role.as_str(),
            dependencies: manifest.dependencies.clone(),
            size_bytes: manifest.size_bytes,
            installed_bytes,
            downloadable: blocked.is_none(),
            license: project_license(manifest, database),
            install,
            runtime: runtime.projection(asset_id.as_ref()).or_else(|| {
                asset_id.as_ref().filter(|id| bound.contains(id)).map(|_| RuntimeProjection {
                    state: "stopped".to_owned(), detail: None, error_code: None,
                })
            }),
            download_url: first_weights_source(manifest).ok().map(str::to_owned),
            download_blocked: blocked,
            loadable: asset_id.is_some() && translation_manifest(manifest),
        });
    }
    Ok(ModelListResult {
        items,
        capabilities: ModelCapabilities {
            runtime: runtime.available,
            import: true,
            runtime_download_url: runtime_download_url(),
        },
    })
}

fn translation_manifest(manifest: &Manifest) -> bool {
    manifest.role == transly_runtime::catalog::Role::Translate
        && manifest.runtime == RuntimeKind::LlamaCpp
        && manifest.format == transly_runtime::catalog::Format::Gguf
}

fn catalog_receipt_matches(operations: &ModelOperations, model: &InstalledModel) -> bool {
    let Some(manifest) = operations.manager().catalog().get(&model.catalog_id) else {
        return false;
    };
    let receipt = &model.receipt;
    model.complete
        && manifest.aggregate_sha256 == receipt.aggregate_sha256
        && manifest.files.len() == receipt.file_hashes.len()
        && manifest.files.iter().all(|member| {
            receipt.file_hashes.iter().any(|file| {
                file.path == member.path
                    && file.size_bytes == member.size_bytes
                    && file.sha256 == member.sha256
            })
        })
}

pub(crate) fn verify_local_asset(
    operations: &ModelOperations,
    database: &Database,
    asset: &Asset,
) -> Result<(), ModelError> {
    let mismatch = || ModelError::ChecksumMismatch { member: asset.id.to_string() };
    let model = asset.metadata.model.as_ref().ok_or_else(mismatch)?;
    let manifest = operations.manager().catalog().require(model.catalog_id.as_str())?;
    if !translation_manifest(manifest) || !model.verified || asset.kind != AssetKind::Model
        || asset.sha256.as_ref() != Some(&manifest.aggregate_sha256)
    {
        return Err(mismatch());
    }
    if manifest.license.requires_acceptance {
        check_license(manifest, Some(&persisted_acceptance(database, manifest)?))?;
    }
    let uuid = parse_asset_id(asset.id.as_str())?;
    let installed = operations.manager().installed().into_iter()
        .find(|entry| entry.asset_id == uuid && entry.catalog_id == manifest.id)
        .ok_or_else(mismatch)?;
    if !catalog_receipt_matches(operations, &installed)
        || installed.receipt.manifest_digest != model.manifest_hash
        || model.files.len() != manifest.files.len()
    {
        return Err(mismatch());
    }
    let root = operations.manager().models_root();
    let files = root.join(&installed.relative_path).join("files");
    let managed = root.canonicalize().map_err(|_| mismatch())?;
    for (expected, stored) in manifest.files.iter().zip(&model.files) {
        let path = files.join(&expected.path);
        if stored.path != expected.path || stored.sha256 != expected.sha256
            || !path.canonicalize().is_ok_and(|path| path.starts_with(&managed))
            || transly_runtime::model_install::sha256_file(&path)? != expected.sha256
        {
            return Err(ModelError::ChecksumMismatch { member: expected.path.clone() });
        }
    }
    Ok(())
}

/// `models_load`: make one installed GGUF the selected local provider and start
/// its llama-server. The profile is created once per asset and reused after
/// that, so a second click never grows a duplicate preset.
///
/// The default selection is written only after the process starts. A missing
/// runtime or a busy session leaves the previously selected profile in place.
pub fn models_load(
    operations: &ModelOperations,
    database: &Database,
    host: &Host,
    args: AssetArgs,
) -> Result<ModelActivation, ApiError> {
    let _transition = host.local_transition()?;
    let uuid = parse_asset_id(&args.asset_id).map_err(model_error_to_api)?;
    let installed = operations
        .manager()
        .installed()
        .into_iter()
        .find(|model| model.asset_id == uuid && catalog_receipt_matches(operations, model))
        .ok_or_else(|| {
            api_error(
                ErrorCode::ModelUnavailable,
                "error.model_unavailable",
                false,
            )
        })?;
    let manifest = operations.manager().catalog().require(&installed.catalog_id)
        .map_err(|error| model_error_to_api(error.into()))?;
    if !translation_manifest(manifest) {
        return Err(api_error(ErrorCode::ModelUnavailable, "error.model_unavailable", false));
    }
    if manifest.license.requires_acceptance {
        let record = persisted_acceptance(database, manifest).map_err(model_error_to_api)?;
        check_license(manifest, Some(&record)).map_err(model_error_to_api)?;
    }
    let asset_id = register_installed_asset(
        database,
        &operations.manager().models_root(),
        &installed,
        crate::jobs::util::now(),
    )
    .map_err(model_error_to_api)?;
    let asset = database.get_asset(&asset_id).map_err(|_| {
        api_error(
            ErrorCode::ModelUnavailable,
            "error.model_unavailable",
            false,
        )
    })?;
    let (mut profile, changed) = resolve_local_profile(database, &asset).map_err(model_error_to_api)?;
    if changed {
        if let Some(runtime) = profile.runtime.as_mut() {
            let server = crate::local_runtime::resolve_server(
                &operations.manager().models_root(), operations.resources.as_deref(), "auto",
            );
            if server.as_deref().and_then(Path::parent).and_then(Path::file_name)
                == Some(std::ffi::OsStr::new("cpu"))
            {
                runtime.ctx_size = 4096;
                runtime.kv_type_k = KvCacheType::F16;
                runtime.kv_type_v = KvCacheType::F16;
                runtime.gpu_layers = 0;
            }
        }
    }
    host.load_local_runtime(&profile, &asset, true)
        .map_err(|error| JobFailure::from(error).to_api())?;
    if changed || local_default_id(database).map_err(model_error_to_api)?.as_ref() != Some(&profile.id) {
        if let Err(error) = persist_local_profile(database, &profile) {
            // Never leave a running process that the settings do not name.
            let _ = host.unload_local_runtime();
            return Err(model_error_to_api(error));
        }
    }
    Ok(ModelActivation {
        asset_id: Some(asset_id.as_str().to_owned()),
        profile_id: Some(profile.id.as_str().to_owned()),
        state: "ready".to_owned(),
    })
}

/// `models_unload`: stop and reap the loaded model, then remove the generated
/// local profile and clear its selection. A Job that still holds the runtime
/// gets a typed busy failure instead of a process killed under a live request.
/// Removing the generated profile is what lets the model be deleted afterward.
pub fn models_unload(
    database: &Database,
    host: &Host,
    args: AssetArgs,
) -> Result<ModelActivation, ApiError> {
    let _transition = host.local_transition()?;
    let uuid = parse_asset_id(&args.asset_id).map_err(model_error_to_api)?;
    if host.local_loaded_asset().as_ref().is_some_and(|id| id.as_str() == args.asset_id) {
        host.unload_local_runtime()
            .map_err(|error| JobFailure::from(error).to_api())?;
    }
    unbind_local_profile(database, &uuid).map_err(model_error_to_api)?;
    Ok(ModelActivation {
        asset_id: Some(args.asset_id),
        profile_id: None,
        state: "stopped".to_owned(),
    })
}

#[derive(Serialize)]
pub struct ModelActivation {
    pub asset_id: Option<String>,
    pub profile_id: Option<String>,
    pub state: String,
}

fn provider_profiles(database: &Database) -> Result<Vec<ProviderProfile>, ModelError> {
    database
        .read(|connection| {
            let mut statement =
                connection.prepare("SELECT id FROM provider_profile ORDER BY id")?;
            let mut rows = statement.query([])?;
            let mut profiles = Vec::new();
            while let Some(row) = rows.next()? {
                let raw: String = row.get(0)?;
                if let Ok(id) = Id::try_from(raw) {
                    if let Some(profile) = transly_store::fetch::provider_profile(connection, &id)?
                    {
                        profiles.push(profile);
                    }
                }
            }
            Ok(profiles)
        })
        .map_err(|error| ModelError::Worker(format!("provider profiles: {error}")))
}

fn local_default_id(database: &Database) -> Result<Option<Id>, ModelError> {
    Ok(database
        .get_settings()
        .map_err(|error| ModelError::Worker(format!("settings: {error}")))?
        .and_then(|record| record.default_provider_profile_id))
}

/// Find or build the local provider for one verified GGUF asset. `changed` is
/// true when the profile is new or was disabled, so the caller knows a write is
/// still required after a successful start.
fn resolve_local_profile(
    database: &Database,
    asset: &Asset,
) -> Result<(ProviderProfile, bool), ModelError> {
    let existing = provider_profiles(database)?.into_iter().find(|profile| {
        profile.kind == ProviderKind::Local && profile.model_ref.as_ref() == Some(&asset.id)
    });
    let now = crate::jobs::util::now();
    match existing {
        Some(mut profile) => {
            let changed = !profile.enabled;
            profile.enabled = true;
            profile.updated_at = now;
            Ok((profile, changed))
        }
        None => Ok((
            local_profile(asset, crate::jobs::util::new_id(), now)?,
            true,
        )),
    }
}

fn persist_local_profile(database: &Database, profile: &ProviderProfile) -> Result<(), ModelError> {
    let select = profile.clone();
    let now = crate::jobs::util::now();
    database
        .write(move |tx| {
            if tx.provider_profile(&select.id)?.is_some() {
                tx.connection().execute(
                    "UPDATE provider_profile SET enabled = 1, updated_at = ?2 WHERE id = ?1",
                    [select.id.as_str(), now.as_str()],
                )?;
            } else {
                tx.insert_provider_profile(&select)?;
            }
            let current = transly_store::fetch::settings(tx.connection())?;
            let (revision, value) = match current {
                Some(record) => (record.revision + 1, record.value),
                None => (1, transly_core::Settings::default()),
            };
            tx.write_settings(revision, Some(&select.id), &value, &now)?;
            Ok(())
        })
        .map_err(|error| ModelError::Worker(format!("local profile write: {error}")))
}

/// Delete the generated local profile for one asset and clear every settings
/// slot that named it, so `models_remove` no longer reports `MODEL_IN_USE`.
fn unbind_local_profile(database: &Database, asset_id: &Uuid) -> Result<(), ModelError> {
    let asset_id = Id::try_from(asset_id.to_string())
        .map_err(|_| ModelError::Worker("asset id is not UUIDv7".to_owned()))?;
    let Some(profile) = provider_profiles(database)?.into_iter().find(|profile| {
        profile.kind == ProviderKind::Local && profile.model_ref.as_ref() == Some(&asset_id)
    }) else {
        return Ok(());
    };
    let removed = profile.id.clone();
    let now = crate::jobs::util::now();
    database
        .write(move |tx| {
            tx.connection()
                .execute("DELETE FROM provider_profile WHERE id = ?1", [removed.as_str()])?;
            let current = transly_store::fetch::settings(tx.connection())?;
            let (revision, mut value) = match current {
                Some(record) => (record.revision + 1, record.value),
                None => return Ok(()),
            };
            if value.quality_overrides.fast.as_ref() == Some(&removed) {
                value.quality_overrides.fast = None;
            }
            if value.quality_overrides.standard.as_ref() == Some(&removed) {
                value.quality_overrides.standard = None;
            }
            if value.quality_overrides.refined.as_ref() == Some(&removed) {
                value.quality_overrides.refined = None;
            }
            let default = tx
                .connection()
                .query_row(
                    "SELECT default_provider_profile_id FROM settings WHERE id = 1",
                    [],
                    |row| row.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten();
            let keep = default
                .as_deref()
                .filter(|id| *id != removed.as_str())
                .and_then(|id| Id::try_from(id.to_owned()).ok());
            tx.write_settings(revision, keep.as_ref(), &value, &now)?;
            Ok(())
        })
        .map_err(|error| ModelError::Worker(format!("local profile unbind: {error}")))
}

fn local_profile(asset: &Asset, id: Id, now: Time) -> Result<ProviderProfile, ModelError> {
    let model = asset
        .metadata
        .model
        .as_ref()
        .ok_or_else(|| ModelError::Worker("model asset has no metadata".to_owned()))?;
    Ok(ProviderProfile {
        id,
        name: Label::try_from(format!("本地翻译 · {}", model.catalog_id.as_str()))
            .map_err(|_| ModelError::Worker("local profile name".to_owned()))?,
        kind: ProviderKind::Local,
        revision: 1,
        enabled: true,
        protocol: Protocol::LlamaServer,
        base_url: None,
        api_key_ref: None,
        auth_style: AuthStyle::None,
        model_ref: Some(asset.id.clone()),
        models: ProviderModels {
            translate: Some(model.catalog_id.clone()),
            structured: None,
            fast: None,
            vision: None,
        },
        capabilities: ProviderCapabilities {
            stream: true,
            json_object: true,
            json_schema: true,
            thinking_toggle: true,
            effort_levels: Vec::new(),
            vision: false,
            max_context: None,
        },
        pricing: ProviderPricing {
            input: None,
            output: None,
            cache_read: None,
            currency: Label::try_from("USD".to_owned()).expect("currency label"),
        },
        limits: ProviderLimits {
            rpm: None,
            tpm: None,
            concurrency: None,
            rpd: None,
        },
        defaults: ProviderDefaults {
            temperature: 0.2,
            max_tokens: 2048,
            thinking: false,
            effort: EffortLevel::None,
            response_format: ResponseFormat::None,
        },
        transport: ProviderTransport {
            // A cold model load is bounded by the runtime's own 90 s startup
            // deadline; the request budget covers the first token after that.
            timeout_ms: 300_000,
            max_retries: 0,
            proxy_ref: None,
        },
        headers: ProviderHeaders {
            http_referer: None,
            x_title: None,
            subscription_region: None,
        },
        runtime: Some(ProviderRuntime {
            backend: RuntimeBackend::Auto,
            ctx_size: 16_384,
            kv_type_k: KvCacheType::Q8_0,
            kv_type_v: KvCacheType::Q8_0,
            gpu_layers: -1,
            parallel: 1,
            runtime_version: Label::try_from("llama.cpp-b8360".to_owned())
                .map_err(|_| ModelError::Worker("runtime version".to_owned()))?,
        }),
        created_at: now.clone(),
        updated_at: now,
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
    /// The pinned llama.cpp release for this platform. The installer no longer
    /// bundles the runtime, so the model settings show this as a clickable
    /// download link; `null` on a platform with no matching release asset.
    pub runtime_download_url: Option<&'static str>,
}

/// The pinned llama.cpp release the app links to when the runtime is absent.
/// Keep the tag in step with `LLAMA_CPP_TAG` in `.github/workflows/release.yml`
/// and the asset names in `scripts/stage-llama-runtime.py`.
fn runtime_download_url() -> Option<&'static str> {
    if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        Some("https://github.com/ggml-org/llama.cpp/releases/download/b8360/llama-b8360-bin-macos-arm64.tar.gz")
    } else if cfg!(target_os = "macos") {
        Some("https://github.com/ggml-org/llama.cpp/releases/download/b8360/llama-b8360-bin-macos-x64.tar.gz")
    } else if cfg!(windows) && cfg!(target_arch = "x86_64") {
        Some("https://github.com/ggml-org/llama.cpp/releases/download/b8360/llama-b8360-bin-win-vulkan-x64.zip")
    } else {
        None
    }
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
    /// `offline_package` or `runtime_missing`; `null` when a download can run.
    pub download_blocked: Option<&'static str>,
    /// A translate-role GGUF the local llama-server can load.
    pub loadable: bool,
}

/// Why this build cannot fetch an entry, or `None` when a download can run.
fn download_blocked(manifest: &Manifest) -> Option<&'static str> {
    if !PACKAGED_RUNTIMES.contains(&manifest.runtime) {
        return Some("runtime_missing");
    }
    if manifest.files.is_empty() || manifest.files.iter().any(|file| file.sources.is_empty()) {
        return Some("offline_package");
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
    register_at(
        database,
        models_root,
        completed.asset_id,
        &completed.relative_path,
        created_at,
    )
}

/// The reconcile path: a complete receipt found by scanning, with no asset row.
pub fn register_installed_asset(
    database: &Database,
    models_root: &Path,
    installed: &InstalledModel,
    created_at: Time,
) -> Result<Id, ModelError> {
    register_at(
        database,
        models_root,
        installed.asset_id,
        &installed.relative_path,
        created_at,
    )
}

/// One idempotent `Asset(kind=model)` insert from a managed install directory.
fn register_at(
    database: &Database,
    models_root: &Path,
    uuid: Uuid,
    relative_path: &str,
    created_at: Time,
) -> Result<Id, ModelError> {
    let asset_id = Id::try_from(uuid.to_string())
        .map_err(|_| ModelError::Worker("asset id is not UUIDv7".to_owned()))?;
    let manifest_path = models_root.join(relative_path).join("manifest.json");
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
/// install may run. Only remotely sourced entries this build can execute may
/// enter the Job consent flow; unaccepted licenses remain a prompt, never an
/// automatic acceptance. Manual model-manager installs use their own policy.
pub fn auto_install_blocked(
    operations: &ModelOperations,
    database: &Database,
    catalog_id: &str,
) -> Option<&'static str> {
    let manifest = match operations.manager.catalog().get(catalog_id) {
        Some(manifest) => manifest,
        None => return Some("unknown_catalog"),
    };
    if manifest.origin.kind == OriginKind::Local {
        return Some("local_origin");
    }
    if let Some(reason) = download_blocked(manifest) {
        return Some(reason);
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

/// `models_open_runtime_download`. Opens the pinned llama.cpp release for this
/// platform in the user's browser. The installer no longer bundles the runtime,
/// so this link is the only way the model settings can offer it; the URL is
/// fixed here, never chosen by the WebView.
pub fn models_open_runtime_download() -> Result<(), ModelError> {
    let url = runtime_download_url().ok_or_else(|| ModelError::Io {
        path: "runtime download".to_owned(),
        source: std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no pinned llama.cpp release asset for this platform",
        ),
    })?;
    crate::update::open_external(url).map_err(|source| ModelError::Io {
        path: "open runtime download".to_owned(),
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

    #[test]
    fn a_runtime_under_the_models_root_is_found() {
        // The installer no longer bundles llama-server (issue #121); a user-placed
        // runtime must be available to both model discovery and loading.
        let dir = tempfile::tempdir().expect("temp root");
        let models_root = dir.path().join("models");
        let backend = models_root.join("runtime").join("llama").join("cpu");
        std::fs::create_dir_all(&backend).expect("runtime dir");
        let executable = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        std::fs::write(backend.join(executable), b"binary").expect("executable");
        let operations = build(&models_root, None).expect("model service");
        assert!(operations.runtime_available());
        assert!(staged_llama_server(None, &models_root).is_some());
        // A resource directory with no runtime falls through to the models root.
        assert!(staged_llama_server(Some(dir.path()), &models_root).is_some());
    }

    #[test]
    fn no_runtime_reports_none() {
        let dir = tempfile::tempdir().expect("temp root");
        assert!(staged_llama_server(None, dir.path()).is_none());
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

    fn local_asset() -> Asset {
        let id = Id::try_from("01a259d4-bff4-7050-be4f-f3bf06ba8683".to_owned()).expect("id");
        Asset {
            id: id.clone(),
            document_id: None,
            job_id: None,
            parent_asset_id: None,
            kind: AssetKind::Model,
            retention: Retention::Persistent,
            relative_path: format!("models/installed/{id}/manifest.json"),
            sha256: Some(Digest::of_hex(&"0".repeat(64)).expect("digest")),
            mime_type: "application/octet-stream".to_owned(),
            byte_size: 1,
            page_index: None,
            width_px: None,
            height_px: None,
            duration_ms: None,
            metadata: AssetMetadata {
                coordinate_space: None,
                derivation: None,
                translation_ids: Vec::new(),
                model: Some(ModelMetadata {
                    catalog_id: Label::try_from("qwen3-4b-q4_k_m".to_owned()).expect("catalog"),
                    format: ModelFormat::Gguf,
                    role: ModelRole::Translate,
                    verified: true,
                    manifest_hash: Digest::of_hex(&"0".repeat(64)).expect("digest"),
                    files: vec![ModelFile {
                        path: "model.gguf".to_owned(),
                        sha256: Digest::of_hex(&"0".repeat(64)).expect("digest"),
                        byte_size: 1,
                    }],
                }),
            },
            created_at: Time::try_from("2026-12-09T00:00:00.000Z".to_owned()).expect("time"),
        }
    }

    #[test]
    fn a_local_profile_is_selected_once_and_its_unbind_clears_every_slot() {
        let (_dir, _operations, db) = operations_and_db();
        let asset = local_asset();
        let stored = asset.clone();
        db.write(move |tx| tx.insert_asset(&stored))
            .expect("asset row");
        let (profile, changed) = resolve_local_profile(&db, &asset).expect("resolve");
        assert!(changed);
        assert_eq!(profile.kind, ProviderKind::Local);
        assert_eq!(profile.protocol, Protocol::LlamaServer);
        assert_eq!(profile.runtime.as_ref().expect("runtime").ctx_size, 16_384);
        persist_local_profile(&db, &profile).expect("persist");
        let settings = db.get_settings().expect("settings").expect("record");
        assert_eq!(settings.default_provider_profile_id, Some(profile.id.clone()));

        let (again, changed) = resolve_local_profile(&db, &asset).expect("resolve again");
        assert!(!changed);
        assert_eq!(again.id, profile.id);

        let mut value = settings.value;
        value.quality_overrides.standard = Some(profile.id.clone());
        db.write_settings(
            settings.revision + 1,
            Some(profile.id.clone()),
            value,
            crate::jobs::util::now(),
        )
        .expect("quality override");

        unbind_local_profile(&db, &Uuid::parse_str(asset.id.as_str()).expect("uuid"))
            .expect("unbind");
        assert!(!provider_profiles(&db)
            .expect("profiles")
            .iter()
            .any(|profile| profile.kind == ProviderKind::Local));
        let settings = db.get_settings().expect("settings").expect("record");
        assert_eq!(settings.default_provider_profile_id, None);
        assert_eq!(settings.value.quality_overrides.standard, None);
    }

    #[test]
    fn auto_install_eligibility_matches_the_catalog_boundaries() {
        let (_dir, operations, db) = operations_and_db();
        // Supported remote entries can enter Job consent; the same predicate
        // keeps local-origin entries out, even when their runtime is shipped.
        assert_eq!(auto_install_blocked(&operations, &db, "qwen3-4b-q4_k_m"), None);
        assert_eq!(auto_install_blocked(&operations, &db, "silero-vad-onnx"), None);
        assert_eq!(auto_install_blocked(&operations, &db, "lama-onnx"), Some("local_origin"));
        assert_eq!(
            auto_install_blocked(&operations, &db, "manga-ocr-base"),
            Some("local_origin")
        );
        // A gated entry without a persisted acceptance is never auto-accepted.
        assert_eq!(
            auto_install_blocked(&operations, &db, "comic-text-detector-onnx"),
            Some("license_required")
        );
        assert_eq!(
            auto_install_blocked(&operations, &db, "hunyuan-mt-7b-q4_k_m"),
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

    #[test]
    fn accepting_detector_license_opens_the_same_job_install_gate() {
        let (_dir, operations, db) = operations_and_db();
        let catalog_id = "comic-text-detector-onnx";
        assert_eq!(
            auto_install_blocked(&operations, &db, catalog_id),
            Some("license_required")
        );
        let manifest = operations
            .manager
            .catalog()
            .require(catalog_id)
            .expect("detector catalog entry");
        models_accept_license(
            &operations,
            &db,
            AcceptLicenseRequest {
                catalog_id: catalog_id.to_owned(),
                license_text_sha256: manifest.license.text_sha256.to_string(),
                declaration: LicenseDeclaration::PrivateUse,
            },
        )
        .expect("explicit license acceptance");
        assert_eq!(auto_install_blocked(&operations, &db, catalog_id), None);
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
        assert_eq!(blocked("lama-onnx"), None);
        let catalog = Catalog::embedded().expect("catalog");
        let mut incomplete = catalog.require("lama-onnx").expect("LaMA").clone();
        incomplete.files[1].sources.clear();
        assert_eq!(download_blocked(&incomplete), Some("offline_package"));
    }

    #[test]
    fn the_model_list_omits_rows_this_build_cannot_run() {
        let (_dir, operations, db) = operations_and_db();
        let list = models_list(
            &operations,
            &db,
            RuntimeView {
                available: false,
                local_asset: None,
                loaded_asset: None,
            },
        )
        .expect("list");
        let ids: Vec<&str> = list
            .items
            .iter()
            .map(|item| item.catalog_id.as_str())
            .collect();
        // No executable runtime means no row: the weights would be dead weight.
        assert!(!ids.contains(&"whisper-turbo-ct2"));
        assert!(!ids.contains(&"whisper-turbo-ggml"));
        assert!(!ids.contains(&"silero-vad-ggml"));
        // Every runtime the package executes keeps its row.
        assert!(ids.contains(&"sensevoice-small-int8"));
        assert!(ids.contains(&"silero-vad-onnx"));
        assert!(ids.contains(&"qwen3-4b-q4_k_m"));
        assert!(ids.contains(&"rapidocr-ppocrv5-onnx"));
    }
}
