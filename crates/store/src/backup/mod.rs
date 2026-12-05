//! Consistent full backup and stop-write restore from
//! `docs/design/20-desktop-integration.md` §6 and
//! `docs/design/15-data-model.md` §2.11.
//!
//! A backup is a directory under `<data_root>/backups/` holding a SQLite
//! snapshot produced by the online backup API, a copy of every persistent,
//! non-model Asset that snapshot references, and a `manifest.json` that records
//! the database schema version and a SHA-256 of every file.
//!
//! Creation is crash-safe and space-safe:
//!
//! - The whole copy runs under the exclusive publish gate, so orphan cleanup
//!   (GC) cannot delete an Asset between the database snapshot and the file
//!   copy, and no new Asset publication can slip between the two.
//! - Everything is written into a `<name>.partial` directory. The manifest is
//!   written last and the directory is renamed into place only after every file
//!   is copied and hashed, so an interrupted or ENOSPC-shortened backup can
//!   never be mistaken for a complete one.
//! - The live database and Assets are only ever read, so a failure leaves them
//!   intact.
//!
//! Restore is a stop-write operation: the caller must have closed the writer
//! (no live [`Database`] on the target root) and stopped the engine first.
//! It verifies the schema version and every hash before it touches the target,
//! then replaces the database and referenced Assets.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::backup::Backup;
use rusqlite::Connection;
use sha2::{Digest as _, Sha256};
use transly_core::Digest;
use uuid::Uuid;

use crate::assets::stage::PublishGate;
use crate::assets::Assets;
use crate::database::{CURRENT_SCHEMA_VERSION, Database};
use crate::StoreError;

const MANIFEST_FILE: &str = "manifest.json";
const DATABASE_FILE: &str = "transly.sqlite3";
const FORMAT_VERSION: u32 = 1;
/// The backup of a database is one copy; SQLite's online backup API pages in
/// this many frames per step so a large database yields the writer between
/// batches.
const BACKUP_PAGES_PER_STEP: i32 = 64;

/// The data-schema version recorded in a manifest. `PRAGMA user_version` is a
/// signed 64-bit integer; the packager writes a small non-negative value.
type SchemaVersion = u32;

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

/// One referenced persistent Asset in the manifest.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BackupAsset {
    pub relative_path: String,
    pub sha256: String,
    pub byte_size: u64,
}

/// The file `manifest.json` written as the final step of a backup. Its presence
/// and `database`/`assets` hashes are what make a directory a complete backup.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    pub created_at: String,
    pub data_schema_version: SchemaVersion,
    pub database_file: String,
    pub database_sha256: String,
    pub database_byte_size: u64,
    pub assets: Vec<BackupAsset>,
}

// ---------------------------------------------------------------------------
// Reports
// ---------------------------------------------------------------------------

/// What one complete backup contains, for the command surface and the driver.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct BackupReport {
    pub name: String,
    pub created_at: String,
    pub data_schema_version: SchemaVersion,
    pub database_byte_size: u64,
    pub asset_count: usize,
    pub total_byte_size: u64,
}

/// A complete backup discovered by [`list_backups`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct BackupSummary {
    pub name: String,
    pub created_at: String,
    pub data_schema_version: SchemaVersion,
    pub asset_count: usize,
    pub total_byte_size: u64,
}

/// Result of [`verify_backup`]: the schema is compatible when the backup's
/// schema version is not newer than the running store, so a restore can never
/// downgrade a future database into an unreadable state.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct VerifyReport {
    pub name: String,
    pub data_schema_version: SchemaVersion,
    pub asset_count: usize,
    pub total_byte_size: u64,
    pub compatible: bool,
}

/// Result of [`restore_backup`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct RestoreReport {
    pub data_schema_version: SchemaVersion,
    pub asset_count: usize,
}

// ---------------------------------------------------------------------------
// Fault injection
// ---------------------------------------------------------------------------

/// Observable seams in [`Database::backup_to`] so tests and the developer driver
/// can abort a backup mid-flight and prove the `.partial` directory is never a
/// restore source and the live data survives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupFaultPoint {
    AfterDatabaseCopy,
    BeforeAssetCopy,
    BeforeManifestWrite,
    BeforeRename,
}

