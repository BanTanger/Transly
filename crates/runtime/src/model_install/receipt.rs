//! Staging, verification and the receipt (`design/16` §4 and §5).
//!
//! One `InstallWorkspace` owns one operation's staging area:
//!
//! ```text
//! staging/<operation_id>/manifest.json
//! staging/<operation_id>/resume.json
//! staging/<operation_id>/files/<member path>
//! ```
//!
//! `finish` is the only writer of `receipt.json` and the only code that renames
//! staging into `installed/<asset_id>`. It hashes every member, asks the format
//! verifier (GGUF parser and friends) for the structure check, re-checks the
//! license, fsyncs the tree, and only then renames. A crash before the rename
//! leaves a staging operation; a crash after it leaves a complete receipt that
//! the app can reconcile.
//!
//! Runtime never writes SQLite. `CompletedInstall` is the app's input to the
//! `Asset` transaction.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::catalog::{
    admission::requires_applicable_territory, aggregate_hex, Digest, FileKind, FileMember,
    LicenseDeclaration, Manifest, Provenance, Role,
};

use super::error::ModelError;

/// `resume.json` v1 (design §4). Unknown fields are a hard error so a future
/// schema bump cannot be mistaken for v1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeFile {
    pub operation_id: Uuid,
    pub manifest_digest: Digest,
    pub files: Vec<ResumeMember>,
    pub intent: ResumeIntent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeIntent {
    Active,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeMember {
    pub path: String,
    pub expected_sha256: Digest,
    pub expected_size_bytes: u64,
    pub received_bytes: u64,
    /// Index into `FileMember::sources`; resumed only with a strong validator.
    pub source_index: usize,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl ResumeFile {
    pub fn new(
        operation_id: Uuid,
        manifest_digest: Digest,
        manifest: &Manifest,
        intent: ResumeIntent,
    ) -> Self {
        Self {
            operation_id,
            manifest_digest,
            files: manifest
                .files
                .iter()
                .map(|member| ResumeMember {
                    path: member.path.clone(),
                    expected_sha256: member.sha256.clone(),
                    expected_size_bytes: member.size_bytes,
                    received_bytes: 0,
                    source_index: 0,
                    etag: None,
                    last_modified: None,
                })
                .collect(),
            intent,
        }
    }

    pub fn member_mut(&mut self, path: &str) -> Option<&mut ResumeMember> {
        self.files.iter_mut().find(|member| member.path == path)
    }

    pub fn member(&self, path: &str) -> Option<&ResumeMember> {
        self.files.iter().find(|member| member.path == path)
    }

    pub fn received_total(&self) -> u64 {
        self.files.iter().map(|member| member.received_bytes).sum()
    }
}

/// `receipt.json` v1 (design §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub asset_id: Uuid,
    pub manifest_digest: Digest,
    pub aggregate_sha256: Digest,
    pub file_hashes: Vec<FileHash>,
    pub provenance: Provenance,
    pub verified_at: DateTime<Utc>,
    pub license_acceptance: Option<LicenseAcceptanceRecord>,
    pub installed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileHash {
    pub path: String,
    pub sha256: Digest,
    pub size_bytes: u64,
}

/// A stored acceptance bound to the exact license text and the declaration the
/// user made. The runtime does not collect location data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicenseAcceptanceRecord {
    pub catalog_id: String,
    pub license_text_sha256: Digest,
    pub accepted_at: DateTime<Utc>,
    pub declaration: LicenseDeclaration,
}

/// The staging handoff from the import module. `StagedInstall` is already under
/// `staging/<operation_id>` with fsynced files; the manager still re-verifies
/// every digest because the copy is a boundary.
#[derive(Debug, Clone)]
pub struct StagedInstall {
    pub operation_id: Uuid,
    pub catalog_id: String,
    pub manifest: Manifest,
    pub manifest_json: String,
    pub staging_dir: PathBuf,
    pub files: Vec<StagedFile>,
    pub aggregate_sha256: Digest,
    pub provenance: Provenance,
    pub license_acceptance: Option<LicenseAcceptanceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub path: String,
    pub sha256: Digest,
    pub size_bytes: u64,
}

/// An installed file as the app records it on the `Asset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledFile {
    pub path: String,
    pub sha256: Digest,
    pub size_bytes: u64,
    pub kind: FileKind,
}

