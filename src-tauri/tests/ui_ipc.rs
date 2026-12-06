//! The fixed WebView command table against a real Job host.
//!
//! This is the same `invoke_checked` entry the Tauri command wrapper uses; only
//! the window transport is absent. It runs when the smoke provider variables are
//! present, otherwise it reports a skip instead of a fake pass.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, invoke_envelope, UiHost};
use transly_core::{Id, ProviderProfile};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::llm::ProviderCredential;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn engine_launch() -> EngineLaunch {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    let python = std::env::var("TRANSLY_TEST_PYTHON").expect("TRANSLY_TEST_PYTHON");
    EngineLaunch::new(python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine)
        .resource(&entry)
}

#[test]
fn text_job_can_be_created_paged_and_cancelled_through_the_command_table() {
    let (Ok(profile_path), Ok(token)) = (
        std::env::var("TRANSLY_SMOKE_PROVIDER_PROFILE"),
        std::env::var("TRANSLY_SMOKE_PROVIDER_TOKEN"),
    ) else {
        eprintln!("skip: smoke provider variables are not set");
        return;
    };
    if std::env::var("TRANSLY_TEST_PYTHON").is_err() {
        eprintln!("skip: TRANSLY_TEST_PYTHON is not set");
        return;
    }
    let profile: ProviderProfile = serde_json::from_str(
        &std::fs::read_to_string(&profile_path).expect("smoke profile"),
    )
    .expect("canonical profile");
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), engine_launch())
        .with_provider_profile(profile.clone())
        .with_provider_credential(ProviderCredential::new(token))
        .with_cloud_enabled(true);
    let host = UiHost::new(Some(JobHost::open(config).expect("job host")));

    let request_id = Id::try_from(uuid::Uuid::now_v7().to_string()).expect("request id");
    let options = json!({
        "target_lang": "zh-Hans",
        "provider_profile_id": profile.id.as_str(),
        "quality": "standard",
        "output_format": "none",
        "bilingual": false,
        "polish": false,
        "allow_stale_user": false,
        "rerun_nonce": null,
        "selected_segment_ids": [],
        "pipeline_schema_version": 1,
    });
    let created = invoke_checked(
        &host,
        "create_text_job",
        Some(json!({
            "client_request_id": request_id.as_str(),
            "text": "今日は晴れです。\n猫が好きです。\n",
            "source_lang": "ja",
            "options": options,
        })),
    )
    .expect("create_text_job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut summary = created;
    while Instant::now() < deadline {
        summary = invoke_checked(
            &host,
            "get_job",
            Some(json!({ "job_id": job_id })),
        )
        .expect("get_job");
        match summary["state"].as_str() {
            Some("succeeded") => break,
            Some("failed") | Some("cancelled") => panic!("job ended early: {summary}"),
            _ => std::thread::sleep(Duration::from_millis(150)),
        }
    }
    assert_eq!(summary["state"], "succeeded", "job did not finish: {summary}");
    let document_id = summary["document_id"].as_str().expect("document id").to_owned();

    let page = invoke_checked(
        &host,
        "list_segments",
        Some(json!({ "document_id": document_id, "limit": 1 })),
    )
    .expect("list_segments page");
    assert_eq!(page["items"].as_array().expect("items").len(), 1);

    let jobs = invoke_checked(&host, "list_jobs", Some(json!({ "limit": 1 })))
        .expect("list_jobs");
    assert_eq!(jobs["items"].as_array().expect("job items").len(), 1);

    let deleted = invoke_checked(&host, "delete_job", Some(json!({ "job_id": job_id })))
        .expect("delete_job");
    assert_eq!(deleted["id"], job_id);
    let hidden = invoke_checked(&host, "list_jobs", Some(json!({ "limit": 10 })))
        .expect("list_jobs after delete");
    assert!(
        hidden["items"].as_array().expect("items").is_empty(),
        "deleted job stayed in list_jobs: {hidden}"
    );

    let second_id = Id::try_from(uuid::Uuid::now_v7().to_string()).expect("request id");
    let second = invoke_checked(
        &host,
        "create_text_job",
        Some(json!({
            "client_request_id": second_id.as_str(),
            "text": "取消テストです。\n",
            "source_lang": "ja",
            "options": options,
        })),
    )
    .expect("second create");
    let second_job = second["id"].as_str().expect("second id").to_owned();
    let cancelled = invoke_checked(&host, "cancel_job", Some(json!({ "job_id": second_job })))
        .expect("cancel_job");
    let state = cancelled["state"].as_str().unwrap_or_default();
    assert!(
        state == "cancelling" || state == "cancelled" || state == "succeeded",
        "cancel left state {state}"
    );

    let unknown = invoke_checked(&host, "not_a_command", None);
    assert!(unknown.is_err(), "unknown command was accepted");

    host.shutdown();
}

#[test]
fn invoke_envelope_wraps_success_and_failure_as_data() {
    let host = UiHost::new(None);

    // Registered command, no host mounted: the failure is an envelope, not a
    // rejected promise.
    let unavailable = invoke_envelope(&host, "get_job", None);
    assert_eq!(unavailable["schema_version"], 1);
    assert_eq!(unavailable["ok"], false);
    assert_eq!(unavailable["error"]["code"], "INTERNAL_ERROR");
    assert_eq!(unavailable["error"]["retryable"], true);
    assert!(unavailable["error"]["message_key"].is_string());

    // A name outside the frozen table is `INVALID_ARGUMENT`.
    let unknown = invoke_envelope(&host, "not_a_command", None);
    assert_eq!(unknown["ok"], false);
    assert_eq!(unknown["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(unknown["error"]["retryable"], false);
}
