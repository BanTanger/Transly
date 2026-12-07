//! Canonical SQLite storage: one serialized writer thread, a pool of read-only
//! connections, bundled migrations and the pagination projections from
//! `docs/design/15-data-model.md`.
//!
//! The application owns the long-lived single-instance data-root lock. This
//! module only serialises opens/migrations and guarantees that every connection
//! enables foreign keys and a busy timeout.

mod migrations;
pub(crate) mod rows;
mod write;

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use transly_core::ErrorCode;

pub use migrations::{
    builtin_migrations, Migration, OpenReport, CURRENT_SCHEMA_VERSION,
};
pub use rows::SettingsRecord;
pub use write::{SegmentRevision, WriterTx};

use write::WriterTx as Tx;

const DEFAULT_READ_CONNECTIONS: usize = 4;
const BUSY_TIMEOUT_MS: u64 = 5_000;
const MIGRATION_RESERVE_BYTES: u64 = 128 * 1024 * 1024;
const IDLE_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);

/// Storage failures. `code()` maps them onto the frozen `ErrorCode` boundary
/// contract; transport-only codes never appear here.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database schema version {found} is newer than supported {supported}")]
    DatabaseTooNew { found: i64, supported: i64 },
    #[error("cursor is stale")]
    CursorStale,
    #[error("revision conflict")]
    RevisionConflict,
    #[error("entity not found: {0}")]
    NotFound(&'static str),
    #[error("invalid {entity}: {code}")]
    InvalidEntity {
        entity: &'static str,
        code: &'static str,
    },
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    #[error("sqlite: {0}")]
    Sqlite(rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("corrupt database: {0}")]
    Corrupt(String),
    #[error("migration failed: {message}")]
    MigrationFailed {
        message: String,
        backup_path: Option<PathBuf>,
    },
    #[error("storage is full")]
    StorageFull,
    #[error("backup is incomplete or partial")]
    BackupIncomplete,
    #[error("writer thread stopped")]
    WriterStopped,
    #[error("lock error: {0}")]
    Lock(String),
}

impl StoreError {
    pub fn code(&self) -> ErrorCode {
        match self {
            StoreError::CursorStale => ErrorCode::CursorStale,
            StoreError::RevisionConflict => ErrorCode::RevisionConflict,
            StoreError::NotFound(_) => ErrorCode::NotFound,
            StoreError::InvalidEntity { .. } | StoreError::InvalidArgument(_) => {
                ErrorCode::InvalidArgument
            }
            StoreError::StorageFull => ErrorCode::StorageFull,
            StoreError::DatabaseTooNew { .. }
            | StoreError::BackupIncomplete
            | StoreError::Sqlite(_)
            | StoreError::Io(_)
            | StoreError::Json(_)
            | StoreError::Corrupt(_)
            | StoreError::MigrationFailed { .. }
            | StoreError::WriterStopped
            | StoreError::Lock(_) => ErrorCode::StorageError,
        }
    }

    pub fn backup_path(&self) -> Option<&Path> {
        match self {
            StoreError::MigrationFailed { backup_path, .. } => backup_path.as_deref(),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(failure, _) = &error {
            if failure.code == rusqlite::ErrorCode::DiskFull {
                return StoreError::StorageFull;
            }
        }
        StoreError::Sqlite(error)
    }
}

type WriterResult = Result<Box<dyn Any + Send>, StoreError>;
type WriterTask = Box<
    dyn for<'a> FnOnce(&mut WriterTx<'a>) -> Result<Box<dyn Any + Send>, StoreError>
        + Send
        + 'static,
>;

enum WriterMessage {
    Run {
        task: WriterTask,
        respond: SyncSender<WriterResult>,
    },
    Stop,
}

