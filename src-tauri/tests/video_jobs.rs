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
use transly_core::{ErrorCode, Id};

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

/// A local-file video Job: a granted media path, no link URL. The worker probes
/// the container through the fixture seam, so no real file has to exist.
fn local_create_args(media_path: &str) -> serde_json::Value {
    json!({
        "client_request_id": request_id().as_str(),
        "document_id": null,
        "source_lang": null,
        "pipeline": "video_link",
        "input_ref": {
            "type": "video",
            "url": "",
            "browser": "none",
            "profile_ref": "fixture",
            "media_path": media_path,
        },
        "options": { "target_lang": "zh-Hans" },
    })
}

/// Write the user-confirmed region manifest the subtitle-bar/T21 path owns. It
/// is keyed by the Job id, the same identity the engine's `detect_region` reads.
fn write_region_manifest(workspace: &std::path::Path, job_id: &str) {
    let path = workspace.join(format!("region-{job_id}.json"));
    std::fs::write(
        &path,
        br#"{"x0":0.1,"y0":0.8,"x1":0.9,"y1":0.95}"#,
    )
    .expect("write region manifest");
}

/// A host wired to the real engine + fixture server, or `None` without Python.
/// The returned `TempDir` keeps the data root alive for the host's lifetime.
fn open_fixture_host(workspace: &tempfile::TempDir) -> Option<(JobHost, tempfile::TempDir)> {
    let python = resolve_python()?;
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    let fixtures = repo_root().join("tests").join("fixtures").join("video");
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
    Some((host, root))
}

/// A host wired to the hardsub fixtures: the same `--test-fixtures` argument
/// arms both the video probe and the hardsub frame seam, so the local
/// `hardsub_local.mp4` container probes with no text/bitmap tracks and samples
/// its frames from the fixture sidecar.
fn open_hardsub_host(workspace: &tempfile::TempDir) -> Option<(JobHost, tempfile::TempDir)> {
    let python = resolve_python()?;
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    let fixtures = repo_root().join("tests").join("fixtures").join("hardsub");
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
    let config = JobHostConfig::new(root.path().to_path_buf(), launch)
        .with_workspace(workspace.path());
    let host = JobHost::open(config).expect("job host");
    Some((host, root))
}

