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
        if self.final_path.exists() {
            let (digest, size) = hash_file(&self.final_path)?;
            if digest != self.sha256 || size != self.byte_size { return Err(StoreError::RevisionConflict); }
            fs::remove_file(&self.part)?;
        } else {
            fs::rename(&self.part, &self.final_path)?;
        }
        sync_parent(&self.final_path)?;
        Ok(StagedFile {
            relative_path: self.relative_path,
            sha256: self.sha256,
            byte_size: self.byte_size,
            absolute: self.final_path,
            _lock: self.lock,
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
    let final_path = assets.absolute(relative_path)?;
    let part = part_path(&final_path)?;
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock_path = final_path.with_file_name(format!(".{}.asset-lock", final_path.file_name().and_then(|n| n.to_str()).ok_or(StoreError::InvalidArgument("file_name"))?));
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
    let source_relative = Assets::job_relative_path(job_id, generation, scratch_name)?;
    let source = assets.absolute(&source_relative)?;
    let metadata = fs::symlink_metadata(&source)?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(StoreError::InvalidArgument("scratch file"));
    }
    reject_reparse(&metadata)?;
    let (sha256, byte_size) = hash_file(&source)?;
    OpenOptions::new().write(true).open(&source)?.sync_all()?;
    let final_path = assets.absolute(relative_path)?;
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(&final_path)?;
    let lock_path = final_path.with_file_name(format!(".{}.asset-lock", final_path.file_name().and_then(|n| n.to_str()).ok_or(StoreError::InvalidArgument("file_name"))?));
    let lock = OpenOptions::new().write(true).create(true).open(lock_path)?;
    lock.lock_exclusive()?;
    if part.exists() { fs::remove_file(&part)?; }
    fs::rename(&source, &part)?;
    Ok(PreparedFile {
        part,
        final_path,
        lock,
        sha256,
        byte_size,
        relative_path: relative_path.to_owned(),
    })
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
    let mut buffer = [0u8; COPY_BUFFER];
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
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

#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) -> Result<(), StoreError> {
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn sync_parent(_: &Path) -> Result<(), StoreError> {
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
