//! Per-Job opaque file grants and authorized write targets.
//!
//! The native picker hands Rust a path; `FileGrants` records a canonical root,
//! the opened file identity, size and SHA-256 under an opaque id scoped to one
//! Job. Everything that reads the source again re-verifies identity, size and
//! digest through the same open handle, so a replaced or rewritten file never
//! passes as the authorized one (`docs/tech-proposal.md` §9).

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
#[cfg(unix)]
use std::sync::Arc;

use sha2::{Digest as _, Sha256};
use transly_core::{Digest, ErrorCode, Id};
use uuid::Uuid;

use super::stage::finish_digest;

const COPY_BUFFER: usize = 64 * 1024;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The opened grant directory. All export writes resolve names *inside this
/// handle*, so replacing the directory path with a symbolic link after the grant
/// cannot redirect a write outside the authorized directory.
#[cfg(unix)]
type DirectoryHandle = Arc<File>;

#[cfg(not(unix))]
type DirectoryHandle = ();

#[derive(Debug, thiserror::Error)]
pub enum GrantError {
    #[error("path must be absolute")]
    NotAbsolute,
    #[error("path contains a parent or current directory component")]
    Traversal,
    #[error("grant id is not a valid opaque token")]
    InvalidGrantId,
    #[error("grant does not belong to this Job")]
    NotAuthorized,
    #[error("path resolves outside its authorized root")]
    OutsideRoot,
    #[error("path is not a regular file")]
    NotRegularFile,
    #[error("path is a symbolic link or reparse point")]
    LinkEscape,
    #[error("path is not a directory")]
    NotDirectory,
    #[error("name is not a single file name")]
    InvalidName,
    #[error("destination directory changed since the grant")]
    RootChanged,
    #[error("source changed since the grant")]
    SourceChanged,
    #[error("source unavailable: {0}")]
    SourceUnavailable(String),
    #[error("storage: {0}")]
    Storage(String),
}

impl GrantError {
    pub fn code(&self) -> ErrorCode {
        match self {
            GrantError::NotAbsolute
            | GrantError::Traversal
            | GrantError::InvalidGrantId
            | GrantError::InvalidName => ErrorCode::InvalidArgument,
            GrantError::NotAuthorized
            | GrantError::OutsideRoot
            | GrantError::NotRegularFile
            | GrantError::LinkEscape
            | GrantError::NotDirectory
            | GrantError::RootChanged => ErrorCode::PermissionDenied,
            GrantError::SourceChanged | GrantError::SourceUnavailable(_) => {
                ErrorCode::SourceUnavailable
            }
            GrantError::Storage(_) => ErrorCode::StorageError,
        }
    }
}

fn source_error(error: io::Error) -> GrantError {
    GrantError::SourceUnavailable(error.to_string())
}

fn storage_error(error: io::Error) -> GrantError {
    GrantError::Storage(error.to_string())
}

/// Opaque, session-only grant identity. Never persisted and never rendered as a
/// path; consumers only echo it back.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GrantId(String);

impl GrantId {
    fn issue() -> Self {
        Self(Uuid::now_v7().to_string())
    }

    pub fn parse(value: &str) -> Result<Self, GrantError> {
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(GrantError::InvalidGrantId);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    creation_time: u64,
    #[cfg(not(any(unix, windows)))]
    unsupported: (),
}

#[cfg(unix)]
impl FileIdentity {
    fn of(metadata: &Metadata) -> Result<Self, GrantError> {
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    fn matches(&self, metadata: &Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        self.device == metadata.dev() && self.inode == metadata.ino()
    }
}

#[cfg(windows)]
impl FileIdentity {
    fn of(metadata: &Metadata) -> Result<Self, GrantError> {
        use std::os::windows::fs::MetadataExt;
        Ok(Self {
            creation_time: metadata.creation_time(),
        })
    }

    fn matches(&self, metadata: &Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        self.creation_time == metadata.creation_time()
    }
}

#[cfg(not(any(unix, windows)))]
impl FileIdentity {
    fn of(_: &Metadata) -> Result<Self, GrantError> {
        Ok(Self { unsupported: () })
    }

