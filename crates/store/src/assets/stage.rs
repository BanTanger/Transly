//! Same-directory `.part` staging with flush, fsync and rename.
//!
//! `docs/design/15-data-model.md` §2.7 point 6 requires the crash seam to sit
//! between these steps. `FaultPoint` names the three observable points so tests
//! and the developer driver can abort at each one against real files and a real
//! database.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use sha2::{Digest as _, Sha256};
use transly_core::Digest;
use fs2::FileExt;

use crate::StoreError;

use super::layout::Assets;

const COPY_BUFFER: usize = 64 * 1024;
const GATE_DIRECTORY: &str = ".locks";
const GATE_FILE: &str = "publish.lock";

/// Data-root wide publish gate. Every publication (input copy, unit asset) holds
/// it shared from before its `.part` exists until its row is committed. Orphan
/// cleanup holds it exclusive for the whole sweep, so cleanup can never observe a
/// directory between `rename` and the commit transaction, and never removes a
/// live `.part`.
#[derive(Debug)]
pub(crate) struct PublishGate {
    _file: File,
}

impl PublishGate {
    pub(crate) fn shared(assets: &Assets) -> Result<Self, StoreError> {
        let directory = assets.root().join(GATE_DIRECTORY);
        fs::create_dir_all(&directory)?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(GATE_FILE))?;
        file.lock_shared()?;
        Ok(Self { _file: file })
    }

    pub(crate) fn exclusive(assets: &Assets) -> Result<Self, StoreError> {
        let directory = assets.root().join(GATE_DIRECTORY);
        fs::create_dir_all(&directory)?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(GATE_FILE))?;
        file.lock_exclusive()?;
        Ok(Self { _file: file })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    BeforeRename,
    AfterRenameBeforeTxn,
    AfterTxn,
}

impl FaultPoint {
    pub const ALL: [FaultPoint; 3] = [
        FaultPoint::BeforeRename,
        FaultPoint::AfterRenameBeforeTxn,
        FaultPoint::AfterTxn,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FaultPoint::BeforeRename => "beforeRename",
            FaultPoint::AfterRenameBeforeTxn => "afterRenameBeforeTxn",
            FaultPoint::AfterTxn => "afterTxn",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|point| point.as_str() == value)
    }
}

pub type FaultHook<'a> = dyn FnMut(FaultPoint) -> Result<(), StoreError> + 'a;

/// A crash is an error the caller cannot retry past; the seam reports it as a
/// storage error so no test-only code path reaches the boundary contract.
pub fn injected_fault(point: FaultPoint) -> StoreError {
    StoreError::Io(io::Error::other(format!(
        "injected fault at {}",
        point.as_str()
    )))
}

pub(crate) fn call_fault(
    fault: &mut Option<&mut FaultHook<'_>>,
    point: FaultPoint,
) -> Result<(), StoreError> {
    match fault.as_deref_mut() {
        Some(hook) => hook(point),
        None => Ok(()),
    }
}

/// A complete file still named `.part`. It is never referenced by a row.
#[derive(Debug)]
pub struct PreparedFile {
    part: PathBuf,
    final_path: PathBuf,
    lock: File,
    gate: PublishGate,
    root: PathBuf,
    sha256: Digest,
    byte_size: u64,
    relative_path: String,
}

impl PreparedFile {
    pub fn sha256(&self) -> &Digest {
        &self.sha256
    }

    pub fn byte_size(&self) -> u64 {
        self.byte_size
    }

    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }

    pub fn rename(self) -> Result<StagedFile, StoreError> {
        publish_part(
            &self.part,
            &self.final_path,
            &self.sha256,
            self.byte_size,
            &self.root,
        )?;
        Ok(StagedFile {
            relative_path: self.relative_path,
            sha256: self.sha256,
            byte_size: self.byte_size,
            absolute: self.final_path,
            _lock: self.lock,
            _gate: self.gate,
        })
    }
}

/// A file at its canonical path whose bytes were fully written and flushed.
#[derive(Debug)]
pub struct StagedFile {
    relative_path: String,
    sha256: Digest,
    byte_size: u64,
    absolute: PathBuf,
    _lock: File,
    _gate: PublishGate,
}

impl StagedFile {
    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }

    pub fn sha256(&self) -> &Digest {
        &self.sha256
    }

    pub fn byte_size(&self) -> u64 {
        self.byte_size
    }

    pub fn absolute(&self) -> &Path {
        &self.absolute
    }
}

pub(crate) fn prepare_bytes(
    assets: &Assets,
    relative_path: &str,
    bytes: &[u8],
) -> Result<PreparedFile, StoreError> {
    let gate = PublishGate::shared(assets)?;
    let final_path = assets.absolute(relative_path)?;
    let part = part_path(&final_path)?;
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock_path = lock_path(&final_path)?;
    let lock = OpenOptions::new().write(true).create(true).open(lock_path)?;
    lock.lock_exclusive()?;
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    let byte_size = u64::try_from(bytes.len())
        .map_err(|_| StoreError::InvalidArgument("bytes"))?;
    Ok(PreparedFile {
        part,
        final_path,
        lock,
        gate,
        root: assets.root().to_path_buf(),
        sha256: sha256_bytes(bytes)?,
        byte_size,
        relative_path: relative_path.to_owned(),
    })
}

