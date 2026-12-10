//! T22 model command routing (F10).
//!
//! `models_*` must reach the delivered operations through the one checked
//! entry, never fall through to `jobs::invoke` and report `command.unknown`.
//! The resident model service loads the embedded catalog in a hermetic host, so
//! `models_list` returns the real projection; an operation that names a missing
//! id returns a classified model error, not an unrouted command.

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_runtime::engine::EngineLaunch;

fn host() -> (tempfile::TempDir, UiHost) {
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"));
    let host = JobHost::open_hermetic(config).expect("hermetic job host");
    (root, UiHost::new(Some(host)))
}

#[test]
fn models_list_reaches_the_operations_and_is_registered() {
    let (_root, ui) = host();
    let result = invoke_checked(&ui, "models_list", Some(json!({}))).expect("models_list");
    let items = result["items"].as_array().expect("projected items");
    assert!(!items.is_empty(), "the bundled catalog projects non-empty rows");
    let capabilities = &result["capabilities"];
    assert_eq!(capabilities["runtime"], false, "runtime commands are not delivered");
    assert_eq!(capabilities["import"], true, "the GGUF import surface is delivered");
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        assert!(
            capabilities["runtime_download_url"].is_string(),
            "the shipped platforms link to the pinned llama.cpp runtime"
        );
    }
    let sensevoice = items
        .iter()
        .find(|item| item["catalog_id"] == "sensevoice-small-int8")
        .expect("sensevoice is published");
    assert_eq!(sensevoice["role"], "asr");
    assert_eq!(sensevoice["dependencies"], json!(["silero-vad-onnx"]));
    ui.shutdown();
}

#[test]
fn entries_without_a_member_source_are_not_downloadable() {
    let (_root, ui) = host();
    let result = invoke_checked(&ui, "models_list", Some(json!({}))).expect("models_list");
    let items = result["items"].as_array().expect("projected items").clone();
    let row = |id: &str| {
        items
            .iter()
            .find(|item| item["catalog_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} is in the bundled catalog"))
    };
    // A `local` origin manifest is a controlled build distributed as an offline
    // package; it names no member source, so a download could only 404.
    for id in ["lama-onnx", "manga-ocr-base"] {
        assert_eq!(row(id)["downloadable"], false, "{id} has no member source");
    }
    assert_eq!(row("qwen3-8b-q4_k_m")["downloadable"], true);
    ui.shutdown();
}

#[test]
fn an_unknown_operation_is_a_classified_model_error_not_command_unknown() {
    let (_root, ui) = host();
    let error = invoke_checked(
        &ui,
        "models_get_operation",
        Some(json!({ "operation_id": "019ba100-0000-7000-8000-0000000000ff" })),
    )
    .expect_err("missing operation is an error");
    assert_ne!(
        error.message_key.as_str(),
        "command.unknown",
        "models_get_operation is routed to the model operations"
    );
    assert_ne!(error.message_key.as_str(), "error.host_unavailable");
    ui.shutdown();
}

#[test]
fn rows_name_the_pinned_url_or_why_this_build_cannot_download() {
    let (_root, ui) = host();
    let result = invoke_checked(&ui, "models_list", Some(json!({}))).expect("models_list");
    let items = result["items"].as_array().expect("projected items");
    let row = |id: &str| {
        items
            .iter()
            .find(|item| item["catalog_id"] == id)
            .unwrap_or_else(|| panic!("catalog row {id}"))
    };

    // An offline package pins no source, so there is no URL to show and the
    // row says why instead of offering a download that cannot run.
    let offline = row("lama-onnx");
    assert_eq!(offline["download_url"], json!(null));
    assert_eq!(offline["download_blocked"], "offline_package");

    // Hunyuan carries a URL and can download once its license is accepted, so
    // no blocked reason is projected for it.
    let hunyuan = row("hunyuan-mt-7b-q4_k_m");
    assert_eq!(hunyuan["download_blocked"], json!(null));
    assert!(
        hunyuan["download_url"]
            .as_str()
            .is_some_and(|url| url.starts_with("https://huggingface.co/")),
        "the restricted entry still shows its pinned URL"
    );

    let downloadable = row("qwen3-4b-q4_k_m");
    assert_eq!(downloadable["download_blocked"], json!(null));
    assert!(
        downloadable["download_url"]
            .as_str()
            .is_some_and(|url| url.starts_with("https://huggingface.co/")),
        "the row carries the first pinned weights URL: {}",
        downloadable["download_url"]
    );
    ui.shutdown();
}

/// The service start is a one-time step at host open. A start that failed there
/// must not pin the session, because the only user action is 重新检测, which
/// re-reads the list through the same command.
#[test]
fn a_failed_model_service_start_recovers_on_the_next_command() {
    let root = tempfile::tempdir().expect("data root");
    // A regular file where the models root belongs makes the service start fail
    // (its subdirectories cannot be created), leaving the host without one.
    std::fs::write(root.path().join("models"), b"not a directory").expect("obstruction");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"));
    let host = JobHost::open_hermetic(config).expect("the host opens without the model service");
    let ui = UiHost::new(Some(host));

    let refused = invoke_checked(&ui, "models_list", Some(json!({}))).expect_err("no service yet");
    assert_eq!(
        refused.message_key.as_str(),
        "error.model_service_unavailable",
        "the missing service is a classified failure"
    );

    // Clear the obstruction. The retry 重新检测 issues must start the service
    // instead of re-reading the `None` captured when the host opened.
    std::fs::remove_file(root.path().join("models")).expect("clear the obstruction");
    let recovered = invoke_checked(&ui, "models_list", Some(json!({}))).expect("retried list");
    assert!(
        !recovered["items"].as_array().expect("items").is_empty(),
        "the recovered service projects the bundled catalog"
    );
    ui.shutdown();
}

#[test]
fn models_open_download_without_a_pinned_source_is_a_classified_error() {
    let (_root, ui) = host();
    let error = invoke_checked(
        &ui,
        "models_open_download",
        Some(json!({ "catalog_id": "lama-onnx" })),
    )
    .expect_err("an offline package has no URL to open");
    assert_eq!(
        error.code,
        transly_core::ErrorCode::InvalidArgument,
        "a missing pinned source is an argument-level failure"
    );
    assert_ne!(
        error.message_key.as_str(),
        "command.unknown",
        "models_open_download is routed to the model operations"
    );
    assert_ne!(error.message_key.as_str(), "error.host_unavailable");
    ui.shutdown();
}