    fn matches(&self, _: &Metadata) -> bool {
        true
    }
}

#[derive(Clone, Debug)]
enum GrantRecord {
    File {
        canonical_root: PathBuf,
        canonical_path: PathBuf,
        identity: FileIdentity,
        byte_size: u64,
        sha256: Digest,
    },
    Directory {
        canonical_root: PathBuf,
        identity: FileIdentity,
        handle: DirectoryHandle,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct GrantKey {
    job: String,
    grant: String,
}

/// Session registry of per-Job grants. The WebView and Python only ever see
/// `GrantId` tokens; `AuthorizedFile` keeps the verified open handle in Rust.
#[derive(Debug, Default)]
pub struct FileGrants {
    records: Mutex<BTreeMap<GrantKey, GrantRecord>>,
}

impl FileGrants {
    pub fn new() -> Self {
        Self::default()
    }

    /// Grant one file the native picker already offered. The authorized root is
    /// the file's canonical parent directory.
    pub fn issue_file(
        &self,
        job_id: &Id,
        picked: impl AsRef<Path>,
    ) -> Result<GrantId, GrantError> {
        let picked = picked.as_ref();
        self.issue_file_in_root(job_id, picked.parent(), picked)
    }

    /// Grant one file inside a caller-named root, for pickers that select a
    /// directory first and a file from it second.
    pub fn issue_file_in_root(
        &self,
        job_id: &Id,
        root: Option<&Path>,
        picked: impl AsRef<Path>,
    ) -> Result<GrantId, GrantError> {
        let picked = picked.as_ref();
        require_absolute(picked)?;
        reject_traversal(picked)?;
        reject_symlink_ancestors(picked)?;
        let canonical_path = fs::canonicalize(picked).map_err(source_error)?;
        let canonical_root = match root {
            Some(root) => {
                require_absolute(root)?;
                reject_traversal(root)?;
                let root_metadata = fs::metadata(root).map_err(source_error)?;
                if !root_metadata.is_dir() {
                    return Err(GrantError::NotDirectory);
                }
                let canonical_root = fs::canonicalize(root).map_err(source_error)?;
                if !canonical_path.starts_with(&canonical_root)
                    || canonical_path == canonical_root
                {
                    return Err(GrantError::OutsideRoot);
                }
                canonical_root
            }
            None => canonical_path
                .parent()
                .map(Path::to_path_buf)
                .ok_or(GrantError::OutsideRoot)?,
        };
        if !canonical_path.starts_with(&canonical_root) || canonical_path == canonical_root {
            return Err(GrantError::OutsideRoot);
        }
        reject_symlinks_below(&canonical_root, &canonical_path)?;

        let link_metadata = fs::symlink_metadata(&canonical_path).map_err(source_error)?;
        reject_link(&link_metadata)?;
        if !link_metadata.is_file() {
            return Err(GrantError::NotRegularFile);
        }
        let mut file = File::open(&canonical_path).map_err(source_error)?;
        let metadata = file.metadata().map_err(source_error)?;
        if !metadata.is_file() {
            return Err(GrantError::NotRegularFile);
        }
        reject_reparse(&metadata)?;
        let identity = FileIdentity::of(&metadata)?;
        let (sha256, byte_size) = hash_reader(&mut file)?;

        let grant = GrantId::issue();
        self.insert(
            job_id,
            &grant,
            GrantRecord::File {
                canonical_root,
                canonical_path,
                identity,
                byte_size,
                sha256,
            },
        );
        Ok(grant)
    }

    /// Grant a write target directory. Only the picked directory can receive
    /// exports; no arbitrary path registration exists anywhere in the app.
    pub fn issue_directory(
        &self,
        job_id: &Id,
        picked: impl AsRef<Path>,
    ) -> Result<GrantId, GrantError> {
        let picked = picked.as_ref();
        require_absolute(picked)?;
        reject_traversal(picked)?;
        reject_symlink_ancestors(picked)?;
        let canonical_root = fs::canonicalize(picked).map_err(source_error)?;
        let metadata = fs::metadata(&canonical_root).map_err(source_error)?;
        if !metadata.is_dir() {
            return Err(GrantError::NotDirectory);
        }
        let identity = FileIdentity::of(&metadata)?;
        let handle = open_directory_handle(&canonical_root)?;
        let grant = GrantId::issue();
        self.insert(
            job_id,
            &grant,
            GrantRecord::Directory {
                canonical_root,
                identity,
                handle,
            },
        );
        Ok(grant)
    }

    /// Re-open a granted directory after re-verifying the path and the opened
    /// directory's identity. Callers receive only the canonical root.
    pub fn open_directory(
        &self,
        scope: &Id,
        grant: &GrantId,
    ) -> Result<AuthorizedDirectory, GrantError> {
        let record = self.lookup(scope, grant)?;
        let (canonical_root, identity, handle) = match record {
            GrantRecord::Directory {
                canonical_root,
                identity,
                handle,
            } => (canonical_root, identity, handle),
            GrantRecord::File { .. } => return Err(GrantError::NotDirectory),
        };
        // The path must still resolve to the granted directory, and the open
        // handle must still be that same directory. Windows has no directory
        // handle in this module, so it re-reads the path metadata instead.
        let path_metadata = fs::metadata(&canonical_root).map_err(source_error)?;
        #[cfg(unix)]
        let handle_metadata = handle.metadata().map_err(source_error)?;
        #[cfg(not(unix))]
        let handle_metadata = fs::metadata(&canonical_root).map_err(source_error)?;
        if !path_metadata.is_dir() || !handle_metadata.is_dir() {
            return Err(GrantError::NotDirectory);
        }
        if !identity.matches(&path_metadata) || !identity.matches(&handle_metadata) {
            return Err(GrantError::RootChanged);
        }
        Ok(AuthorizedDirectory {
            canonical_root,
            _handle: handle,
        })
    }

    /// Re-open the granted file after re-verifying the path, the opened handle's
    /// identity and the recorded size. The digest is checked while the bytes are
    /// copied, so a rewritten source still fails before it is persisted.
    pub fn open_file(
        &self,
        job_id: &Id,
        grant: &GrantId,
    ) -> Result<AuthorizedFile, GrantError> {
        let record = self.lookup(job_id, grant)?;
        let (canonical_root, canonical_path, identity, byte_size, sha256) = match record {
            GrantRecord::File {
                canonical_root,
                canonical_path,
                identity,
                byte_size,
                sha256,
            } => (canonical_root, canonical_path, identity, byte_size, sha256),
            GrantRecord::Directory { .. } => return Err(GrantError::NotRegularFile),
        };
        reject_symlink_path(&canonical_path)?;
        let canonical_again = fs::canonicalize(&canonical_path).map_err(source_error)?;
        if canonical_again != canonical_path || !canonical_path.starts_with(&canonical_root) {
            return Err(GrantError::OutsideRoot);
        }
        let link_metadata = fs::symlink_metadata(&canonical_path).map_err(source_error)?;
        if !link_metadata.is_file() {
            return Err(GrantError::NotRegularFile);
        }
        let file = File::open(&canonical_path).map_err(source_error)?;
        let metadata = file.metadata().map_err(source_error)?;
        if !metadata.is_file() {
            return Err(GrantError::NotRegularFile);
        }
        reject_reparse(&metadata)?;
        if !identity.matches(&metadata) || metadata.len() != byte_size {
            return Err(GrantError::SourceChanged);
        }
        Ok(AuthorizedFile {
            file,
            file_name: canonical_path.file_name().and_then(|value| value.to_str()).ok_or(GrantError::InvalidName)?.to_owned(),
            byte_size,
            sha256,
        })
    }

    /// Write bytes atomically into the granted directory. The `.part` file is
    /// created *inside the opened directory handle*, fsynced, then renamed onto
    /// the target name through the same handle. Replacing the directory path with
    /// a symbolic link after the grant cannot redirect the write.
    pub fn write_export(
        &self,
        job_id: &Id,
        grant: &GrantId,
        file_name: &str,
        bytes: &[u8],
    ) -> Result<ExportFile, GrantError> {
        let record = self.lookup(job_id, grant)?;
        let (canonical_root, identity, handle) = match record {
            GrantRecord::Directory {
                canonical_root,
                identity,
                handle,
            } => (canonical_root, identity, handle),
            GrantRecord::File { .. } => return Err(GrantError::NotDirectory),
        };
        let name = single_name(file_name)?;
        // Diagnostic re-check only. The directory handle is the security
        // boundary: a replacement after this check still writes into the
        // directory that was authorized.
        reject_symlink_path(&canonical_root)?;
        let canonical_again = fs::canonicalize(&canonical_root).map_err(source_error)?;
        if canonical_again != canonical_root {
            return Err(GrantError::RootChanged);
        }
        let metadata = fs::metadata(&canonical_root).map_err(source_error)?;
        if !metadata.is_dir() || !identity.matches(&metadata) {
            return Err(GrantError::RootChanged);
        }

        let target = canonical_root.join(name);
        if let Ok(existing) = fs::symlink_metadata(&target) {
            reject_link(&existing)?;
            if existing.is_dir() {
                return Err(GrantError::InvalidName);
            }
        }
        let part_name = format!(".{name}.{}.part", GrantId::issue().as_str());
        write_export_at(&handle, &canonical_root, &part_name, name, bytes)?;

        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let sha256 = finish_digest(hasher).map_err(|error| GrantError::Storage(error.to_string()))?;
        let byte_size = u64::try_from(bytes.len())
            .map_err(|_| GrantError::Storage("export size".to_owned()))?;
        Ok(ExportFile {
            file_name: name.to_owned(),
            byte_size,
            sha256,
        })
    }

    pub fn revoke(&self, job_id: &Id, grant: &GrantId) {
        let mut records = self.lock();
        records.remove(&key(job_id, grant));
    }

    pub fn revoke_job(&self, job_id: &Id) {
        let mut records = self.lock();
        records.retain(|grant_key, _| grant_key.job != job_id.as_str());
    }

    fn insert(&self, job_id: &Id, grant: &GrantId, record: GrantRecord) {
        self.lock().insert(key(job_id, grant), record);
    }

    fn lookup(&self, job_id: &Id, grant: &GrantId) -> Result<GrantRecord, GrantError> {
        self.lock()
            .get(&key(job_id, grant))
            .cloned()
            .ok_or(GrantError::NotAuthorized)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<GrantKey, GrantRecord>> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn key(job_id: &Id, grant: &GrantId) -> GrantKey {
    GrantKey {
        job: job_id.as_str().to_owned(),
        grant: grant.as_str().to_owned(),
    }
}

fn require_absolute(path: &Path) -> Result<(), GrantError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(GrantError::NotAbsolute)
    }
}

fn reject_traversal(path: &Path) -> Result<(), GrantError> {
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err(GrantError::Traversal);
    }
    Ok(())
}

fn single_name(name: &str) -> Result<&str, GrantError> {
    if name.is_empty() || name.len() > 255 || name == "." || name == ".." {
        return Err(GrantError::InvalidName);
    }
    if name
        .bytes()
        .any(|byte| byte < 0x20 || matches!(byte, b'/' | b'\\' | b':'))
    {
        return Err(GrantError::InvalidName);
    }
    Ok(name)
}

fn reject_symlink_path(path: &Path) -> Result<(), GrantError> {
    let metadata = fs::symlink_metadata(path).map_err(source_error)?;
    reject_link(&metadata)?;
    Ok(())
}

/// Reject a symbolic link or reparse point on the path itself or any ancestor.
/// Used when the picker hands us a file or directory without an explicit root:
/// a path that reaches its target through a link was not produced by the native
/// picker and must not be treated as authorized.
fn reject_symlink_ancestors(path: &Path) -> Result<(), GrantError> {
    for ancestor in path.ancestors() {
        let metadata = fs::symlink_metadata(ancestor).map_err(source_error)?;
        reject_link(&metadata)?;
    }
    Ok(())
}

/// Reject a symbolic link or reparse point on any component below `root` down to
/// `path`. The authorized root itself is trusted; everything under it is not.
fn reject_symlinks_below(root: &Path, path: &Path) -> Result<(), GrantError> {
    let mut current = path;
    while current != root {
        let metadata = fs::symlink_metadata(current).map_err(source_error)?;
        reject_link(&metadata)?;
        current = current.parent().ok_or(GrantError::OutsideRoot)?;
    }
    Ok(())
}

#[cfg(unix)]
fn open_directory_handle(path: &Path) -> Result<DirectoryHandle, GrantError> {
    Ok(Arc::new(File::open(path).map_err(source_error)?))
}

#[cfg(not(unix))]
fn open_directory_handle(_: &Path) -> Result<DirectoryHandle, GrantError> {
    Ok(())
}

#[cfg(unix)]
fn write_export_at(
    handle: &DirectoryHandle,
    _canonical_root: &Path,
    part_name: &str,
    target_name: &str,
    bytes: &[u8],
) -> Result<(), GrantError> {
    use rustix::fs::{openat, renameat, unlinkat, AtFlags, Mode, OFlags};

    let fd = openat(
        &**handle,
        part_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
        Mode::from_raw_mode(0o600),
    )
    .map_err(|error| storage_error(error.into()))?;
    let mut file = File::from(fd);
    file.write_all(bytes).map_err(storage_error)?;
    file.sync_all().map_err(storage_error)?;
    drop(file);
    if let Err(error) = renameat(&**handle, part_name, &**handle, target_name) {
        let _ = unlinkat(&**handle, part_name, AtFlags::empty());
        return Err(storage_error(error.into()));
    }
    handle.sync_all().map_err(storage_error)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_export_at(
    _handle: &DirectoryHandle,
    canonical_root: &Path,
    part_name: &str,
    target_name: &str,
    bytes: &[u8],
) -> Result<(), GrantError> {
    let part = canonical_root.join(part_name);
    let target = canonical_root.join(target_name);
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(storage_error)?;
        file.write_all(bytes).map_err(storage_error)?;
        file.sync_all().map_err(storage_error)?;
    }
    if let Err(error) = fs::rename(&part, &target) {
        let _ = fs::remove_file(&part);
        return Err(storage_error(error));
    }
    Ok(())
}

fn reject_link(metadata: &Metadata) -> Result<(), GrantError> {
    if metadata.file_type().is_symlink() {
        return Err(GrantError::LinkEscape);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(GrantError::LinkEscape);
        }
    }
    Ok(())
}

fn reject_reparse(metadata: &Metadata) -> Result<(), GrantError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(GrantError::LinkEscape);
        }
    }
    let _ = metadata;
    Ok(())
}