impl BackupFaultPoint {
    pub fn as_str(self) -> &'static str {
        match self {
            BackupFaultPoint::AfterDatabaseCopy => "after_database_copy",
            BackupFaultPoint::BeforeAssetCopy => "before_asset_copy",
            BackupFaultPoint::BeforeManifestWrite => "before_manifest_write",
            BackupFaultPoint::BeforeRename => "before_rename",
        }
    }

    pub const ALL: [BackupFaultPoint; 4] = [
        BackupFaultPoint::AfterDatabaseCopy,
        BackupFaultPoint::BeforeAssetCopy,
        BackupFaultPoint::BeforeManifestWrite,
        BackupFaultPoint::BeforeRename,
    ];
}

pub type BackupFaultHook<'a> = dyn FnMut(BackupFaultPoint) -> Result<(), StoreError> + 'a;

/// A fault is a storage failure the caller cannot retry past, so the seam
/// reports `STORAGE_FULL` (the class ENOSPC maps onto at the SQLite boundary).
pub fn injected_backup_fault(_point: BackupFaultPoint) -> StoreError {
    StoreError::StorageFull
}

fn call_fault(
    fault: &mut Option<&mut BackupFaultHook<'_>>,
    point: BackupFaultPoint,
) -> Result<(), StoreError> {
    match fault.as_deref_mut() {
        Some(hook) => hook(point),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Hashing helpers
// ---------------------------------------------------------------------------

fn hash_file(path: &Path) -> Result<(Digest, u64), StoreError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total += read as u64;
    }
    Ok((Digest::of_hex(&format!("{:x}", hasher.finalize())).expect("sha256 hex"), total))
}

/// Copy `source` to `destination`, hashing as bytes stream, and return the
/// digest and byte size. The destination parent must exist.
fn copy_and_hash(source: &Path, destination: &Path) -> Result<(Digest, u64), StoreError> {
    let mut input = File::open(source)?;
    let mut output = File::create(destination)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
        total += read as u64;
    }
    output.flush()?;
    output.sync_all()?;
    Ok((Digest::of_hex(&format!("{:x}", hasher.finalize())).expect("sha256 hex"), total))
}

/// fsync every directory in `root`'s tree so a later rename of `root` into its
/// final name is durable: each file's bytes are already synced, and the
/// directory entries themselves must be too.
fn sync_tree(root: &Path) -> Result<(), StoreError> {
    let file = File::open(root)?;
    file.sync_all()?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    Ok(())
}

