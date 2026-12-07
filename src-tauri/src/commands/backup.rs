//! Full local backup and package compatibility commands (T25).
//!
//! Backup is the canonical `docs/design/20-desktop-integration.md` §6 operation:
//! the WebView triggers a consistent snapshot (SQLite + referenced persistent
//! Assets) into `<data_root>/backups/`, lists and verifies complete backups, and
//! validates a restore candidate. The restore itself is a stop-write operation
//! (`transly_store::restore_backup`) that swaps the database and Assets while no
//! writer holds them, so the command verifies the candidate, confirms quiescence
//! and reports `restart_required`.
//!
//! The package check reads the user-selected `package-manifest.json` and reports
//! whether it is a compatible manual replacement; it performs no network access
//! and no installation.

use serde::Deserialize;
use serde_json::{json, Value};

use transly_core::{ApiError, ErrorCode};
use transly_runtime::engine::PROTOCOL_VERSION;
use transly_store::{list_backups, verify_backup, PendingRestore, StoreError, write_pending_restore};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::JobFailure;
use crate::package_check::{check_package, parse_package_manifest, CurrentPackage};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupNameArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageCheckArgs {
    content: String,
    #[serde(default)]
    artifact_path: Option<String>,
}

pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "backup_list" => {
            let items = list_backups(&backup_root(host)).map_err(store_error)?;
            to_value(json!({ "items": items }))
        }
        "backup_create" => {
            let report = host
                .db
                .backup_to(&host.assets, &backup_root(host), None)
                .map_err(store_error)?;
            to_value(report)
        }
        "backup_verify" => {
            let args: BackupNameArgs = parse(arguments)?;
            let report = verify_backup(&backup_dir(host, &args.name)).map_err(store_error)?;
            to_value(report)
        }
        "backup_restore" => {
            let args: BackupNameArgs = parse(arguments)?;
            restore(host, &args.name)
        }
        "package_check" => {
            let args: PackageCheckArgs = parse(arguments)?;
            check_candidate(host, &args.content, args.artifact_path.as_deref())
        }
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

fn restore(host: &Host, name: &str) -> Result<Value, ApiError> {
    let report = verify_backup(&backup_dir(host, name)).map_err(store_error)?;
    if !report.compatible {
        return Err(api_error(
            ErrorCode::StorageError,
            "backup.schema_too_new",
            false,
        ));
    }
    // Restore requires a stopped writer: no non-terminal Job may still be
    // committing. The file swap happens against a closed database (next start).
    let running = host
        .db
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT COUNT(*) FROM job WHERE state NOT IN ('succeeded', 'failed', 'cancelled')",
                [],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .map_err(store_error)?;
    if running > 0 {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "backup.running_jobs",
            false,
        ));
    }
    // Record the stop-write restore so the next startup applies it before the
    // database opens. The verified database hash is recorded so a backup
    // swapped after this request is rejected on startup.
    let backup_path = backup_dir(host, name);
    let pending = PendingRestore {
        backup_path: backup_path.to_string_lossy().into_owned(),
        database_sha256: report.database_sha256,
        data_schema_version: report.data_schema_version,
        asset_count: report.asset_count,
    };
    write_pending_restore(&host.data_root, &pending).map_err(store_error)?;
    to_value(json!({
        "name": name,
        "verified": true,
        "schema_compatible": true,
        "asset_count": report.asset_count,
        "action": "restart_required",
    }))
}

fn check_candidate(
    host: &Host,
    content: &str,
    artifact_path: Option<&str>,
) -> Result<Value, ApiError> {
    let candidate = parse_package_manifest(content.as_bytes())
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "package.manifest", false))?;
    let schema = host
        .db
        .schema_version()
        .map(|version| u32::try_from(version).unwrap_or(0))
        .map_err(store_error)?;
    let current = CurrentPackage::development(
        env!("CARGO_PKG_VERSION"),
        host_platform(),
        host_arch(),
        PROTOCOL_VERSION,
        schema,
    );
    // When the user names the archive, hash its bytes and compare against the
    // manifest, so a corrupted or swapped archive cannot pass on a well-formed
    // hash string alone. The check stays offline: local read, no network.
    let actual = match artifact_path {
        Some(path) => Some(
            crate::package_check::hash_artifact(std::path::Path::new(path)).map_err(|_error| {
                api_error(ErrorCode::InvalidArgument, "package.artifact", false)
            })?,
        ),
        None => None,
    };
    let report = check_package(&current, &candidate, actual.as_deref());
    to_value(report)
}

fn backup_root(host: &Host) -> std::path::PathBuf {
    host.data_root.join("backups")
}

fn backup_dir(host: &Host, name: &str) -> std::path::PathBuf {
    backup_root(host).join(name)
}

fn host_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else {
        "darwin"
    }
}

fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "unsupported"
    }
}

fn parse<T: serde::de::DeserializeOwned>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.arguments", false))
}

fn store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::BackupIncomplete => {
            api_error(ErrorCode::StorageError, "backup.incomplete", false)
        }
        StoreError::DatabaseTooNew { .. } => {
            api_error(ErrorCode::StorageError, "backup.schema_too_new", false)
        }
        other => JobFailure::from(other).to_api(),
    }
}

fn serialize_error(_error: serde_json::Error) -> ApiError {
    api_error(ErrorCode::InternalError, "command.serialize", false)
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(serialize_error)
}