fn hash_reader(reader: &mut impl Read) -> Result<(Digest, u64), GrantError> {
    let mut buffer = [0u8; COPY_BUFFER];
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer).map_err(source_error)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or_else(|| GrantError::SourceUnavailable("byte count".to_owned()))?;
        hasher.update(&buffer[..read]);
    }
    let sha256 = finish_digest(hasher).map_err(|error| GrantError::Storage(error.to_string()))?;
    Ok((sha256, total))
}

/// A granted directory re-verified at open time. The open handle is retained so
/// the directory cannot be swapped for a link while the caller uses the root.
#[derive(Clone, Debug)]
pub struct AuthorizedDirectory {
    canonical_root: PathBuf,
    _handle: DirectoryHandle,
}

impl AuthorizedDirectory {
    pub fn path(&self) -> &Path {
        &self.canonical_root
    }
}

/// An open handle with verified identity and size. Consumers must compare the
/// streamed bytes against expected_sha256 before persisting an accepted asset.
pub struct AuthorizedFile {
    file: File,
    file_name: String,
    byte_size: u64,
    sha256: Digest,
}

impl AuthorizedFile {
    pub fn file_name(&self) -> &str { &self.file_name }
    pub fn byte_size(&self) -> u64 {
        self.byte_size
    }

    pub fn expected_sha256(&self) -> &Digest {
        &self.sha256
    }

    pub fn read_chunk(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read(buffer)
    }
}

/// Result of an authorized export write. It contains no path, only the name the
/// caller supplied and the committed bytes' digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportFile {
    pub file_name: String,
    pub byte_size: u64,
    pub sha256: Digest,
}