pub(crate) fn prepare_adopt(
    assets: &Assets,
    job_id: &transly_core::Id,
    generation: u32,
    scratch_name: &str,
    relative_path: &str,
) -> Result<PreparedFile, StoreError> {
    // Hold the gate before touching the scratch file: cleanup holds it exclusive
    // while it sweeps stale generation directories.
    let gate = PublishGate::shared(assets)?;
    let source_relative = Assets::job_relative_path(job_id, generation, scratch_name)?;
    let source = assets.absolute(&source_relative)?;
    let metadata = fs::symlink_metadata(&source)?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(StoreError::InvalidArgument("scratch file"));
    }
    reject_reparse(&metadata)?;
    // Hash and flush through one write-capable handle, then rename it into the
    // asset directory. The bytes the row records are durable before the row.
    let mut scratch = OpenOptions::new().read(true).write(true).open(&source)?;
    let (sha256, byte_size) = hash_reader(&mut scratch)?;
    scratch.sync_all()?;
    drop(scratch);

    let final_path = assets.absolute(relative_path)?;
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(&final_path)?;
    let lock_path = lock_path(&final_path)?;
    let lock = OpenOptions::new().write(true).create(true).open(lock_path)?;
    lock.lock_exclusive()?;
    if let Ok(existing) = fs::symlink_metadata(&part) {
        if existing.file_type().is_dir() {
            return Err(StoreError::InvalidArgument("part path"));
        }
        fs::remove_file(&part)?;
    }
    fs::rename(&source, &part)?;
    Ok(PreparedFile {
        part,
        final_path,
        lock,
        gate,
        root: assets.root().to_path_buf(),
        sha256,
        byte_size,
        relative_path: relative_path.to_owned(),
    })
}

/// Verify a file that is already published at its final path, then return the
/// digest and size its row must carry. Used by `AssetContent::None`, which never
/// stages bytes of its own.
pub(crate) fn verify_existing(
    assets: &Assets,
    relative_path: &str,
) -> Result<(Digest, u64), StoreError> {
    let path = assets.absolute(relative_path)?;
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(StoreError::InvalidArgument("asset file"));
        }
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(StoreError::InvalidArgument("asset file"));
    }
    reject_reparse(&metadata)?;
    hash_file(&path)
}

/// Move a fully written `.part` onto its final name. A committed file is
/// immutable: different bytes are a revision conflict and never overwrite it,
/// and a symbolic link at the final path is rejected instead of followed.
pub(crate) fn publish_part(
    part: &Path,
    final_path: &Path,
    sha256: &Digest,
    byte_size: u64,
    root: &Path,
) -> Result<(), StoreError> {
    match fs::symlink_metadata(final_path) {
        Ok(metadata) => {
            reject_reparse(&metadata)?;
            if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
                let _ = fs::remove_file(part);
                return Err(StoreError::InvalidArgument("asset target"));
            }
            let (digest, size) = hash_file(final_path)?;
            if &digest != sha256 || size != byte_size {
                let _ = fs::remove_file(part);
                return Err(StoreError::RevisionConflict);
            }
            fs::remove_file(part)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::rename(part, final_path)?;
        }
        Err(error) => return Err(error.into()),
    }
    sync_path_chain(final_path, root)
}

fn lock_path(final_path: &Path) -> Result<PathBuf, StoreError> {
    let name = final_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(StoreError::InvalidArgument("file_name"))?;
    Ok(final_path.with_file_name(format!(".{name}.asset-lock")))
}


pub(crate) fn part_path(final_path: &Path) -> Result<PathBuf, StoreError> {
    let name = final_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(StoreError::InvalidArgument("file_name"))?;
    Ok(final_path.with_file_name(format!("{name}.part")))
}

pub(crate) fn sha256_bytes(bytes: &[u8]) -> Result<Digest, StoreError> {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    finish_digest(hasher)
}

pub(crate) fn finish_digest(hasher: Sha256) -> Result<Digest, StoreError> {
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).map_err(|_| StoreError::Corrupt("sha256 digest".to_owned()))
}

fn hash_file(path: &Path) -> Result<(Digest, u64), StoreError> {
    let mut file = File::open(path)?;
    hash_reader(&mut file)
}

pub(crate) fn hash_reader(reader: &mut impl Read) -> Result<(Digest, u64), StoreError> {
    let mut buffer = [0u8; COPY_BUFFER];
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(u64::try_from(read).map_err(|_| StoreError::Corrupt("read size".to_owned()))?)
            .ok_or(StoreError::Corrupt("byte count".to_owned()))?;
        hasher.update(&buffer[..read]);
    }
    Ok((finish_digest(hasher)?, total))
}

/// fsync every directory from the file's parent up to the data root. A newly
/// created `assets/<asset_id>` is only durable once its parent entry is synced.
#[cfg(unix)]
pub(crate) fn sync_path_chain(path: &Path, root: &Path) -> Result<(), StoreError> {
    if !path.starts_with(root) {
        return Ok(());
    }
    let mut current = path.parent();
    while let Some(directory) = current {
        File::open(directory)?.sync_all()?;
        if directory == root {
            break;
        }
        current = directory.parent();
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn sync_path_chain(_: &Path, _: &Path) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(windows)]
pub(crate) fn reject_reparse(metadata: &std::fs::Metadata) -> Result<(), StoreError> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(StoreError::InvalidArgument("reparse point"));
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn reject_reparse(_: &std::fs::Metadata) -> Result<(), StoreError> {
    Ok(())
}