/// The install-completed event. The app is the only consumer: it turns this
/// into an `Asset(kind=model)` transaction. Runtime itself never writes SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompletedInstall {
    pub operation_id: Uuid,
    pub asset_id: Uuid,
    pub catalog_id: String,
    pub manifest_id: String,
    /// Relative to the models root, e.g. `installed/<asset_id>`.
    pub relative_path: String,
    pub aggregate_sha256: Digest,
    pub size_bytes: u64,
    pub provenance: Provenance,
    pub role: Role,
    pub files: Vec<InstalledFile>,
    pub license_acceptance: Option<LicenseAcceptanceRecord>,
    pub receipt: Receipt,
}

impl CompletedInstall {
    pub fn from_receipt(
        operation_id: Uuid,
        manifest: &Manifest,
        receipt: Receipt,
    ) -> Self {
        let files = manifest
            .files
            .iter()
            .map(|member| InstalledFile {
                path: member.path.clone(),
                sha256: member.sha256.clone(),
                size_bytes: member.size_bytes,
                kind: member.kind,
            })
            .collect();
        Self {
            operation_id,
            asset_id: receipt.asset_id,
            catalog_id: manifest.id.clone(),
            manifest_id: manifest.id.clone(),
            relative_path: format!("installed/{}", receipt.asset_id),
            aggregate_sha256: receipt.aggregate_sha256.clone(),
            size_bytes: manifest.size_bytes,
            provenance: receipt.provenance,
            role: manifest.role,
            files,
            license_acceptance: receipt.license_acceptance.clone(),
            receipt,
        }
    }
}

/// A complete installation found by scanning receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledModel {
    pub asset_id: Uuid,
    pub catalog_id: String,
    pub manifest_id: String,
    pub relative_path: String,
    pub aggregate_sha256: Digest,
    pub size_bytes: u64,
    pub provenance: Provenance,
    pub complete: bool,
    pub receipt: Receipt,
}

/// Result of an interruptible member verification.
pub enum MemberVerification {
    Complete(Vec<FileHash>),
    Stopped,
}

/// The format-structure check (`GGUF` split/tensor/template, or the equivalent
/// minimal check for a non-GGUF bundle). Implemented by the parser module so
/// the installer never grows a second manifest interpretation.
pub trait StructureVerifier: Send + Sync {
    fn verify(&self, manifest: &Manifest, files_root: &Path) -> Result<(), ModelError>;
}

/// A verifier that performs no format check. Only legal for tests and for
/// formats whose structure is validated by a separate caller; production
/// wiring passes the real parser.
#[derive(Debug, Default)]
pub struct NoStructureCheck;

impl StructureVerifier for NoStructureCheck {
    fn verify(&self, _manifest: &Manifest, _files_root: &Path) -> Result<(), ModelError> {
        Ok(())
    }
}

/// One operation's staging area. Directory creation is idempotent; a resumed
/// operation reopens the same `operation_id`; the asset id is minted at finish.
pub struct InstallWorkspace {
    models_root: PathBuf,
    operation_id: Uuid,
    manifest: Manifest,
    manifest_json: String,
    staging: PathBuf,
    files_dir: PathBuf,
}