/// fsync every directory from `path`'s parent up to `root`, so a renamed single
/// file (the restored database) is durable.
fn sync_parent_chain(path: &Path, root: &Path) -> Result<(), StoreError> {
    let mut directory = path.parent().map(Path::to_path_buf);
    while let Some(dir) = directory {
        match File::open(&dir) {
            Ok(file) => file.sync_all()?,
            Err(_) => break,
        }
        if dir == root {
            break;
        }
        directory = dir.parent().map(Path::to_path_buf);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Create
// ---------------------------------------------------------------------------

/// A fresh, unique complete backup name. The `.partial` staging directory
/// shares the stem with a suffix, so `name` never collides with an existing
/// backup.
fn backup_name() -> String {
    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
    let nonce = Uuid::now_v7().simple().to_string()[..8].to_owned();
    format!("transly-backup-{timestamp}-{nonce}")
}

impl Database {
    /// Produce a consistent full backup under `backup_root` (normally
    /// `<data_root>/backups/`). See the module docs for the crash and space
    /// guarantees.
    pub fn backup_to(
        &self,
        assets: &Assets,
        backup_root: &Path,
        mut fault: Option<&mut BackupFaultHook<'_>>,
    ) -> Result<BackupReport, StoreError> {
        fs::create_dir_all(backup_root)?;
        // Freeze GC and publication for the whole copy so an Asset referenced
        // by the snapshot cannot disappear before its file is copied.
        let _gate = PublishGate::exclusive(assets)?;

        let name = backup_name();
        let staging = backup_root.join(format!("{name}.partial"));
        fs::create_dir_all(&staging)?;
        let final_dir = backup_root.join(&name);

        let result = (|| -> Result<BackupReport, StoreError> {
            let source = self.open_read_connection()?;
            let database_destination = staging.join(DATABASE_FILE);
            {
                let mut destination = Connection::open(&database_destination)?;
                let backup = Backup::new(&source, &mut destination)?;
                backup.run_to_completion(
                    BACKUP_PAGES_PER_STEP,
                    std::time::Duration::from_millis(1),
                    None,
                )?;
            }
            call_fault(&mut fault, BackupFaultPoint::AfterDatabaseCopy)?;

            let data_schema_version = snapshot_schema_version(&database_destination)?;
            let (database_sha256, database_byte_size) =
                hash_file(&database_destination)?;

            call_fault(&mut fault, BackupFaultPoint::BeforeAssetCopy)?;

            let mut assets_manifest = Vec::new();
            let mut total = database_byte_size;
            for record in snapshot_persistent_assets(&database_destination)? {
                let (relative_path, recorded) = record;
                let source_path = assets.absolute(&relative_path)?;
                let destination_path = staging.join(&relative_path);
                if let Some(parent) = destination_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let (digest, byte_size) = copy_and_hash(&source_path, &destination_path)?;
                if digest.as_str() != recorded {
                    return Err(StoreError::Corrupt(format!(
                        "asset {relative_path} hash mismatch: recorded {recorded}, found {}",
                        digest.as_str()
                    )));
                }
                total += byte_size;
                assets_manifest.push(BackupAsset {
                    relative_path,
                    sha256: recorded,
                    byte_size,
                });
            }

            call_fault(&mut fault, BackupFaultPoint::BeforeManifestWrite)?;

            let manifest = BackupManifest {
                format_version: FORMAT_VERSION,
                created_at: chrono::Utc::now()
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
                data_schema_version,
                database_file: DATABASE_FILE.to_owned(),
                database_sha256: database_sha256.as_str().to_owned(),
                database_byte_size,
                assets: assets_manifest.clone(),
            };
            write_manifest(&staging, &manifest)?;
            sync_tree(&staging)?;

            call_fault(&mut fault, BackupFaultPoint::BeforeRename)?;

            fs::rename(&staging, &final_dir)?;

            Ok(BackupReport {
                name,
                created_at: manifest.created_at,
                data_schema_version,
                database_byte_size,
                asset_count: assets_manifest.len(),
                total_byte_size: total,
            })
        })();

        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        result
    }
}

/// Read the committed schema version straight from the snapshot, so the
/// manifest can never disagree with the copied database.
fn snapshot_schema_version(database_path: &Path) -> Result<SchemaVersion, StoreError> {
    let connection = Connection::open_with_flags(
        database_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    u32::try_from(version).map_err(|_| StoreError::Corrupt("negative schema version".into()))
}

/// The persistent, non-model Assets the snapshot references, in deterministic
/// order. Default models, cookies, keys, cache and logs are never Assets the
/// snapshot references under this filter, so they are excluded by construction.
fn snapshot_persistent_assets(
    database_path: &Path,
) -> Result<Vec<(String, String)>, StoreError> {
    let connection = Connection::open_with_flags(
        database_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut statement = connection.prepare(
        "SELECT relative_path, sha256 FROM asset
         WHERE retention = 'persistent' AND kind <> 'model'
         ORDER BY relative_path",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut assets = Vec::new();
    for row in rows {
        assets.push(row?);
    }
    Ok(assets)
}

// ---------------------------------------------------------------------------
// List and verify
// ---------------------------------------------------------------------------

/// Every complete backup under `backup_root`, newest first by name. A `.partial`
/// directory or one without a valid manifest is skipped, never surfaced.
pub fn list_backups(backup_root: &Path) -> Result<Vec<BackupSummary>, StoreError> {
    let mut summaries = Vec::new();
    for entry in directory_entries(backup_root)? {
        let Some(name) = entry.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.ends_with(".partial") || !entry.is_dir() {
            continue;
        }
        let Ok(manifest) = read_manifest(&entry) else {
            continue;
        };
        summaries.push(BackupSummary {
            name: name.to_owned(),
            created_at: manifest.created_at,
            data_schema_version: manifest.data_schema_version,
            asset_count: manifest.assets.len(),
            total_byte_size: manifest
                .assets
                .iter()
                .map(|asset| asset.byte_size)
                .fold(manifest.database_byte_size, |sum, size| sum + size),
        });
    }
    summaries.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(summaries)
}

/// Verify one backup directory: the manifest parses, every declared file exists
/// with the recorded hash, and the database itself passes `quick_check`.
pub fn verify_backup(backup_dir: &Path) -> Result<VerifyReport, StoreError> {
    let manifest = read_manifest(backup_dir)?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(StoreError::BackupIncomplete);
    }

    let database_path = backup_dir.join(&manifest.database_file);
    let (database_sha256, _) = hash_file(&database_path)?;
    if database_sha256.as_str() != manifest.database_sha256 {
        return Err(StoreError::Corrupt("database hash mismatch".into()));
    }
    quick_check(&database_path)?;

    let mut total = manifest.database_byte_size;
    for asset in &manifest.assets {
        let path = backup_dir.join(&asset.relative_path);
        let (digest, _) = hash_file(&path)?;
        if digest.as_str() != asset.sha256 {
            return Err(StoreError::Corrupt(format!(
                "asset {} hash mismatch",
                asset.relative_path
            )));
        }
        total += asset.byte_size;
    }

    Ok(VerifyReport {
        name: backup_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("backup")
            .to_owned(),
        data_schema_version: manifest.data_schema_version,
        asset_count: manifest.assets.len(),
        total_byte_size: total,
        compatible: manifest.data_schema_version <= CURRENT_SCHEMA_VERSION as SchemaVersion,
    })
}

// ---------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------

/// Replace the data root's database and referenced Assets with a backup. The
/// caller must have stopped every writer: no live [`Database`] may be open on
/// `data_root` and the engine must be stopped.
///
/// The backup is fully verified (schema + every hash) before any target byte is
/// touched. A backup whose schema is newer than this store is rejected, so a
/// future database is never silently downgraded.
pub fn restore_backup(backup_dir: &Path, data_root: &Path) -> Result<RestoreReport, StoreError> {
    let manifest = read_manifest(backup_dir)?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(StoreError::BackupIncomplete);
    }
    if manifest.data_schema_version > CURRENT_SCHEMA_VERSION as SchemaVersion {
        return Err(StoreError::DatabaseTooNew {
            found: manifest.data_schema_version as i64,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }
    // Verify every hash before touching the target.
    let verify = verify_backup(backup_dir)?;
    let assets = Assets::new(data_root)?;
    let _gate = PublishGate::exclusive(&assets)?;
    fs::create_dir_all(data_root)?;

    // Swap the database atomically: copy to a sibling, fsync, then rename over
    // the canonical name. Stale WAL/SHM belong to the previous writer and must
    // not be replayed onto the restored image.
    let database_source = backup_dir.join(&manifest.database_file);
    let database_target = data_root.join(DATABASE_FILE);
    let database_staging = data_root.join(format!("{DATABASE_FILE}.restore-partial"));
    let (_, _) = copy_and_hash(&database_source, &database_staging)?;
    let _ = fs::remove_file(data_root.join(format!("{DATABASE_FILE}-wal")));
    let _ = fs::remove_file(data_root.join(format!("{DATABASE_FILE}-shm")));
    fs::rename(&database_staging, &database_target)?;
    sync_parent_chain(&database_target, data_root)?;

    // Copy each referenced Asset into place. Every file is written and hashed
    // through a sibling and renamed, so a partial restore never leaves a
    // half-written Asset at its canonical path.
    for asset in &manifest.assets {
        let source = backup_dir.join(&asset.relative_path);
        let target = data_root.join(&asset.relative_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let staging = target.with_extension("restore-partial");
        let (digest, _) = copy_and_hash(&source, &staging)?;
        if digest.as_str() != asset.sha256 {
            return Err(StoreError::Corrupt(format!(
                "asset {} hash mismatch during restore",
                asset.relative_path
            )));
        }
        fs::rename(&staging, &target)?;
    }

    Ok(RestoreReport {
        data_schema_version: verify.data_schema_version,
        asset_count: verify.asset_count,
    })
}

// ---------------------------------------------------------------------------
// Manifest IO
// ---------------------------------------------------------------------------

fn write_manifest(directory: &Path, manifest: &BackupManifest) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec_pretty(manifest)?;
    let path = directory.join(MANIFEST_FILE);
    let mut file = File::create(&path)?;
    file.write_all(&bytes)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

fn read_manifest(directory: &Path) -> Result<BackupManifest, StoreError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(StoreError::BackupIncomplete);
    }
    let bytes = fs::read(&path)?;
    // Accept a UTF-8 BOM, mirroring the packager's manifest reader.
    let bytes = if bytes.starts_with(b"\xEF\xBB\xBF") {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    let manifest: BackupManifest = serde_json::from_slice(bytes)?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(StoreError::BackupIncomplete);
    }
    if manifest.database_sha256.is_empty()
        || manifest.assets.iter().any(|asset| asset.sha256.is_empty())
    {
        return Err(StoreError::BackupIncomplete);
    }
    Ok(manifest)
}

fn quick_check(database_path: &Path) -> Result<(), StoreError> {
    let connection = Connection::open_with_flags(
        database_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let check: String = connection.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(StoreError::Corrupt(format!(
            "backup quick_check failed: {check}"
        )));
    }
    Ok(())
}

fn directory_entries(directory: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(StoreError::Io(error)),
    };
    let mut paths = Vec::new();
    for entry in entries {
        paths.push(entry?.path());
    }
    Ok(paths)
}
