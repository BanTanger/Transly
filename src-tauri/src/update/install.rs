//! Download, verify and hand off one release install.
//!
//! Everything here is local after the download: the release manifest is checked
//! against the running package and the live database, the archive is hashed,
//! a full local backup is taken, and a detached helper replaces the app once
//! this process has exited. The helper runs after the app stops, writes its own
//! log under `<data_root>/updates/`, and relaunches the new build.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};

use tauri::Emitter;

use transly_core::ErrorCode;
use transly_runtime::engine::PROTOCOL_VERSION;

use crate::app_paths::bundle_path;
use crate::package_check::{
    check_package, hash_artifact, parse_package_manifest, CurrentPackage, PackageAction,
};
use crate::ui_dispatch::UiHost;

use super::{
    envelope, failure, is_newer, FeedError, GithubFeed, LatestRelease, ReleaseAsset, ReleaseFeed,
    CURRENT_VERSION,
};

/// The release manifest is a small JSON document; a larger reply is not one.
const MANIFEST_LIMIT: u64 = 1024 * 1024;
const CONNECT_SECONDS: u64 = 15;
const DOWNLOAD_BUFFER: usize = 64 * 1024;
/// A stalled reply must not leave the install dialog busy forever. The manifest
/// is small; the archive gets a floor of roughly 100 KB/s.
const MANIFEST_TIMEOUT_SECONDS: u64 = 60;
const DOWNLOAD_TIMEOUT_SECONDS: u64 = 30 * 60;
/// One progress event per this many received bytes, so a 180 MB archive costs a
/// few hundred small messages instead of one per socket read.
const PROGRESS_STEP: u64 = 1024 * 1024;
/// The install progress event the WebView renders. The literal is repeated on
/// the frontend (as `transly:settings-changed` is), because the event carries no
/// generated contract.
const PROGRESS_EVENT: &str = "transly:update-progress";

/// One release asset pair for this platform.
struct Selected<'a> {
    manifest: &'a ReleaseAsset,
    package: &'a ReleaseAsset,
}