impl InstallWorkspace {
    /// Creates `staging/<operation_id>` and writes the canonical manifest. The
    /// caller has already checked admission and disk reservation.
    pub fn create(
        models_root: &Path,
        operation_id: Uuid,
        manifest: Manifest,
    ) -> Result<Self, ModelError> {
        manifest.validate()?;
        let manifest_json = serde_json::to_string(&manifest)
            .map_err(|error| ModelError::Worker(error.to_string()))?;
        let staging = staging_dir(models_root, operation_id);
        let files_dir = staging.join("files");
        fs::create_dir_all(&files_dir).map_err(|source| ModelError::io(&files_dir, source))?;
        let workspace = Self {
            models_root: models_root.to_path_buf(),
            operation_id,
            manifest,
            manifest_json,
            staging,
            files_dir,
        };
        write_atomic(&workspace.staging.join("manifest.json"), workspace.manifest_json.as_bytes())?;
        let resume = ResumeFile::new(
            operation_id,
            workspace.manifest_digest(),
            &workspace.manifest,
            ResumeIntent::Active,
        );
        workspace.write_resume(&resume)?;
        Ok(workspace)
    }

    /// Reopens an existing staging operation.
    pub fn open(models_root: &Path, operation_id: Uuid) -> Result<Self, ModelError> {
        let staging = staging_dir(models_root, operation_id);
        let manifest_path = staging.join("manifest.json");
        let manifest_json = fs::read_to_string(&manifest_path)
            .map_err(|source| ModelError::io(&manifest_path, source))?;
        let manifest: Manifest = serde_json::from_str(&manifest_json)?;
        manifest.validate()?;
        let files_dir = staging.join("files");
        if !files_dir.is_dir() {
            fs::create_dir_all(&files_dir).map_err(|source| ModelError::io(&files_dir, source))?;
        }
        Ok(Self {
            models_root: models_root.to_path_buf(),
            operation_id,
            manifest,
            manifest_json,
            staging,
            files_dir,
        })
    }

    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn manifest_json(&self) -> &str {
        &self.manifest_json
    }

    pub fn manifest_digest(&self) -> Digest {
        digest_bytes(self.manifest_json.as_bytes())
    }

    pub fn staging_dir(&self) -> &Path {
        &self.staging
    }

    pub fn files_dir(&self) -> &Path {
        &self.files_dir
    }

    pub fn member_path(&self, member: &FileMember) -> Result<PathBuf, ModelError> {
        safe_join(&self.files_dir, &member.path)
    }

    /// Where a member lands while it is incomplete.
    pub fn part_path(&self, member: &FileMember) -> PathBuf {
        self.files_dir.join(format!("{}.part", file_key(&member.path)))
    }

