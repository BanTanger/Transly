//! Schema versioning: bundled migrations, the read-only future-version
//! preflight and the pre-migration SQLite backup.
//!
//! The preflight reads the database header (and, when present, the committed
//! prefix of the WAL) without opening a SQLite connection. A database written
//! by a newer application is therefore rejected before any byte, WAL, SHM or
//! modification time can change.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};

use super::StoreError;

/// Current schema version written into `PRAGMA user_version`.
pub const CURRENT_SCHEMA_VERSION: i64 = 5;

/// One bundled, compile-time schema migration.
#[derive(Clone, Copy, Debug)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

impl Migration {
    pub const fn new(version: i64, name: &'static str, sql: &'static str) -> Self {
        Self { version, name, sql }
    }
}

static MIGRATIONS: [Migration; 5] = [
    Migration::new(
        1,
        "initial",
        include_str!("../../migrations/0001_initial.sql"),
    ),
    Migration::new(
        2,
        "model_license_acceptance",
        include_str!("../../migrations/0002_model_license_acceptance.sql"),
    ),
    Migration::new(
        3,
        "hidden_job",
        include_str!("../../migrations/0003_hidden_job.sql"),
    ),
    Migration::new(
        4,
        "provider_mt_protocols",
        include_str!("../../migrations/0004_provider_mt_protocols.sql"),
    ),
    Migration::new(
        5,
        "provider_free_mt",
        include_str!("../../migrations/0005_provider_free_mt.sql"),
    ),
];

pub fn builtin_migrations() -> &'static [Migration] {
    &MIGRATIONS
}

/// What opening a database did, including where the pre-migration backup went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenReport {
    pub database_path: PathBuf,
    pub previous_version: i64,
    pub current_version: i64,
    pub backup_path: Option<PathBuf>,
}

pub(crate) fn validate_migrations(migrations: &[Migration]) -> Result<i64, StoreError> {
    if migrations.is_empty() {
        return Err(StoreError::InvalidArgument("no migrations"));
    }
    let mut seen = HashSet::new();
    let mut previous = 0;
    for migration in migrations {
        if migration.version <= previous {
            return Err(StoreError::InvalidArgument(
                "migration versions must strictly increase",
            ));
        }
        if !seen.insert(migration.version) {
            return Err(StoreError::InvalidArgument("duplicate migration version"));
        }
        if migration.sql.trim().is_empty() {
            return Err(StoreError::InvalidArgument("empty migration"));
        }
        previous = migration.version;
    }
    if migrations[0].version != 1 {
        return Err(StoreError::InvalidArgument(
            "migration series must start at version 1",
        ));
    }
    Ok(previous)
}

/// Read the newest committed `user_version` without touching the database.
///
/// The database header is authoritative unless a WAL exists; in that case the
/// last committed page-1 image in the WAL can be newer. Uncommitted WAL frames
/// are ignored.
pub(crate) fn read_committed_user_version(path: &Path) -> Result<Option<i64>, StoreError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if metadata.len() == 0 {
        return Ok(Some(0));
    }
    if metadata.len() < 100 {
        return Err(StoreError::Corrupt(format!("{} is truncated", path.display())));
    }
    let mut file = File::open(path)?;
    let mut header = [0u8; 100];
    file.read_exact(&mut header)?;
    if !header.starts_with(b"SQLite format 3\0") {
        return Err(StoreError::Corrupt(format!(
            "{} is not a SQLite database",
            path.display()
        )));
    }
    let header_version = u32::from_be_bytes([header[60], header[61], header[62], header[63]]);
    let wal_version = read_wal_user_version(path)?;
    let version = match wal_version {
        Some(wal) => header_version.max(wal),
        None => header_version,
    };
    Ok(Some(i64::from(version)))
}

fn wal_path(database_path: &Path) -> PathBuf {
    let mut name = database_path.as_os_str().to_os_string();
    name.push("-wal");
    PathBuf::from(name)
}