/// The install outcome, already shaped as the WebView envelope.
pub(super) fn run(host: &UiHost, app: &tauri::AppHandle, token: &str) -> Value {
    // What the running copy is decides whether an in-place replace is possible
    // at all. Doing it first keeps a read-only (translocated) or development
    // copy from spending a download and a backup on an install it must refuse.
    if let Some(key) = install_block() {
        return blocked(key);
    }
    let feed = GithubFeed::default();
    let release = match feed.latest(token) {
        Ok(release) => release,
        Err(FeedError::TokenInvalid) => {
            return failure(ErrorCode::PermissionDenied, "update.token_invalid", false)
        }
        Err(FeedError::NoRelease) => {
            return failure(ErrorCode::NotFound, "update.no_release", true)
        }
        Err(FeedError::Network) => {
            return failure(ErrorCode::SourceUnavailable, "update.network", true)
        }
    };
    if !is_newer(&release.tag, CURRENT_VERSION) {
        return failure(ErrorCode::InputRequired, "update.no_update", false);
    }
    let Some(guard) = host.update_guard() else {
        return failure(ErrorCode::InternalError, "error.host_unavailable", true);
    };
    let current = CurrentPackage::development(
        CURRENT_VERSION,
        platform_name(),
        arch_name(),
        PROTOCOL_VERSION,
        guard.data_schema_version,
    );
    let Some(selected) = select_assets(&release, platform_name()) else {
        return failure(ErrorCode::NotFound, "update.asset_missing", false);
    };
    let Ok(client) = http_client() else {
        return failure(ErrorCode::SourceUnavailable, "update.download_failed", true);
    };

    report_progress(app, "manifest", 0, 0);
    let manifest_bytes = match download_manifest(&client, token, selected.manifest) {
        Ok(bytes) => bytes,
        Err(_) => {
            return failure(ErrorCode::SourceUnavailable, "update.download_failed", true)
        }
    };
    let manifest = match parse_package_manifest(&manifest_bytes) {
        Ok(manifest) => manifest,
        // The generic key cannot name a malformed manifest; carry the serde
        // error (and a check's failed rows below) so the dialog says why.
        Err(error) => {
            let mut reply = failure(
                ErrorCode::InvalidArgument,
                "update.incompatible_package",
                false,
            );
            if let Some(entry) = reply.get_mut("error") {
                entry["detail"] = Value::String(format!("manifest: {error}"));
            }
            return reply;
        }
    };
    // The candidate must be strictly newer and readable against the live
    // database. A rebuild or downgrade is not an update.
    let preview = check_package(&current, &manifest, None);
    if preview.action != PackageAction::Replace {
        return incompatible(&preview);
    }

    let version = manifest.manifest.version.clone();
    let updates = guard.data_root.join("updates");
    let directory = updates.join(&version);
    if fs::create_dir_all(&directory).is_err() {
        return failure(ErrorCode::StorageError, "update.download_failed", true);
    }
    let archive = directory.join(&selected.package.name);
    // A retry after a refused or interrupted install reuses the archive it
    // already fetched, but only when its bytes still match the manifest.
    if !reusable_archive(&archive, manifest.artifact_sha256.as_deref()) {
        let total = selected.package.size;
        let mut reported = 0u64;
        report_progress(app, "download", 0, total);
        if download_asset(&client, token, selected.package, &archive, |received| {
            if received - reported >= PROGRESS_STEP || (total > 0 && received == total) {
                reported = received;
                report_progress(app, "download", received, total);
            }
        })
        .is_err()
        {
            return failure(ErrorCode::SourceUnavailable, "update.download_failed", true);
        }
    }
    report_progress(app, "verify", 0, 0);
    let Ok(actual) = hash_artifact(&archive) else {
        let _ = fs::remove_file(&archive);
        return failure(ErrorCode::StorageError, "update.download_failed", true);
    };
    let verified = check_package(&current, &manifest, Some(&actual));
    if verified.action != PackageAction::Replace {
        let _ = fs::remove_file(&archive);
        return incompatible(&verified);
    }

    report_progress(app, "backup", 0, 0);
    let backup = match host.backup_before_install() {
        Ok(report) => report,
        Err(error) => {
            return json!({
                "schema_version": 1,
                "ok": false,
                "error": {
                    "code": error.code,
                    "message_key": error.message_key.as_str(),
                    "retryable": error.retryable,
                },
            })
        }
    };

    report_progress(app, "install", 0, 0);
    if let Err(key) = install_platform(&updates, &archive, &version) {
        return blocked(key);
    }

    schedule_exit(app.clone());
    envelope(json!({
        "current_version": CURRENT_VERSION,
        "installed_version": version,
        "backup": backup.name,
        "restarting": true,
    }))
}

/// One refused install, whatever the reason: the remedy is always the manual
/// replacement on the Releases page.
fn blocked(key: &'static str) -> Value {
    let code = if key == "update.install_unsupported" {
        ErrorCode::InternalError
    } else {
        ErrorCode::PermissionDenied
    };
    failure(code, key, false)
}

fn report_progress(app: &tauri::AppHandle, stage: &str, received: u64, total: u64) {
    let _ = app.emit(PROGRESS_EVENT, progress(stage, received, total));
}

fn progress(stage: &str, received: u64, total: u64) -> Value {
    json!({ "stage": stage, "received": received, "total": total })
}

fn incompatible(report: &crate::package_check::PackageCheckReport) -> Value {
    let failed: Vec<String> = report
        .checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| format!("{}: {}", check.name, check.detail))
        .collect();
    let mut reply = failure(
        ErrorCode::InvalidArgument,
        "update.incompatible_package",
        false,
    );
    if let Some(error) = reply.get_mut("error") {
        error["detail"] = Value::String(failed.join("; "));
    }
    reply
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else {
        "darwin"
    }
}

fn arch_name() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "unsupported"
    }
}