    pub fn read_resume(&self) -> Result<Option<ResumeFile>, ModelError> {
        let path = self.staging.join("resume.json");
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(ModelError::io(&path, source)),
        }
    }

    /// Reconciles saved resume state with what is actually on disk. A manifest
    /// change (or a missing/foreign resume) starts a clean file set.
    pub fn reconcile_resume(&self) -> Result<ResumeFile, ModelError> {
        let digest = self.manifest_digest();
        let mut resume = match self.read_resume()? {
            Some(resume) if resume.manifest_digest == digest && resume.operation_id == self.operation_id => {
                resume
            }
            _ => ResumeFile::new(
                self.operation_id,
                digest,
                &self.manifest,
                ResumeIntent::Active,
            ),
        };
        resume.intent = ResumeIntent::Active;
        let mut seen = BTreeMap::new();
        for member in &self.manifest.files {
            let final_path = self.member_path(member)?;
            let part_path = self.part_path(member);
            let final_len = fs::metadata(&final_path).map(|meta| meta.len()).unwrap_or(0);
            let part_len = fs::metadata(&part_path).map(|meta| meta.len()).unwrap_or(0);
            let mut received = if final_len == member.size_bytes {
                member.size_bytes
            } else if part_len > 0 && part_len <= member.size_bytes {
                part_len
            } else {
                0
            };
            if final_len != 0 && final_len != member.size_bytes {
                let _ = fs::remove_file(&final_path);
            }
            if part_len > member.size_bytes {
                truncate(&part_path, 0)?;
                received = 0;
            }
            seen.insert(member.path.clone(), received);
        }
        let mut files = Vec::with_capacity(self.manifest.files.len());
        for member in &self.manifest.files {
            let received = seen.get(&member.path).copied().unwrap_or(0);
            let mut entry = resume
                .member(&member.path)
                .cloned()
                .unwrap_or(ResumeMember {
                    path: member.path.clone(),
                    expected_sha256: member.sha256.clone(),
                    expected_size_bytes: member.size_bytes,
                    received_bytes: 0,
                    source_index: 0,
                    etag: None,
                    last_modified: None,
                });
            entry.expected_sha256 = member.sha256.clone();
            entry.expected_size_bytes = member.size_bytes;
            entry.received_bytes = received;
            if received == 0 {
                entry.etag = None;
                entry.last_modified = None;
            }
            files.push(entry);
        }
        resume.files = files;
        self.write_resume(&resume)?;
        Ok(resume)
    }

    pub fn write_resume(&self, resume: &ResumeFile) -> Result<(), ModelError> {
        write_resume_at(&self.staging, resume)
    }

    /// Deletes every staged member and starts over (manifest change or an
    /// explicit reset). Resume state is rewritten empty.
    pub fn reset_files(&self) -> Result<ResumeFile, ModelError> {
        for member in &self.manifest.files {
            let final_path = self.member_path(member)?;
            let part_path = self.part_path(member);
            let _ = fs::remove_file(final_path);
            let _ = fs::remove_file(part_path);
        }
        let resume = ResumeFile::new(
            self.operation_id,
            self.manifest_digest(),
            &self.manifest,
            ResumeIntent::Active,
        );
        self.write_resume(&resume)?;
        Ok(resume)
    }

    /// Verifies every member's size and SHA-256 against the manifest. Files are
    /// streamed; nothing is trusted from resume state.
    pub fn verify_members(&self) -> Result<Vec<FileHash>, ModelError> {
        match self.verify_members_interruptible(|| false)? {
            MemberVerification::Complete(hashes) => Ok(hashes),
            MemberVerification::Stopped => unreachable!("a false stop predicate never stops"),
        }
    }

    /// The same check, stopping between members when the caller asks. A paused
    /// or cancelled verification keeps the staging tree and its resume file.
    pub fn verify_members_interruptible<F>(&self, should_stop: F) -> Result<MemberVerification, ModelError>
    where
        F: Fn() -> bool,
    {
        let mut hashes = Vec::with_capacity(self.manifest.files.len());
        for member in &self.manifest.files {
            if should_stop() {
                return Ok(MemberVerification::Stopped);
            }
            let path = self.member_path(member)?;
            let metadata = fs::metadata(&path).map_err(|source| {
                if source.kind() == io::ErrorKind::NotFound {
                    ModelError::ChecksumMismatch {
                        member: member.path.clone(),
                    }
                } else {
                    ModelError::io(&path, source)
                }
            })?;
            if metadata.len() != member.size_bytes {
                return Err(ModelError::ChecksumMismatch {
                    member: member.path.clone(),
                });
            }
            let digest = sha256_file(&path)?;
            if digest != member.sha256 {
                return Err(ModelError::ChecksumMismatch {
                    member: member.path.clone(),
                });
            }
            hashes.push(FileHash {
                path: member.path.clone(),
                sha256: digest,
                size_bytes: member.size_bytes,
            });
        }
        hashes.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
        Ok(MemberVerification::Complete(hashes))
    }

    /// Final verification, receipt write, fsync and the atomic rename.
    pub fn finish(
        self,
        asset_id: Uuid,
        hashes: Vec<FileHash>,
        verifier: &dyn StructureVerifier,
        acceptance: Option<&LicenseAcceptanceRecord>,
        now: DateTime<Utc>,
    ) -> Result<Receipt, ModelError> {
        let manifest = &self.manifest;
        let computed = aggregate_hex(&manifest.files);
        if manifest.aggregate_sha256.as_str() != format!("sha256:{computed}") {
            return Err(ModelError::Manifest(
                crate::catalog::ManifestError::AggregateMismatch {
                    declared: manifest.aggregate_sha256.to_string(),
                    computed,
                },
            ));
        }
        let acceptance = check_license(manifest, acceptance)?;
        verifier.verify(manifest, &self.files_dir)?;

        let receipt = Receipt {
            asset_id,
            manifest_digest: self.manifest_digest(),
            aggregate_sha256: manifest.aggregate_sha256.clone(),
            file_hashes: hashes,
            provenance: manifest.origin.provenance,
            verified_at: now,
            license_acceptance: acceptance,
            installed_at: now,
        };

        // receipt.json is written and fsynced before the rename so a crash
        // between rename and DB registration leaves a usable receipt.
        let receipt_bytes = serde_json::to_vec(&receipt)
            .map_err(|error| ModelError::Worker(error.to_string()))?;
        write_atomic(&self.staging.join("receipt.json"), &receipt_bytes)?;
        let _ = fs::remove_file(self.staging.join("resume.json"));
        sync_file(self.staging.join("manifest.json"))?;
        sync_dir(&self.files_dir)?;
        sync_dir(&self.staging)?;

        let installed = installed_dir(&self.models_root, asset_id);
        if installed.exists() {
            return Err(ModelError::UnsafePath(format!(
                "installed directory already exists: {}",
                installed.display()
            )));
        }
        fs::create_dir_all(installed.parent().unwrap_or(&self.models_root))
            .map_err(|source| ModelError::io(&self.models_root, source))?;
        fs::rename(&self.staging, &installed)
            .map_err(|source| ModelError::io(&installed, source))?;
        sync_dir(&self.models_root)?;
        Ok(receipt)
    }

    /// True when the member file is already complete and hashed correctly.
    pub fn member_is_verified(&self, member: &FileMember) -> Result<bool, ModelError> {
        let path = self.member_path(member)?;
        match fs::metadata(&path) {
            Ok(metadata) if metadata.len() == member.size_bytes => {
                Ok(sha256_file(&path)? == member.sha256)
            }
            _ => Ok(false),
        }
    }
}

