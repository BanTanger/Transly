//! T25 command-surface acceptance: `backup_list/create/verify/restore` through
//! the frozen command table, the cosmetic stop-write restore path, and the
//! next-startup restore that makes backed-up content live.
//!
//! Hermetic: no engine process is started and no network is touched.

use std::path::Path;

use serde_json::{json, Value};
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, ui_commands, UiHost};
use transly_runtime::engine::EngineLaunch;

fn open_hermetic(data_root: &Path) -> UiHost {
    let config = JobHostConfig::new(data_root.to_path_buf(), EngineLaunch::new("python3"));
    UiHost::new(Some(JobHost::open_hermetic(config).expect("hermetic job host")))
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

#[test]
fn backup_commands_are_in_the_frozen_registry() {
    let names = ui_commands();
    for name in [
        "backup_list",
        "backup_create",
        "backup_verify",
        "backup_restore",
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