fn read_wal_user_version(database_path: &Path) -> Result<Option<u32>, StoreError> {
    let path = wal_path(database_path);
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut header = [0u8; 32];
    if file.read_exact(&mut header).is_err() {
        return Ok(None);
    }
    let magic = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let mut big_endian = match magic {
        0x377f_0682 => false,
        0x377f_0683 => true,
        _ => return Ok(None),
    };
    let page_size = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
        return Ok(None);
    }
    let stored_checksum = [
        u32::from_be_bytes([header[24], header[25], header[26], header[27]]),
        u32::from_be_bytes([header[28], header[29], header[30], header[31]]),
    ];
    let mut checksum = [0u32; 2];
    wal_checksum(&header[0..24], &mut checksum, big_endian);
    if checksum != stored_checksum {
        big_endian = !big_endian;
        checksum = [0u32; 2];
        wal_checksum(&header[0..24], &mut checksum, big_endian);
        if checksum != stored_checksum {
            return Ok(None);
        }
    }
    let salt = &header[16..24];

    let mut page = vec![0u8; page_size];
    let mut frame_index: u64 = 0;
    let mut last_page_one: Option<(u64, u32)> = None;
    let mut committed_page_one: Option<(u64, u32)> = None;
    let mut saw_commit = false;
    loop {
        let mut frame_header = [0u8; 24];
        match file.read_exact(&mut frame_header) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        }
        let page_number = u32::from_be_bytes([
            frame_header[0],
            frame_header[1],
            frame_header[2],
            frame_header[3],
        ]);
        if page_number == 0 {
            break;
        }
        if &frame_header[8..16] != salt {
            break;
        }
        match file.read_exact(&mut page) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        }
        wal_checksum(&frame_header[0..8], &mut checksum, big_endian);
        wal_checksum(&page, &mut checksum, big_endian);
        let frame_checksum = [
            u32::from_be_bytes([
                frame_header[16],
                frame_header[17],
                frame_header[18],
                frame_header[19],
            ]),
            u32::from_be_bytes([
                frame_header[20],
                frame_header[21],
                frame_header[22],
                frame_header[23],
            ]),
        ];
        if checksum != frame_checksum {
            break;
        }
        if page_number == 1 && page.len() >= 64 {
            let version = u32::from_be_bytes([page[60], page[61], page[62], page[63]]);
            last_page_one = Some((frame_index, version));
        }
        let database_size = u32::from_be_bytes([
            frame_header[4],
            frame_header[5],
            frame_header[6],
            frame_header[7],
        ]);
        if database_size != 0 {
            saw_commit = true;
            committed_page_one = last_page_one;
        }
        frame_index += 1;
    }
    match (saw_commit, committed_page_one) {
        (true, Some((_, version))) => Ok(Some(version)),
        _ => Ok(None),
    }
}

fn wal_checksum(bytes: &[u8], checksum: &mut [u32; 2], big_endian: bool) {
    let mut s0 = checksum[0];
    let mut s1 = checksum[1];
    for chunk in bytes.chunks_exact(8) {
        let first = read_word(&chunk[0..4], big_endian);
        let second = read_word(&chunk[4..8], big_endian);
        s0 = s0.wrapping_add(first).wrapping_add(s1);
        s1 = s1.wrapping_add(second).wrapping_add(s0);
    }
    checksum[0] = s0;
    checksum[1] = s1;
}

fn read_word(bytes: &[u8], big_endian: bool) -> u32 {
    if big_endian {
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }
}

/// Copy the live database with the SQLite backup API, then prove the copy opens,
/// reports the source version and passes `quick_check`.
pub(crate) fn backup_database(
    source: &Connection,
    database_path: &Path,
    from_version: i64,
    to_version: i64,
) -> Result<PathBuf, StoreError> {
    let parent = database_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let backup_dir = parent.join("backups");
    fs::create_dir_all(&backup_dir)?;
    let stem = database_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("transly");
    let timestamp = chrono::Utc::now()
        .format("%Y%m%dT%H%M%S%.3fZ")
        .to_string();
    let mut candidate = backup_dir.join(format!(
        "{stem}-v{from_version}-to-v{to_version}-{timestamp}.sqlite3"
    ));
    let mut suffix = 1u32;
    while candidate.exists() {
        candidate = backup_dir.join(format!(
            "{stem}-v{from_version}-to-v{to_version}-{timestamp}-{suffix}.sqlite3"
        ));
        suffix += 1;
    }

    {
        let mut destination = Connection::open(&candidate)?;
        let backup = rusqlite::backup::Backup::new(source, &mut destination)?;
        backup.run_to_completion(64, Duration::from_millis(1), None)?;
    }

    let verification = (|| -> Result<(), StoreError> {
        let copy = Connection::open(&candidate)?;
        let version: i64 = copy.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != from_version {
            return Err(StoreError::Corrupt(format!(
                "backup version {version} does not match source {from_version}"
            )));
        }
        let check: String = copy.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if !check.eq_ignore_ascii_case("ok") {
            return Err(StoreError::Corrupt(format!(
                "backup quick_check failed: {check}"
            )));
        }
        Ok(())
    })();
    if let Err(error) = verification {
        let _ = fs::remove_file(&candidate);
        return Err(error);
    }
    Ok(candidate)
}