fn wait_terminal(host: &JobHost, job_id: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let summary = host
            .invoke("get_job", json!({ "job_id": job_id }))
            .expect("get_job");
        match summary["state"].as_str() {
            Some("succeeded") | Some("failed") | Some("cancelled") => return summary,
            _ if Instant::now() >= deadline => return summary,
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// T21 sends every source pipeline through the translate tail. This fixture
/// host has no provider, so the honest terminal state is either `succeeded`
/// (a provider was injected) or `failed` with `PROVIDER_DISABLED` after the
/// cues were committed. The cue and cleanup assertions below stay mandatory.
fn assert_translated_or_provider_disabled(summary: &serde_json::Value) {
    match summary["state"].as_str() {
        Some("succeeded") => {}
        Some("failed") => assert_eq!(
            summary["error"]["code"], "PROVIDER_DISABLED",
            "only a missing provider may stop the tail: {summary}"
        ),
        other => panic!("unexpected job state {other:?}: {summary}"),
    }
}

fn workspace_media_files(workspace: &std::path::Path) -> usize {
    let media = workspace.join("media");
    media
        .read_dir()
        .map(|entries| entries.flatten().count())
        .unwrap_or(0)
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

#[test]
fn no_subtitle_link_transcribes_cues_and_cleans_up() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let (host, _root) = open_fixture_host(&workspace).expect("fixture host");

    let created = host
        .invoke("create_job", create_args("https://fixture.test/no_subtitle"))
        .expect("video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();
    let document_id = created["document_id"].as_str().expect("document id").to_owned();

    let summary = wait_terminal(&host, &job_id);
    assert_translated_or_provider_disabled(&summary);

    // Transcription must have produced cues, not a success with zero segments.
    let page = host
        .invoke(
            "list_segments",
            json!({ "document_id": document_id, "limit": 10 }),
        )
        .expect("list_segments");
    let count = page["items"].as_array().expect("segments").len();
    assert!(count > 0, "no-subtitle transcription produced no segments");

    // Cleanup deleted the temp media and the transient video ref was dropped.
    assert_eq!(
        workspace_media_files(workspace.path()),
        0,
        "temp media leaked after success"
    );
    let _ = host.shutdown();
}

#[test]
fn a_failed_video_job_cleans_up() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let (host, _root) = open_fixture_host(&workspace).expect("fixture host");

    let created = host
        .invoke("create_job", create_args("https://fixture.test/region_restricted"))
        .expect("video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "failed", "region job: {summary}");
    assert_eq!(
        workspace_media_files(workspace.path()),
        0,
        "temp media leaked after failure"
    );
    let _ = host.shutdown();
}

#[test]
fn an_auto_multi_language_job_waits_then_cancels() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let (host, _root) = open_fixture_host(&workspace).expect("fixture host");

    let created = host
        .invoke("create_job", create_args("https://fixture.test/multi_lang"))
        .expect("video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    // Auto multi-language asks for a source-language choice: the Job must wait
    // (stay non-terminal) instead of failing on the first refusal.
    std::thread::sleep(Duration::from_millis(1500));
    let waiting = host
        .invoke("get_job", json!({ "job_id": job_id }))
        .expect("get_job");
    assert!(
        !matches!(
            waiting["state"].as_str(),
            Some("failed") | Some("succeeded") | Some("cancelled")
        ),
        "auto multi-language did not wait: {waiting}"
    );

    let cancelled = host
        .invoke("cancel_job", json!({ "job_id": job_id }))
        .expect("cancel_job");
    assert_eq!(cancelled["state"], "cancelling", "cancel left {cancelled}");

    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "cancelled", "cancelled job: {summary}");
    assert_eq!(
        workspace_media_files(workspace.path()),
        0,
        "temp media leaked after cancel"
    );
    let _ = host.shutdown();
}

#[test]
fn a_local_video_with_a_confirmed_region_runs_the_hardsub_branch() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let (host, _root) = open_hardsub_host(&workspace).expect("hardsub host");

    let created = host
        .invoke("create_job", local_create_args("hardsub_local.mp4"))
        .expect("local video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();
    let document_id = created["document_id"].as_str().expect("document id").to_owned();

    // The user confirms a region through the product command (the subtitle-bar
    // seam); the written manifest arms detect_region/sample_frames/ocr_hardsub/
    // merge_cues.
    let confirmed = host
        .invoke(
            "video_set_hardsub_region",
            json!({
                "job_id": job_id,
                "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
            }),
        )
        .expect("video_set_hardsub_region");
    assert_eq!(confirmed["region"]["x0"], 0.1);

    let summary = wait_terminal(&host, &job_id);
    assert_translated_or_provider_disabled(&summary);

    let page = host
        .invoke(
            "list_segments",
            json!({ "document_id": document_id, "limit": 10 }),
        )
        .expect("list_segments");
    let count = page["items"].as_array().expect("segments").len();
    assert!(count > 0, "the hardsub branch ingested no segments");
    assert_eq!(
        workspace_media_files(workspace.path()),
        0,
        "temp media leaked after the hardsub branch"
    );
    let _ = host.shutdown();
}

#[test]
fn a_local_video_without_a_region_falls_through_to_audio() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let (host, _root) = open_hardsub_host(&workspace).expect("hardsub host");

    let created = host
        .invoke("create_job", local_create_args("hardsub_local.mp4"))
        .expect("local video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    // No region manifest: the picture branch is skipped and the worker falls
    // through to audio extraction, which fails (the fixture has no audio file).
    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "failed", "no-region job: {summary}");
    assert_eq!(
        summary["error"]["stage"], "extract_audio",
        "the worker fell through to the audio branch, not the hardsub branch: {summary}"
    );
    let _ = host.shutdown();
}

#[test]
fn video_set_hardsub_region_writes_and_validates_the_manifest() {
    // A hermetic host (no engine, no worker) is enough: the command only reads
    // the in-memory video ref and the granted workspace.
    let root = tempfile::tempdir().expect("data root");
    let workspace = tempfile::tempdir().expect("workspace");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .without_worker()
        .with_workspace(workspace.path());
    let host = JobHost::open_hermetic(config).expect("hermetic host");

    let created = host
        .invoke("create_job", local_create_args("hardsub_local.mp4"))
        .expect("local video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    // A valid region writes the manifest the worker's picture branch reads.
    let confirmed = host
        .invoke(
            "video_set_hardsub_region",
            json!({
                "job_id": job_id,
                "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
            }),
        )
        .expect("valid region");
    assert_eq!(confirmed["region"]["x0"], 0.1);
    let manifest = std::fs::read_to_string(workspace.path().join(format!("region-{job_id}.json")))
        .expect("manifest written");
    let parsed: serde_json::Value = serde_json::from_str(&manifest).expect("manifest is json");
    assert_eq!(parsed["x0"], 0.1);
    assert_eq!(parsed["x1"], 0.9);

    // An out-of-screen region is refused before any file is written.
    let invalid = host
        .invoke(
            "video_set_hardsub_region",
            json!({
                "job_id": job_id,
                "region": { "x0": 1.2, "y0": 0.8, "x1": 1.5, "y1": 0.95 },
            }),
        )
        .expect_err("invalid region refused");
    assert_eq!(invalid.code, ErrorCode::InvalidArgument);
    assert_eq!(invalid.message_key.as_str(), "video.region_invalid");

    // A link Job has no picture branch, so the region is refused.
    let link = host
        .invoke("create_job", create_args("https://fixture.test/no_subtitle"))
        .expect("link video job");
    let link_id = link["id"].as_str().expect("link job id").to_owned();
    let refused = host
        .invoke(
            "video_set_hardsub_region",
            json!({
                "job_id": link_id,
                "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
            }),
        )
        .expect_err("link region refused");
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(
        refused.message_key.as_str(),
        "video.region_requires_local_video"
    );

    // An unknown Job id is refused too.
    let unknown = host
        .invoke(
            "video_set_hardsub_region",
            json!({
                "job_id": request_id().as_str(),
                "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
            }),
        )
        .expect_err("unknown job refused");
    assert_eq!(unknown.code, ErrorCode::NotFound);

    let _ = host.shutdown();
}

#[test]
fn a_local_video_with_missing_ocr_weights_is_a_model_unavailable_pause() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let (host, _root) = open_hardsub_host(&workspace).expect("hardsub host");

    let created = host
        .invoke("create_job", local_create_args("hardsub_unrecognized.mp4"))
        .expect("local video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    // The region is confirmed, but the fixture frames carry no recognized text,
    // so the real recognizer reports missing OCR weights. That must be a
    // classified MODEL_UNAVAILABLE pause, never a success with zero segments.
    write_region_manifest(workspace.path(), &job_id);

    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "failed", "no-weights job: {summary}");
    assert_eq!(
        summary["error"]["code"], "MODEL_UNAVAILABLE",
        "missing OCR weights is a classified pause, not an empty success: {summary}"
    );
    let _ = host.shutdown();
}