/// The release carries one manifest and one package for each platform; this
/// picks the pair that matches the running platform.
fn select_assets<'a>(release: &'a LatestRelease, platform: &str) -> Option<Selected<'a>> {
    let suffix = if platform == "windows" {
        "-setup.exe"
    } else {
        ".app.zip"
    };
    let package = release
        .assets
        .iter()
        .find(|asset| asset.name.ends_with(suffix))?;
    // The manifest is named after the package it describes; match the exact
    // stem so the macOS arm64 manifest can never be paired with the Windows
    // installer (or the reverse).
    let stem = package.name.strip_suffix(suffix)?;
    let expected = format!("{stem}.manifest.json");
    let manifest = release
        .assets
        .iter()
        .find(|asset| asset.name == expected)?;
    Some(Selected { manifest, package })
}

fn http_client() -> Result<reqwest::blocking::Client, reqwest::Error> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(CONNECT_SECONDS))
        .user_agent(format!("Transly/{CURRENT_VERSION}"))
        .build()
}

fn get_asset(
    client: &reqwest::blocking::Client,
    token: &str,
    asset: &ReleaseAsset,
    timeout: Duration,
) -> Result<reqwest::blocking::Response, ()> {
    let response = client
        .get(&asset.api_url)
        .timeout(timeout)
        .header("Accept", "application/octet-stream")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .bearer_auth(token)
        .send()
        .map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    Ok(response)
}

fn download_manifest(
    client: &reqwest::blocking::Client,
    token: &str,
    asset: &ReleaseAsset,
) -> Result<Vec<u8>, ()> {
    let response = get_asset(client, token, asset, Duration::from_secs(MANIFEST_TIMEOUT_SECONDS))?;
    let mut bytes = Vec::new();
    response
        .take(MANIFEST_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > MANIFEST_LIMIT {
        return Err(());
    }
    Ok(bytes)
}

/// A previously downloaded archive is reusable only when its bytes still match
/// the release manifest, so a retry never re-downloads and never trusts a
/// partial or replaced file.
fn reusable_archive(path: &Path, expected: Option<&str>) -> bool {
    let Some(expected) = expected else {
        return false;
    };
    path.is_file() && hash_artifact(path).is_ok_and(|actual| actual == expected)
}

/// Stream one asset to `destination` through a `.part` file, so an interrupted
/// download is never mistaken for a complete archive. The digest is verified by
/// the caller against the release manifest. `report` receives the bytes written
/// so far after every read.
fn download_asset(
    client: &reqwest::blocking::Client,
    token: &str,
    asset: &ReleaseAsset,
    destination: &Path,
    mut report: impl FnMut(u64),
) -> Result<(), ()> {
    let mut response = get_asset(
        client,
        token,
        asset,
        Duration::from_secs(DOWNLOAD_TIMEOUT_SECONDS),
    )?;
    let mut part = destination.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let mut file = File::create(&part).map_err(|_| ())?;
    let mut buffer = vec![0u8; DOWNLOAD_BUFFER];
    let mut written = 0u64;
    loop {
        let read = match response.read(&mut buffer) {
            Ok(read) => read,
            Err(_) => {
                let _ = fs::remove_file(&part);
                return Err(());
            }
        };
        if read == 0 {
            break;
        }
        if let Err(_) = file.write_all(&buffer[..read]) {
            let _ = fs::remove_file(&part);
            return Err(());
        }
        written += read as u64;
        report(written);
        if asset.size > 0 && written > asset.size {
            let _ = fs::remove_file(&part);
            return Err(());
        }
    }
    if let Err(_) = file.flush() {
        let _ = fs::remove_file(&part);
        return Err(());
    }
    drop(file);
    if asset.size > 0 && written != asset.size {
        let _ = fs::remove_file(&part);
        return Err(());
    }
    fs::rename(&part, destination).map_err(|_| {
        let _ = fs::remove_file(&part);
    })
}

/// A quarantined app opened from Downloads runs from a read-only
/// `AppTranslocation` mount, so nothing can replace it in place. The path is the
/// only reliable signal; `writable_directory` would refuse it too, but the user
/// needs the actual remedy.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn translocated(bundle: &Path) -> bool {
    bundle
        .components()
        .any(|component| component.as_os_str() == "AppTranslocation")
}

