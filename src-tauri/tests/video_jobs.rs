//! Video-link Job creation and worker dispatch (T19).
//!
//! Two legs the verifier called out: a second video Job must queue (never
//! `VL_BUSY`), and a `VL_*` rejection on a video stage must reach
//! `Job.error.domain_code`. The queue leg runs hermetically; the domain-code leg
//! needs the real engine + fixture server and skips without `TRANSLY_TEST_PYTHON`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_runtime::engine::EngineLaunch;
use transly_core::Id;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn request_id() -> Id {
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("request id")
}

fn resolve_python() -> Option<String> {
    if let Ok(command) = std::env::var("TRANSLY_TEST_PYTHON") {
        return Some(command);
    }
    let venv = repo_root()
        .join("engine")
        .join(".venv")
        .join("bin")
        .join("python");
    if venv.is_file() {
        return Some(venv.display().to_string());
    }
    None
}

fn video_input(url: &str) -> serde_json::Value {
    json!({
        "type": "video",
        "url": url,
        "browser": "none",
        "profile_ref": "fixture",
        "media_path": null,
    })
}

fn create_args(url: &str) -> serde_json::Value {
    json!({
        "client_request_id": request_id().as_str(),
        "document_id": null,
        "source_lang": null,
        "pipeline": "video_link",
        "input_ref": video_input(url),
        "options": { "target_lang": "zh-Hans" },
    })
}

#[test]
fn video_link_declaration_exposes_the_fixed_declaration() {
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"));
    let host = JobHost::open_hermetic(config).expect("hermetic host");

    let declaration = host
        .invoke("video_link_declaration", json!(null))
        .expect("declaration");
    assert_eq!(declaration["declaration_version"], 1);
    assert!(declaration["declaration_text"].is_string());
    assert!(
        declaration["declaration_text"]
            .as_str()
            .expect("text")
            .contains("不绕过 DRM"),
        "the fixed compliance text is present"
    );
    assert_eq!(declaration["accepted_version"], 0, "not yet accepted");
}

#[test]
fn a_second_video_job_queues_without_busy() {
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"));
    let host = JobHost::open_hermetic(config).expect("hermetic host");

    let first = host
        .invoke("create_job", create_args("https://fixture.test/single_manual"))
        .expect("first video job");
    assert_eq!(first["pipeline"], "video_link");
    assert_eq!(first["state"], "queued");
    assert!(first["document_id"].is_string());

    // A second video Job is queued too, never rejected with VL_BUSY.
    let second = host
        .invoke("create_job", create_args("https://fixture.test/multi_lang"))
        .expect("second video job");
    assert_eq!(second["pipeline"], "video_link");
    assert_eq!(second["state"], "queued");

    let page = host
        .invoke("list_jobs", json!({ "document_id": null, "limit": 10 }))
        .expect("list_jobs");
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "both video jobs are listed: {page}");
}

#[test]
fn a_video_stage_failure_reaches_job_error_domain_code() {
    let Some(python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    let fixtures = repo_root().join("tests").join("fixtures").join("video");
    let workspace = tempfile::tempdir().expect("workspace");
    let launch = EngineLaunch::new(&python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine.clone())
        .env("TRANSLY_WORKSPACE", workspace.path())
        .resource(&entry)
        .arg("--test-fixtures")
        .arg(&fixtures)
        .resource(&fixtures);

    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), launch);
    let host = JobHost::open(config).expect("job host");

    let created = host
        .invoke(
            "create_job",
            create_args("https://fixture.test/region_restricted"),
        )
        .expect("video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut summary = created;
    while Instant::now() < deadline {
        summary = host
            .invoke("get_job", json!({ "job_id": job_id }))
            .expect("get_job");
        match summary["state"].as_str() {
            Some("failed") | Some("succeeded") | Some("cancelled") => break,
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    assert_eq!(summary["state"], "failed", "job did not fail: {summary}");
    assert_eq!(
        summary["error"]["domain"], "video_link",
        "domain is video_link: {summary}"
    );
    assert_eq!(
        summary["error"]["domain_code"], "VL_REGION_RESTRICTED",
        "domain_code is the region rejection: {summary}"
    );

    let _ = host.shutdown();
}
