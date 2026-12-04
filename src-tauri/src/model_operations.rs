//! Tauri command implementations for model import (`docs/design/16-model-manager.md`
//! §5 and §9). T31 owns command registration and `lib.rs`; this module only
//! exposes real functions plus their argument/result types.
//!
//! # Prerequisite: the T06 file-grant surface
//!
//! The native picker hands Rust a path; only Rust may read it. This module is
//! written against the T06 `transly_store::assets` API and must not open a path
//! itself:
//!
//! ```text
//! FileGrants::issue_file(scope: &Id, picked: impl AsRef<Path>) -> Result<GrantId, GrantError>
//! FileGrants::open_file(scope: &Id, grant: &GrantId) -> Result<AuthorizedFile, GrantError>
//! AuthorizedFile::file_name(&self) -> &str          // display name for the member
//! AuthorizedFile::byte_size(&self) -> u64
//! AuthorizedFile::read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize>
//! ```
//!
//! `read_chunk` is `pub(crate)` in the T06 branch this worktree is based on, so
//! `lib.rs` must not declare this module until the parent merges T06 with the
//! accessor exposed. That is deliberate: the alternative is a second grant
//! implementation in the app, which would duplicate identity/size/hash
//! verification. No path string ever crosses back to the WebView.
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

use transly_core::{
    Asset, AssetKind, AssetMetadata, Digest, Id, Label, ModelFile, ModelFormat, ModelMetadata,
    ModelRole, Retention, Time,
};
use transly_runtime::catalog::{LicenseDeclaration, Manifest};
use transly_runtime::model_install::error::ModelError;
use transly_runtime::model_install::import::{
    AuthorizedSources, ImportError, ImportSessions, InspectionSummary, InspectOptions,
    LicenseConfirmation, SourceFileInfo,
};
use transly_runtime::model_install::manager::ModelManager;
use transly_runtime::model_install::offline;
use transly_runtime::model_install::receipt::CompletedInstall;
use transly_store::assets::{AuthorizedFile, FileGrants, GrantError, GrantId};
use transly_store::Database;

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

struct InspectionGrants {
    scope: Id,
    handles: Vec<GrantId>,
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
}

impl ModelOperations {
    pub fn new(manager: Arc<ModelManager>, grants: Arc<FileGrants>) -> Self {
        Self {
            manager,
            grants,
            sessions: Mutex::new(ImportSessions::new()),
            inspections: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn manager(&self) -> &ModelManager {
        &self.manager
    }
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
    let inspection = offline::inspect_offline(
        &mut operations
            .sessions
            .lock()
            .map_err(|_| ModelError::Worker("import sessions poisoned".to_owned()))?,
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
        handles: inspection.handles.iter().cloned().collect(),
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
        operations.manager.models_root(),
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
