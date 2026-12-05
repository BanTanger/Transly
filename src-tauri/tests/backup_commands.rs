//! T25 command-surface acceptance: `backup_list/create/verify/restore` and
//! `package_check` through the frozen command table, the cosmetic stop-write
//! restore path, the next-startup restore that makes backed-up content live,
//! and the archive-hash path of the package check.
//!
//! Hermetic: no engine process is started and no network is touched.

use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, ui_commands, UiHost};
use transly_runtime::engine::EngineLaunch;

fn open_hermetic(data_root: &Path) -> UiHost {
    let config = JobHostConfig::new(data_root.to_path_buf(), EngineLaunch::new("python3"));
    UiHost::new(Some(JobHost::open_hermetic(config).expect("hermetic job host")))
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

fn upsert(host: &UiHost, source: &str, target: &str) -> Value {
    invoke_checked(
        host,
        "glossary_upsert",
        Some(json!({
            "source_lang": "en",
            "target_lang": "zh-Hans",
            "source": source,
            "target": target,
            "match_mode": "exact",
        })),
    )
    .expect("glossary_upsert")
}

fn glossary_sources(host: &UiHost) -> Vec<String> {
    let listed = invoke_checked(
        host,
        "glossary_list",
        Some(json!({ "source_lang": "en", "target_lang": "zh-Hans" })),
    )
    .expect("glossary_list");
    let mut sources: Vec<String> = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["source"].as_str().expect("source").to_owned())
        .collect();
    sources.sort();
    sources
}

fn package_manifest(artifact_sha256: &str) -> String {
    json!({
        "product": "Transly",
        "version": "0.2.0",
        "build_id": "abc123def",
        "platform": host_platform(),
        "arch": host_arch(),
        "minimum_os": "13.0",
        "protocol_version": 1,
        "data_schema_version": 2,
        "readable_schema_min": 2,
        "readable_schema_max": 2,
        "engine_version": "0.1.0",
        "llama_build": "b4000",
        "backend_names": ["metal"],
        "artifact_name": "Transly.zip",
        "artifact_sha256": artifact_sha256,
    })
    .to_string()
}

#[test]
fn backup_commands_are_in_the_frozen_registry() {
    let names = ui_commands();
    for name in [
        "backup_list",
        "backup_create",
        "backup_verify",
        "backup_restore",
        "package_check",
    ] {
        assert!(names.contains(&name), "{name} missing from the registry");
    }
}

#[test]
fn backup_create_verify_list_and_restore_round_trip() {
    let root = tempfile::tempdir().expect("data root");
    let host = open_hermetic(root.path());

    // Empty database still backs up; the snapshot is a complete backup.
    let report = invoke_checked(&host, "backup_create", Some(json!({}))).expect("backup_create");
    let name = report["name"].as_str().expect("backup name").to_owned();

    let listed = invoke_checked(&host, "backup_list", Some(json!({}))).expect("backup_list");
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "one backup listed");
    assert_eq!(items[0]["name"].as_str().expect("name"), name);

    let verify = invoke_checked(
        &host,
        "backup_verify",
        Some(json!({ "name": name })),
    )
    .expect("backup_verify");
    assert_eq!(verify["compatible"].as_bool(), Some(true));
    assert!(verify["database_sha256"].is_string());

    // The restore is the cosmetic stop-write request: it verifies, records the
    // pending marker and reports `restart_required`; the swap happens at the
    // next startup.
    let restore = invoke_checked(
        &host,
        "backup_restore",
        Some(json!({ "name": name })),
    )
    .expect("backup_restore");
    assert_eq!(restore["action"], "restart_required");
    assert_eq!(restore["verified"], true);
    assert!(root.path().join("restore.pending.json").is_file());

    // Restoring a `.partial` name is rejected at the command surface too.
    let error = invoke_checked(
        &host,
        "backup_restore",
        Some(json!({ "name": format!("{name}.partial") })),
    )
    .expect_err("a partial name must be rejected");
    assert!(!error.retryable);

    host.shutdown();
}

#[test]
fn restore_applies_at_next_start_and_recovers_committed_content() {
    let root = tempfile::tempdir().expect("data root");
    let data_root = root.path().to_path_buf();

    // First run: one term, a backup, then a second term after the snapshot.
    let host = open_hermetic(&data_root);
    upsert(&host, "dog", "狗");
    let report = invoke_checked(&host, "backup_create", Some(json!({}))).expect("backup_create");
    let name = report["name"].as_str().expect("backup name").to_owned();
    upsert(&host, "cat", "猫");
    assert_eq!(glossary_sources(&host), vec!["cat".to_owned(), "dog".to_owned()]);

    invoke_checked(&host, "backup_restore", Some(json!({ "name": name }))).expect("backup_restore");
    host.shutdown();

    // Second run: the pending restore applies before the database opens, so the
    // term written after the snapshot is gone and the committed one is live.
    let host2 = open_hermetic(&data_root);
    assert_eq!(glossary_sources(&host2), vec!["dog".to_owned()]);
    assert!(!data_root.join("restore.pending.json").exists(), "marker cleared");
    host2.shutdown();
}

#[test]
fn package_check_reads_the_artifact_and_rejects_a_hash_mismatch() {
    let root = tempfile::tempdir().expect("data root");
    let host = open_hermetic(root.path());

    // An archive whose bytes disagree with the manifest's recorded hash.
    let artifact = root.path().join("Transly.zip");
    fs::write(&artifact, b"corrupted archive bytes").expect("write artifact");
    let wrong_hash = "0000000000000000000000000000000000000000000000000000000000000000";
    let report = invoke_checked(
        &host,
        "package_check",
        Some(json!({
            "content": package_manifest(wrong_hash),
            "artifact_path": artifact.to_str().expect("path"),
        })),
    )
    .expect("package_check");
    assert_eq!(report["compatible"].as_bool(), Some(false));
    let hash_check = report["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "hash")
        .expect("hash check");
    assert_eq!(hash_check["passed"].as_bool(), Some(false));

    // The same archive with the measured hash passes the hash check.
    let measured = transly_app::package_check::hash_artifact(&artifact).expect("hash_artifact");
    let matching = invoke_checked(
        &host,
        "package_check",
        Some(json!({
            "content": package_manifest(&measured),
            "artifact_path": artifact.to_str().expect("path"),
        })),
    )
    .expect("package_check");
    let hash_check = matching["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "hash")
        .expect("hash check");
    assert_eq!(hash_check["passed"].as_bool(), Some(true));

    host.shutdown();
}