struct ReadPool {
    connections: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl ReadPool {
    fn open(database_path: &Path) -> Result<Self, StoreError> {
        let mut connections = Vec::with_capacity(DEFAULT_READ_CONNECTIONS);
        for _ in 0..DEFAULT_READ_CONNECTIONS {
            let connection =
                Connection::open_with_flags(database_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            configure_reader(&connection)?;
            connections.push(Mutex::new(connection));
        }
        Ok(Self {
            connections,
            next: AtomicUsize::new(0),
        })
    }

    fn acquire(&self) -> MutexGuard<'_, Connection> {
        let index = self.next.fetch_add(1, Ordering::Relaxed) % self.connections.len();
        self.connections[index]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct Database {
    path: PathBuf,
    report: OpenReport,
    sender: Sender<WriterMessage>,
    readers: ReadPool,
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl Database {
    /// Open `<data_root>/transly.sqlite3`. The data root may be created by the
    /// store; the application's single-instance lock lives above it.
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self, StoreError> {
        let data_root = data_root.as_ref();
        std::fs::create_dir_all(data_root)?;
        Self::open_file(data_root.join("transly.sqlite3"))
    }

    pub fn open_file(database_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_path(database_path.as_ref(), migrations::builtin_migrations())
    }

    /// Test and recovery seam: run a compile-time migration series against a
    /// database file. Runtime callers always use `open` / `open_file`, which are
    /// pinned to the bundled migrations and never read arbitrary SQL files.
    #[doc(hidden)]
    pub fn open_with_migrations(
        database_path: impl AsRef<Path>,
        migrations: &[Migration],
    ) -> Result<Self, StoreError> {
        Self::open_path(database_path.as_ref(), migrations)
    }

    fn open_path(database_path: &Path, migrations: &[Migration]) -> Result<Self, StoreError> {
        let target = migrations::validate_migrations(migrations)?;

        // Future-version preflight reads only the database header and WAL. It
        // must stay before any directory, lock or database write.
        if let Some(found) = migrations::read_committed_user_version(database_path)? {
            if found > target {
                return Err(StoreError::DatabaseTooNew {
                    found,
                    supported: target,
                });
            }
        }

        let parent = database_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let open_lock = migrations::lock_for_open(database_path)?;

        // Re-check under the open/migration lock: another process may have
        // migrated between the first preflight and the lock.
        let existing_version = migrations::read_committed_user_version(database_path)?;
        if let Some(found) = existing_version {
            if found > target {
                return Err(StoreError::DatabaseTooNew {
                    found,
                    supported: target,
                });
            }
        }
        let needs_migration = existing_version.map_or(true, |version| version < target);
        preflight_space(database_path, parent, needs_migration)?;

        let mut connection = Connection::open(database_path)?;
        let previous_version = user_version(&connection)?;
        if previous_version > target {
            return Err(StoreError::DatabaseTooNew {
                found: previous_version,
                supported: target,
            });
        }
        configure_writer(&connection)?;
        let backup_path = migrations::migrate(
            &mut connection, previous_version, target, migrations, database_path,
            existing_version.is_some(),
        )?;
        let current_version = user_version(&connection)?;
        // Touch the schema once so SQLite creates the WAL shared-memory file
        // before the read-only pool opens it.
        let _: i64 =
            connection.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))?;
        let readers = ReadPool::open(database_path)?;

        let (sender, receiver) = mpsc::channel();
        let writer = std::thread::Builder::new()
            .name("transly-store-writer".to_owned())
            .spawn(move || writer_loop(connection, receiver))?;

        drop(open_lock);

        Ok(Self {
            path: database_path.to_path_buf(),
            report: OpenReport {
                database_path: database_path.to_path_buf(),
                previous_version,
                current_version,
                backup_path,
            },
            sender,
            readers,
            writer: Mutex::new(Some(writer)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Open a dedicated read-only connection for online-backup copies. The
    /// SQLite backup API needs its source open for the whole copy; a pooled
    /// reader would hold one of the four shared connections for that duration.
    pub(crate) fn open_read_connection(&self) -> Result<Connection, StoreError> {
        let connection =
            Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        configure_reader(&connection)?;
        Ok(connection)
    }

    pub fn open_report(&self) -> &OpenReport {
        &self.report
    }

    pub fn schema_version(&self) -> Result<i64, StoreError> {
        self.read(user_version)
    }

    /// Run `operation` on the single writer thread inside one immediate
    /// transaction. `Ok` commits; `Err` rolls back and returns the error.
    pub fn write<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        F: for<'a> FnOnce(&mut WriterTx<'a>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let (respond, receiver) = mpsc::sync_channel(1);
        let task: WriterTask = Box::new(move |transaction: &mut WriterTx<'_>| {
            operation(transaction).map(|value| Box::new(value) as Box<dyn Any + Send>)
        });
        self.sender
            .send(WriterMessage::Run { task, respond })
            .map_err(|_| StoreError::WriterStopped)?;
        match receiver.recv() {
            Ok(Ok(value)) => value
                .downcast::<T>()
                .map(|value| *value)
                .map_err(|_| StoreError::Corrupt("writer result type mismatch".into())),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(StoreError::WriterStopped),
        }
    }

    /// Run `operation` on a pooled read-only connection inside one deferred
    /// transaction, so one page never mixes document revisions.
    pub fn read<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        F: FnOnce(&Connection) -> Result<T, StoreError>,
    {
        let guard = self.readers.acquire();
        let transaction = guard.unchecked_transaction()?;
        match operation(&transaction) {
            Ok(value) => {
                transaction.commit()?;
                Ok(value)
            }
            Err(error) => {
                drop(transaction);
                Err(error)
            }
        }
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = self.sender.send(WriterMessage::Stop);
        if let Ok(mut writer) = self.writer.lock() {
            if let Some(handle) = writer.take() {
                let _ = handle.join();
            }
        }
    }
}

fn preflight_space(database_path: &Path, parent: &Path, needs_migration: bool) -> Result<(), StoreError> {
    let mut required = MIGRATION_RESERVE_BYTES;
    if needs_migration {
        let mut wal = database_path.as_os_str().to_os_string();
        wal.push("-wal");
        for path in [database_path, Path::new(&wal)] {
            let size = match std::fs::metadata(path) {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error.into()),
            };
            required = required.checked_add(size).ok_or(StoreError::StorageFull)?;
        }
    }
    if fs2::available_space(parent)? < required {
        return Err(StoreError::StorageFull);
    }
    Ok(())
}

fn passive_checkpoint(connection: &Connection) -> rusqlite::Result<bool> {
    connection.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
        let busy: i64 = row.get(0)?;
        let frames: i64 = row.get(1)?;
        let copied: i64 = row.get(2)?;
        Ok(busy == 0 && frames == copied)
    })
}

fn user_version(connection: &Connection) -> Result<i64, StoreError> {
    Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

fn configure_writer(connection: &Connection) -> Result<(), StoreError> {
    connection.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    let mode: String = connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Corrupt(format!(
            "journal_mode is {mode}, expected wal"
        )));
    }
    connection.pragma_update(None, "synchronous", "FULL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

fn configure_reader(connection: &Connection) -> Result<(), StoreError> {
    connection.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

fn writer_loop(mut connection: Connection, receiver: Receiver<WriterMessage>) {
    let mut dirty = true;
    loop {
        match receiver.recv_timeout(IDLE_CHECKPOINT_INTERVAL) {
            Ok(WriterMessage::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(WriterMessage::Run { task, respond }) => {
                let result = run_task(&mut connection, task);
                dirty = true;
                if respond.send(result).is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if dirty {
                    dirty = !matches!(passive_checkpoint(&connection), Ok(true));
                }
            }
        }
    }
    let _ = passive_checkpoint(&connection);
}

fn run_task(connection: &mut Connection, task: WriterTask) -> WriterResult {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut writer = Tx::new(transaction);
    match task(&mut writer) {
        Ok(value) => {
            writer.commit()?;
            Ok(value)
        }
        Err(error) => {
            drop(writer);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_cursor_stale_to_the_boundary_code() {
        assert_eq!(StoreError::CursorStale.code(), ErrorCode::CursorStale);
    }
}