/// Re-checks the license and returns the receipt acceptance. A changed license
/// text invalidates the stored acceptance; a restricted-territory declaration
/// keeps the entry closed.
pub fn check_license(
    manifest: &Manifest,
    acceptance: Option<&LicenseAcceptanceRecord>,
) -> Result<Option<LicenseAcceptanceRecord>, ModelError> {
    let license = &manifest.license;
    if !license.requires_acceptance {
        return Ok(None);
    }
    let acceptance = acceptance.ok_or_else(|| ModelError::LicenseRequired(manifest.id.clone()))?;
    if acceptance.catalog_id != manifest.id {
        return Err(ModelError::LicenseRequired(manifest.id.clone()));
    }
    if acceptance.license_text_sha256 != license.text_sha256 {
        return Err(ModelError::LicenseTextChanged(manifest.id.clone()));
    }
    if acceptance.declaration == LicenseDeclaration::RegionRestricted {
        return Err(ModelError::LicenseRestricted);
    }
    if requires_applicable_territory(license)
        && acceptance.declaration != LicenseDeclaration::RegionApplicable
    {
        return Err(ModelError::LicenseRestricted);
    }
    if license.weights_id.starts_with("LicenseRef-")
        && license.weights_id.ends_with("PrivateUse")
        && acceptance.declaration != LicenseDeclaration::PrivateUse
    {
        return Err(ModelError::LicenseRestricted);
    }
    Ok(Some(acceptance.clone()))
}