/// Why this running copy cannot be replaced in place, if it cannot. `None`
/// means the install can proceed. Reads the filesystem only, so both the check
/// and the install can call it before spending a download.
#[cfg(target_os = "macos")]
pub(super) fn install_block() -> Option<&'static str> {
    let Ok(executable) = std::env::current_exe() else {
        return Some("update.install_unsupported");
    };
    let Some(app) = bundle_path(&executable) else {
        return Some("update.install_unsupported");
    };
    if translocated(&app) {
        return Some("update.translocated");
    }
    let Some(parent) = app.parent() else {
        return Some("update.install_unsupported");
    };
    if writable_directory(parent) {
        None
    } else {
        Some("update.install_permission")
    }
}

#[cfg(target_os = "windows")]
pub(super) fn install_block() -> Option<&'static str> {
    let Ok(executable) = std::env::current_exe() else {
        return Some("update.install_unsupported");
    };
    let Some(parent) = executable.parent() else {
        return Some("update.install_unsupported");
    };
    if writable_directory(parent) {
        None
    } else {
        Some("update.install_permission")
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) fn install_block() -> Option<&'static str> {
    Some("update.install_unsupported")
}

/// Whatever is needed to replace one installed app.
#[cfg(target_os = "macos")]
struct MacInstall {
    pid: u32,
    app: PathBuf,
    archive: PathBuf,
    stage: PathBuf,
    previous: PathBuf,
    log: PathBuf,
}

#[cfg(target_os = "macos")]
const MACOS_HELPER: &str = r#"
set -eu
pid="$1"; app="$2"; archive="$3"; stage="$4"; previous="$5"; log="$6"; opener="$7"
exec >>"$log" 2>&1
echo "transly-update: waiting for pid $pid"
while kill -0 "$pid" 2>/dev/null; do sleep 0.5; done
rm -rf "$stage"
mkdir -p "$stage"
ditto -x -k "$archive" "$stage"
new=$(find "$stage" -maxdepth 1 -name '*.app' -print | head -n 1)
if [ -z "$new" ]; then echo "transly-update: no app bundle in archive"; exit 1; fi
codesign --verify --deep --strict "$new"
codesign -d -r- "$new" 2>&1 | grep -F 'identifier "com.transly.app"'
mkdir -p "$(dirname "$previous")"
rm -rf "$previous"
mv "$app" "$previous"
if ! ditto "$new" "$app"; then
  echo "transly-update: replace failed, restoring the previous app"
  rm -rf "$app"
  mv "$previous" "$app"
  "$opener" "$app"
  exit 1
fi
rm -rf "$stage"
echo "transly-update: replaced $app"
"$opener" "$app"
"#;

#[cfg(target_os = "macos")]
fn install_platform(updates: &Path, archive: &Path, version: &str) -> Result<(), &'static str> {
    let executable = std::env::current_exe().map_err(|_| "update.install_unsupported")?;
    let app = bundle_path(&executable).ok_or("update.install_unsupported")?;
    let parent = app.parent().ok_or("update.install_unsupported")?;
    if !writable_directory(parent) {
        return Err("update.install_permission");
    }
    let plan = MacInstall {
        pid: std::process::id(),
        app,
        archive: archive.to_path_buf(),
        stage: updates.join("stage"),
        previous: updates.join("previous").join("Transly.app"),
        log: updates.join(format!("install-{version}.log")),
    };
    spawn_macos(&plan, "open")
        .map(|_| ())
        .map_err(|_| "update.install_failed")
}

#[cfg(target_os = "macos")]
fn spawn_macos(plan: &MacInstall, opener: &str) -> std::io::Result<std::process::Child> {
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(MACOS_HELPER)
        .arg("transly-update")
        .arg(plan.pid.to_string())
        .arg(&plan.app)
        .arg(&plan.archive)
        .arg(&plan.stage)
        .arg(&plan.previous)
        .arg(&plan.log)
        .arg(opener)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(target_os = "windows")]
