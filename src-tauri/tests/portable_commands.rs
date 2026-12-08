//! T23 command surface: the frozen registry and the dispatch path.
//!
//! The registry tests run without an engine. The dispatch test drives the real
//! `portable::invoke` through a `JobHost`, so it needs the packaged Python
//! engine (`TRANSLY_TEST_PYTHON`) and reports a skip when it is absent.

use std::path::PathBuf;

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, invoke_envelope, ui_commands, UiHost};
use transly_runtime::engine::EngineLaunch;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// The packaged engine interpreter. Cargo runs this binary with cwd
/// `src-tauri`, so a relative `TRANSLY_TEST_PYTHON` resolves against the
/// workspace root rather than the test's cwd.
fn test_python() -> PathBuf {
    let raw = std::env::var("TRANSLY_TEST_PYTHON").expect("TRANSLY_TEST_PYTHON");
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        repo_root().join(path)
    }
}

fn engine_launch() -> EngineLaunch {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    EngineLaunch::new(test_python())
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine)
        .resource(&entry)
}

const PORTABLE_COMMANDS: &[&str] = &[
    "glossary_list",
    "glossary_upsert",
    "glossary_delete",
    "history_list",
    "list_history_items",
    "portable_export",
    "portable_import",
];

#[test]
fn portable_commands_are_in_the_frozen_registry() {
    let names = ui_commands();
    for name in PORTABLE_COMMANDS {
        assert!(names.contains(name), "{name} missing from the registry");
    }
}

#[test]
fn portable_commands_fail_as_host_unavailable_not_unknown() {
    let host = UiHost::new(None);
    for name in PORTABLE_COMMANDS {
        let reply = invoke_envelope(&host, name, None);
        assert_eq!(reply["ok"], false, "{name}");
        // A registered command on an unmounted host is INTERNAL_ERROR, never
        // the INVALID_ARGUMENT that an unknown name produces.
        assert_eq!(reply["error"]["code"], "INTERNAL_ERROR", "{name}");
        assert_eq!(reply["error"]["retryable"], true, "{name}");
    }
    let unknown = invoke_envelope(&host, "not_a_command", None);
    assert_eq!(unknown["error"]["code"], "INVALID_ARGUMENT");
}

#[test]
fn portable_dispatch_round_trips_through_the_command_table() {
    if std::env::var("TRANSLY_TEST_PYTHON").is_err() {
        eprintln!("skip: TRANSLY_TEST_PYTHON is not set");
        return;
    }
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), engine_launch());
    let host = UiHost::new(Some(JobHost::open(config).expect("job host")));

    // Create and list a glossary term.
    let created = invoke_checked(
        &host,
        "glossary_upsert",
        Some(json!({
            "source_lang": "en",
            "target_lang": "zh-Hans",
            "source": "dog",
            "target": "狗",
            "match_mode": "exact",
        })),
    )
    .expect("glossary_upsert");
    assert_eq!(created["source"], "dog");
    assert_eq!(created["target"], "狗");
    assert_eq!(created["revision"], 1);
    // The omitted `enabled` defaults to an active term, never a silently
    // disabled one.
    assert_eq!(created["enabled"], true);

    let listed = invoke_checked(
        &host,
        "glossary_list",
        Some(json!({ "source_lang": "en", "target_lang": "zh-Hans" })),
    )
    .expect("glossary_list");
    assert_eq!(listed["items"].as_array().expect("items").len(), 1);

    // Export the glossary and import it back: idempotent, no duplicates.
    let exported = invoke_checked(&host, "portable_export", Some(json!({ "kind": "glossary" })))
        .expect("portable_export");
    let content = exported["content"].as_str().expect("content");
    assert!(content.contains("dog"));
    let reimport = invoke_checked(
        &host,
        "portable_import",
        Some(json!({ "kind": "glossary", "content": content })),
    )
    .expect("portable_import");
    assert_eq!(reimport["inserted"], 0);
    assert_eq!(reimport["unchanged"], 1);

    // The history overlay is empty but reachable, and search misses cleanly.
    let history = invoke_checked(&host, "history_list", Some(json!({})))
        .expect("history_list");
    assert_eq!(history["items"].as_array().expect("items").len(), 0);

    // §2.9 lists `list_history_items` beside `history_list`; the page command
    // must reach the store and classify a missing entry, never answer
    // `command.unknown` (an arm that was never dispatched).
    let missing = invoke_envelope(
        &host,
        "list_history_items",
        Some(json!({ "history_id": "0193e0a0-0000-7000-8000-000000000000", "limit": 5 })),
    );
    assert_eq!(missing["ok"], false, "list_history_items");
    assert_ne!(
        missing["error"]["message_key"], "command.unknown",
        "list_history_items is not dispatched"
    );
    assert_eq!(missing["error"]["code"], "NOT_FOUND");

    // A settings export never carries machine or credential state.
    let settings = invoke_checked(&host, "portable_export", Some(json!({ "kind": "settings" })))
        .expect("settings export");
    let settings_content = settings["content"].as_str().expect("content");
    assert!(!settings_content.contains("cloud_enabled"));
    assert!(!settings_content.contains("api_key"));
    assert!(!settings_content.contains("audio_device_id"));

    host.shutdown();
}