/// Writes `resume.json` for an operation whose workspace is not held open.
pub fn write_resume_at(staging: &Path, resume: &ResumeFile) -> Result<(), ModelError> {
    let bytes =
        serde_json::to_vec(resume).map_err(|error| ModelError::Worker(error.to_string()))?;
    write_atomic(&staging.join("resume.json"), &bytes)
}

/// `models/staging/<operation_id>`; the caller supplies the models root.
pub fn staging_dir(models_root: &Path, operation_id: Uuid) -> PathBuf {
    models_root.join("staging").join(operation_id.to_string())
}

pub fn installed_dir(models_root: &Path, asset_id: Uuid) -> PathBuf {
    models_root.join("installed").join(asset_id.to_string())
}

/// Stable per-member part file name. The member path itself is used for the
/// installed file; parts are keyed by digest so two members cannot collide.
pub fn file_key(path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in digest.iter().take(16) {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Joins a manifest-relative path under `root`, rejecting traversal even though
/// the manifest validator already rejects it.
pub fn safe_join(root: &Path, relative: &str) -> Result<PathBuf, ModelError> {
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\\') {
        return Err(ModelError::UnsafePath(relative.to_string()));
    }
    let mut path = root.to_path_buf();
    for component in relative.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(ModelError::UnsafePath(relative.to_string()));
        }
        path.push(component);
    }
    Ok(path)
}

pub fn sha256_file(path: &Path) -> Result<Digest, ModelError> {
    let mut file = File::open(path).map_err(|source| ModelError::io(path, source))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| ModelError::io(path, source))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(digest_hasher(hasher))
}

pub fn digest_bytes(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    digest_hasher(hasher)
}

fn digest_hasher(hasher: Sha256) -> Digest {
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Digest::of_hex(&hex).expect("sha256 output is a valid digest")
}

pub fn truncate(path: &Path, len: u64) -> Result<(), ModelError> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(path)
        .map_err(|source| ModelError::io(path, source))?;
    file.set_len(len).map_err(|source| ModelError::io(path, source))
}

/// Write, fsync, rename, fsync the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), ModelError> {
    let parent = path
        .parent()
        .ok_or_else(|| ModelError::UnsafePath(path.display().to_string()))?;
    fs::create_dir_all(parent).map_err(|source| ModelError::io(parent, source))?;
    let temporary = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("state"),
        Uuid::now_v7()
    ));
    {
        let mut file =
            File::create(&temporary).map_err(|source| ModelError::io(&temporary, source))?;
        file.write_all(bytes)
            .map_err(|source| ModelError::io(&temporary, source))?;
        file.sync_all()
            .map_err(|source| ModelError::io(&temporary, source))?;
    }
    #[cfg(windows)]
    if path.exists() {
        // Windows refuses to rename over an existing file; the resume file is
        // recoverable state, so replace it non-atomically there.
        fs::remove_file(path).map_err(|source| ModelError::io(path, source))?;
    }
    fs::rename(&temporary, path).map_err(|source| ModelError::io(path, source))?;
    sync_dir(parent)
}

pub fn sync_file(path: impl AsRef<Path>) -> Result<(), ModelError> {
    let path = path.as_ref();
    // `File::open` asks for read access only, and Windows `FlushFileBuffers`
    // requires `GENERIC_WRITE` on the handle, so `sync_all` on a read-only
    // handle fails with access denied there. The caller owns every file this
    // flushes, so request the write access as well.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|source| ModelError::io(path, source))?;
    file.sync_all().map_err(|source| ModelError::io(path, source))
}

#[cfg(unix)]
pub fn sync_dir(path: &Path) -> Result<(), ModelError> {
    let directory = File::open(path).map_err(|source| ModelError::io(path, source))?;
    directory
        .sync_all()
        .map_err(|source| ModelError::io(path, source))
}

#[cfg(not(unix))]
pub fn sync_dir(_path: &Path) -> Result<(), ModelError> {
    // Windows cannot open a directory as a `File`; file data is synced
    // individually and the rename is atomic on the same volume.
    Ok(())
}
