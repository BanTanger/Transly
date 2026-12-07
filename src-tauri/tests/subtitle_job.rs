//! A real local-SRT Job through the product command table: create, parse and
//! split cues in the engine, translate with the smoke provider, then export SRT.
//!
//! Runs only when `TRANSLY_TEST_PYTHON` and the smoke provider variables are
//! present; otherwise it reports a skip instead of a fake pass. The exported
//! file is read back from the data root, so "the Job succeeded" is not enough.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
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

fn wait_terminal(host: &UiHost, job_id: &str, label: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        let summary = invoke_checked(host, "get_job", Some(json!({ "job_id": job_id })))
            .expect("get_job");
        match summary["state"].as_str() {
            Some("succeeded") => return summary,
            Some("failed") | Some("cancelled") => panic!("{label} ended early: {summary}"),
            _ => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    panic!("{label} did not finish in time");
}

fn find_export(root: &std::path::Path, name: &str) -> Option<PathBuf> {
    let assets = root.join("assets");
    for entry in std::fs::read_dir(assets).ok()?.flatten() {
        let candidate = entry.path().join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[test]
fn a_local_srt_job_translates_and_exports_srt() {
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
    let srt = root.path().join("sample.srt");
    std::fs::write(
        &srt,
        "1\n00:00:01,000 --> 00:00:03,000\n今日は晴れです。\n\n\
         2\n00:00:04,000 --> 00:00:06,000\n猫が好きです。\n",
    )
    .expect("write srt");
    let config = JobHostConfig::new(root.path().to_path_buf(), engine_launch())
        .with_provider_profile(profile.clone())
        .with_provider_credential(ProviderCredential::new(token))
        .with_cloud_enabled(true);
    let host = UiHost::new(Some(JobHost::open(config).expect("job host")));

    let request_id = Id::try_from(uuid::Uuid::now_v7().to_string()).expect("request id");
    let created = invoke_checked(
        &host,
        "create_subtitle_job",
        Some(json!({
            "client_request_id": request_id.as_str(),
            "srt_path": srt.to_string_lossy(),
            "source_lang": "ja",
            "target_lang": "zh-Hans",
            "options": { "provider_profile_id": profile.id.as_str(), "output_format": "none" },
        })),
    )
    .expect("create_subtitle_job");
    let job_id = created["id"].as_str().expect("job id").to_owned();
    let summary = wait_terminal(&host, &job_id, "subtitle job");
    let document_id = summary["document_id"].as_str().expect("document id").to_owned();

    let page = invoke_checked(
        &host,
        "list_segments",
        Some(json!({ "document_id": document_id, "limit": 10 })),
    )
    .expect("list_segments");
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "one sentence per cue: {page}");
    for item in items {
        let translation = item["selected_translation"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no selected translation: {item}"));
        assert!(
            translation.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
            "translation is not Chinese: {translation}"
        );
    }

    let export = invoke_checked(
        &host,
        "export_document",
        Some(json!({ "document_id": document_id, "output_format": "srt" })),
    )
    .expect("export_document");
    let export_id = export["id"].as_str().expect("export job id").to_owned();
    wait_terminal(&host, &export_id, "export job");

    let exported = find_export(root.path(), "document.srt").expect("exported document.srt");
    let text = std::fs::read_to_string(&exported).expect("read export");
    assert!(text.starts_with("1\n00:00:01,000 --> 00:00:03,000\n"), "{text}");
    assert!(text.contains("00:00:04,000 --> 00:00:06,000"), "{text}");
    assert!(
        text.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
        "export has no Chinese translation: {text}"
    );
}