pub(crate) fn migrate(
    connection: &mut Connection,
    current: i64,
    target: i64,
    migrations: &[Migration],
    database_path: &Path,
    existed_before_open: bool,
) -> Result<Option<PathBuf>, StoreError> {
    if current >= target {
        return Ok(None);
    }
    let pending: Vec<Migration> = migrations
        .iter()
        .copied()
        .filter(|migration| migration.version > current)
        .collect();
    if pending.is_empty() {
        return Err(StoreError::InvalidArgument(
            "no bundled migration reaches the requested schema version",
        ));
    }
    let mut expected = current + 1;
    for migration in &pending {
        if migration.version != expected {
            return Err(StoreError::InvalidArgument(
                "bundled migration versions are not contiguous",
            ));
        }
        expected += 1;
    }
    if expected - 1 != target {
        return Err(StoreError::InvalidArgument(
            "migration series does not end at the target version",
        ));
    }

    let backup = if existed_before_open {
        Some(backup_database(connection, database_path, current, target)?)
    } else {
        None
    };

    // Rebuilding `provider_profile` drops a table that three other tables
    // reference, so SQLite's table-rebuild rule applies: foreign key
    // enforcement is suspended for the rebuild and the result is proven with
    // `pragma_foreign_key_check` before the commit. The pragma is restored on
    // every path below.
    connection.pragma_update(None, "foreign_keys", "OFF")?;

    let outcome = (|| -> Result<(), StoreError> {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for migration in &pending {
            transaction.execute_batch(migration.sql)?;
            transaction.pragma_update(None, "user_version", migration.version)?;
        }
        let violations: i64 =
            transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
        if violations != 0 {
            return Err(StoreError::Corrupt(format!(
                "foreign key check found {violations} violations"
            )));
        }
        transaction.commit()?;
        Ok(())
    })();

    let restored = connection.pragma_update(None, "foreign_keys", "ON");
    match outcome {
        Ok(()) => {
            restored?;
        }
        Err(error) => {
            return Err(StoreError::MigrationFailed {
                message: format!("migration to v{target} failed: {error}"),
                backup_path: backup,
            })
        }
    }

    let applied: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if applied != target {
        return Err(StoreError::MigrationFailed {
            message: format!("schema version is {applied} after migrating to {target}"),
            backup_path: backup,
        });
    }
    Ok(backup)
}

/// Open the migration lock file. The application owns the long-lived data-root
/// lock; this one only serialises concurrent opens and migrations.
pub(crate) fn lock_for_open(database_path: &Path) -> Result<File, StoreError> {
    let parent = database_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = database_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("transly.sqlite3");
    let lock_path = parent.join(format!("{file_name}.open.lock"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    fs2::FileExt::lock_exclusive(&file)
        .map_err(|error| StoreError::Lock(error.to_string()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_schema_is_contiguous() {
        assert_eq!(
            validate_migrations(builtin_migrations()).expect("bundled migrations"),
            CURRENT_SCHEMA_VERSION
        );
    }

    #[test]
    fn reads_a_wal_only_user_version() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("wal.sqlite3");
        let connection = Connection::open(&path).expect("open");
        connection
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA wal_autocheckpoint=0;
                 CREATE TABLE sample(id INTEGER PRIMARY KEY);
                 INSERT INTO sample(id) VALUES (1);",
            )
            .expect("schema");
        connection
            .pragma_update(None, "user_version", 42)
            .expect("version");
        // Keep the connection (and therefore the uncheckpointed WAL) alive while
        // the preflight reads the file.
        assert_eq!(
            read_committed_user_version(&path).expect("preflight"),
            Some(42)
        );
        drop(connection);
    }
}