fn install_platform(updates: &Path, archive: &Path, version: &str) -> Result<(), &'static str> {
    use std::os::windows::process::CommandExt;

    let executable = std::env::current_exe().map_err(|_| "update.install_unsupported")?;
    let script = updates.join(format!("install-{version}.cmd"));
    let body = windows_helper(std::process::id(), archive, &executable);
    fs::write(&script, body).map_err(|_| "update.install_failed")?;
    std::process::Command::new("cmd")
        .arg("/C")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|_| "update.install_failed")
}

#[cfg(any(target_os = "windows", test))]
fn windows_helper(pid: u32, installer: &Path, executable: &Path) -> String {
    format!(
        "@echo off\r\n\
         setlocal\r\n\
         :wait\r\n\
         tasklist /FI \"PID eq {pid}\" 2>nul | find \"{pid}\" >nul\r\n\
         if not errorlevel 1 (\r\n\
         \x20 timeout /t 1 /nobreak >nul\r\n\
         \x20 goto wait\r\n\
         )\r\n\
         start \"\" /wait \"{}\" /S\r\n\
         start \"\" \"{}\"\r\n",
        installer.display(),
        executable.display(),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn install_platform(_updates: &Path, _archive: &Path, _version: &str) -> Result<(), &'static str> {
    Err("update.install_unsupported")
}

/// The app must exit for the helper to replace it; the reply reaches the
/// WebView first.
fn schedule_exit(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        app.exit(0);
    });
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn writable_directory(directory: &Path) -> bool {
    let probe = directory.join(format!(".transly-update-probe-{}", std::process::id()));
    match File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.to_owned(),
            api_url: format!("https://api.github.com/assets/{name}"),
            size: 0,
        }
    }

    fn release_with(assets: Vec<ReleaseAsset>) -> LatestRelease {
        LatestRelease {
            tag: "v0.2.0".to_owned(),
            url: "https://github.com/BanTanger/Transly/releases/tag/v0.2.0".to_owned(),
            published_at: None,
            notes: None,
            assets,
        }
    }

    #[test]
    fn selects_the_manifest_and_package_for_the_running_platform() {
        let release = release_with(vec![
            asset("Transly_0.2.0_x64-setup.exe"),
            asset("Transly_0.2.0_aarch64.app.zip"),
            asset("Transly_0.2.0_aarch64.manifest.json"),
            asset("Transly_0.2.0_x64.manifest.json"),
        ]);
        let mac = select_assets(&release, "darwin").expect("macos pair");
        assert_eq!(mac.package.name, "Transly_0.2.0_aarch64.app.zip");
        assert_eq!(mac.manifest.name, "Transly_0.2.0_aarch64.manifest.json");
        let windows = select_assets(&release, "windows").expect("windows pair");
        assert_eq!(windows.package.name, "Transly_0.2.0_x64-setup.exe");
        assert_eq!(windows.manifest.name, "Transly_0.2.0_x64.manifest.json");
    }

    #[test]
    fn a_release_without_an_asset_for_this_platform_is_not_installable() {
        let release = release_with(vec![asset("Transly_0.2.0_aarch64.manifest.json")]);
        assert!(select_assets(&release, "darwin").is_none());
    }

    #[test]
    fn the_windows_helper_waits_for_the_pid_then_installs_silently() {
        let script = windows_helper(
            4242,
            Path::new(r"C:\Users\zz\Downloads\Transly_0.2.0_x64-setup.exe"),
            Path::new(r"C:\Users\zz\AppData\Local\Transly\Transly.exe"),
        );
        assert!(script.contains(r#"tasklist /FI "PID eq 4242""#));
        assert!(script.contains(r#"start "" /wait "C:\Users\zz\Downloads\Transly_0.2.0_x64-setup.exe" /S"#));
        assert!(script.contains(r#"start "" "C:\Users\zz\AppData\Local\Transly\Transly.exe""#));
    }

    #[test]
    fn a_translocated_bundle_is_recognised() {
        assert!(translocated(Path::new(
            "/private/var/folders/lq/T/AppTranslocation/F426/d/Transly 2.app"
        )));
        assert!(!translocated(Path::new("/Applications/Transly.app")));
        assert!(!translocated(Path::new(
            "/Users/zz/Downloads/Transly.app"
        )));
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_directory_is_not_writable() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        assert!(writable_directory(dir.path()));

        let mut permissions = fs::metadata(dir.path()).expect("metadata").permissions();
        permissions.set_mode(0o555);
        fs::set_permissions(dir.path(), permissions).expect("chmod");
        assert!(!writable_directory(dir.path()));
    }

    #[test]
    fn a_matching_archive_is_reused_and_a_mismatch_is_not() {
        // SHA-256 of `abc`.
        const SHA_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("Transly_0.2.0_aarch64.app.zip");
        fs::write(&archive, b"abc").expect("write");

        assert!(reusable_archive(&archive, Some(SHA_ABC)));
        assert!(!reusable_archive(&archive, Some("00")));
        // Without a recorded hash the file cannot be trusted.
        assert!(!reusable_archive(&archive, None));
        assert!(!reusable_archive(&dir.path().join("missing.zip"), Some(SHA_ABC)));
    }

    #[test]
    fn download_progress_carries_the_stage_and_the_byte_counts() {
        let download = progress("download", 2048, 4096);
        assert_eq!(download["stage"], "download");
        assert_eq!(download["received"], 2048);
        assert_eq!(download["total"], 4096);

        let backup = progress("backup", 0, 0);
        assert_eq!(backup["stage"], "backup");
    }

    #[cfg(target_os = "macos")]
    fn write_bundle(path: &Path, marker: &str) {
        let macos = path.join("Contents/MacOS");
        fs::create_dir_all(&macos).expect("bundle dirs");
        fs::write(
            path.join("Contents/Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.transly.app</string><key>CFBundleExecutable</key><string>transly-app</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
            ),
        )
        .expect("info plist");
        fs::write(macos.join("transly-app"), "#!/bin/sh\nexit 0\n").expect("executable");
        fs::write(macos.join("marker"), marker).expect("marker");
        let status = std::process::Command::new("codesign")
            .args([
                "--force",
                "--deep",
                "--sign",
                "-",
                "--identifier",
                "com.transly.app",
                "-r=designated => identifier \"com.transly.app\"",
            ])
            .arg(path)
            .status()
            .expect("codesign");
        assert!(status.success(), "codesign failed");
    }

    /// Drives the real helper: it waits for a pid, extracts the archive,
    /// verifies the signature, replaces the bundle and keeps the old one.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_macos_helper_replaces_the_bundle_without_touching_data() {
        let root = tempfile::tempdir().expect("tempdir");
        let installed = root.path().join("installed");
        fs::create_dir_all(&installed).expect("installed");
        let app = installed.join("Transly.app");
        write_bundle(&app, "old");

        let staged_source = root.path().join("source/Transly.app");
        write_bundle(&staged_source, "new");
        let archive = root.path().join("new.zip");
        let status = std::process::Command::new("ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(&staged_source)
            .arg(&archive)
            .status()
            .expect("ditto");
        assert!(status.success(), "zip failed");

        let plan = MacInstall {
            pid: 0,
            app: app.clone(),
            archive,
            stage: root.path().join("stage"),
            previous: root.path().join("previous/Transly.app"),
            log: root.path().join("install.log"),
        };
        // A sleeper that ends right after the helper starts: the helper's
        // `kill -0` loop must observe the exit before it replaces anything.
        let mut sleeper = std::process::Command::new("/bin/sleep")
            .arg("0.4")
            .spawn()
            .expect("sleeper");
        let mut plan = plan;
        plan.pid = sleeper.id();
        let mut helper = spawn_macos(&plan, "/usr/bin/true").expect("spawn helper");
        sleeper.wait().expect("reap sleeper");
        let outcome = helper.wait().expect("helper");
        assert!(outcome.success(), "helper failed: {:?}", fs::read_to_string(&plan.log));

        assert_eq!(
            fs::read_to_string(app.join("Contents/MacOS/marker")).expect("new marker"),
            "new"
        );
        assert_eq!(
            fs::read_to_string(plan.previous.join("Contents/MacOS/marker")).expect("old marker"),
            "old"
        );
    }
}
