//! Video-link Job creation and worker dispatch (T19).
//!
//! Two legs the verifier called out: a second video Job must queue (never
//! `VL_BUSY`), and a `VL_*` rejection on a video stage must reach
//! `Job.error.domain_code`. The queue leg runs hermetically; the domain-code leg
//! needs the real engine + fixture server and skips without `TRANSLY_TEST_PYTHON`.
//!
//! Every Job needs a selected provider before creation, so these tests run a
//! real HTTP provider on loopback (`StubProvider`) instead of an operator
//! secret: the cloud adapter, the prompt, the JSON contract and the stage commit
//! are the production path. Only the model's answer text is a stand-in.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde_json::json;
use transly_app::jobs::{JobFailure, JobHost, JobHostConfig};
use transly_core::{ErrorCode, Id, ProviderProfile};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::llm::{CancelToken, ProviderCredential};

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

/// A real provider on loopback: it answers the Anthropic messages protocol with
/// one translation per requested segment id.
///
/// The suite needs a selected provider before a Job can be created. A canned
/// translation here is the model's *answer*, not a faked pipeline: the adapter
/// really POSTs, the prompt is really rendered, and the stage really commits.
struct StubProvider {
    base_url: String,
}

impl StubProvider {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("stub provider port");
        let address = listener.local_addr().expect("stub provider address");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = answer(&mut stream);
            }
        });
        Self {
            base_url: format!("http://{address}"),
        }
    }

    fn profile(&self) -> ProviderProfile {
        serde_json::from_value(json!({
            "id": "019ba100-0000-7000-8000-0000000000aa",
            "name": "loopback",
            "kind": "cloud",
            "revision": 1,
            "enabled": true,
            "protocol": "anthropic-messages",
            "base_url": self.base_url,
            "api_key_ref": "provider/loopback",
            "auth_style": "bearer",
            "model_ref": null,
            "models": {"translate": "loopback", "structured": null, "fast": null, "vision": null},
            "capabilities": {
                "stream": false,
                "json_object": true,
                "json_schema": true,
                "thinking_toggle": false,
                "effort_levels": [],
                "vision": false,
                "max_context": null
            },
            "pricing": {"input": 0.0, "output": 0.0, "cache_read": null, "currency": "USD"},
            "limits": {"rpm": null, "tpm": null, "concurrency": null, "rpd": null},
            "defaults": {
                "temperature": 0.2,
                "max_tokens": 1024,
                "thinking": false,
                "effort": "none",
                "response_format": "none"
            },
            "transport": {"timeout_ms": 60000, "max_retries": 0, "proxy_ref": null},
            "headers": {"HTTP-Referer": null, "X-Title": null},
            "runtime": null,
            "created_at": "2026-12-05T00:00:00.000Z",
            "updated_at": "2026-12-05T00:00:00.000Z"
        }))
        .expect("canonical loopback profile")
    }

    fn credential(&self) -> ProviderCredential {
        ProviderCredential::new("loopback-key".to_owned())
    }
}

fn answer(stream: &mut std::net::TcpStream) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let (header_end, length) = loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buffer[..position]).to_ascii_lowercase();
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (position + 4, length);
        }
    };
    while buffer.len() < header_end + length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = String::from_utf8_lossy(&buffer[header_end..]);
    let translations: Vec<serde_json::Value> = segment_ids(&body)
        .into_iter()
        .map(|id| json!({ "id": id, "text": format!("译文 {id}") }))
        .collect();
    let answer = json!({ "translations": translations }).to_string();
    let payload = json!({
        "content": [{ "type": "text", "text": answer }],
        "usage": { "input_tokens": 1, "output_tokens": 1 }
    })
    .to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(response.as_bytes())
}

/// The segment ids the prompt rendered as `=== <id> ===` blocks.
fn segment_ids(body: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("=== ") {
        rest = &rest[start + 4..];
        let Some(end) = rest.find(" ===") else { break };
        ids.push(rest[..end].to_owned());
        rest = &rest[end + 4..];
    }
    ids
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

fn offline_install(_: &str, _: &str, _: &CancelToken) -> Result<(), JobFailure> {
    Err(JobFailure::new(ErrorCode::ModelUnavailable, "error.model_unavailable", false))
}

fn start_missing_ocr_job(host: &JobHost, workspace: &std::path::Path) -> String {
    let picture = workspace.join("hardsub_unrecognized.mp4");
    std::fs::write(&picture, b"local grant").expect("playback file");
    let source = host
        .invoke("create_job", local_create_args(picture.to_str().unwrap()))
        .expect("local video job");
    // The result command writes the confirmed box before queuing the new job.
    let created = host.invoke("video_set_hardsub_region", json!({
        "document_id": source["document_id"],
        "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
    })).expect("reprocess with a confirmed region");
    created["id"].as_str().expect("job id").to_owned()
}

fn assert_video_released(host: &JobHost, workspace: &std::path::Path, job_id: &str) {
    assert!(!workspace.join(format!("media-{job_id}")).exists(), "leaked job media");
    let suffix = format!("-{job_id}.json");
    for entry in workspace.read_dir().expect("workspace") {
        let file = entry.unwrap().file_name();
        assert!(!file.to_string_lossy().ends_with(suffix.as_str()), "leaked {file:?}");
    }
    let error = host.invoke("video_set_hardsub_region", json!({
        "job_id": job_id,
        "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
    })).expect_err("terminal job retained its source");
    assert_eq!(error.code, ErrorCode::NotFound);
}

/// A host wired to the real engine + fixture server, or `None` without Python.
/// The returned `TempDir` keeps the data root alive for the host's lifetime.
fn open_fixture_host(
    workspace: &tempfile::TempDir,
    provider: &StubProvider,
) -> Option<(JobHost, tempfile::TempDir)> {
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
    let config = JobHostConfig::new(root.path().to_path_buf(), launch)
        .with_workspace(workspace.path())
        .with_provider_profile(provider.profile())
        .with_provider_credential(provider.credential())
        .with_cloud_enabled(true);
    let host = JobHost::open(config).expect("job host");
    Some((host, root))
}

/// A host wired to the hardsub fixtures: the same `--test-fixtures` argument
/// arms both the video probe and the hardsub frame seam, so the local
/// `hardsub_local.mp4` container probes with no text/bitmap tracks and samples
/// its frames from the fixture sidecar.
fn open_hardsub_host(
    workspace: &tempfile::TempDir,
    provider: &StubProvider,
    installer: impl Fn(&str, &str, &CancelToken) -> Result<(), JobFailure> + Send + Sync + 'static,
) -> Option<(JobHost, tempfile::TempDir)> {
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
        .with_workspace(workspace.path())
        .with_model_installer(Arc::new(installer))
        .with_provider_profile(provider.profile())
        .with_provider_credential(provider.credential())
        .with_cloud_enabled(true);
    let host = JobHost::open(config).expect("job host");
    Some((host, root))
}

fn approve_download(host: &JobHost, job_id: &str, stage: &str, model: &str) {
    let waiting = wait_terminal(host, job_id);
    assert_eq!(waiting["state"], "interrupted", "{waiting}");
    assert_eq!(waiting["stage"], stage);
    let consent = &waiting["error"]["details"]["model_download"];
    assert_eq!(consent["catalog_id"], model);
    assert_eq!(consent["decision"], "pending");
    assert_eq!(consent["generation"], waiting["generation"]);
    assert!(consent["size_bytes"].as_u64().unwrap() > 0);
    assert!(consent["source_url"].as_str().unwrap().starts_with("https://"));
    let approved = host.invoke("approve_job_model_download", json!({ "job_id": job_id }))
        .expect("approve the pending model");
    assert_eq!(approved["generation"], waiting["generation"]);
}

fn wait_terminal(host: &JobHost, job_id: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let summary = host
            .invoke("get_job", json!({ "job_id": job_id }))
            .expect("get_job");
        match summary["state"].as_str() {
            Some("succeeded" | "failed" | "cancelled" | "interrupted") => return summary,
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
    workspace.read_dir().expect("workspace").filter(|entry| {
        let name = entry.as_ref().unwrap().file_name();
        name == "media" || name.to_string_lossy().starts_with("media-")
    }).count()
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
    let stub = StubProvider::start();
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_provider_profile(stub.profile())
        .with_provider_credential(stub.credential())
        .with_cloud_enabled(true);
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
fn shutdown_interrupts_a_running_video_stage_and_reaps_the_engine() {
    let Some(python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let root = tempfile::tempdir().expect("data root");
    let started = root.path().join("started");
    let cancelled = root.path().join("cancelled");
    let script = r#"
import os, time
from pathlib import Path
from transly_engine.protocol.server import build_server

class BlockedStage:
    def dispatch(self, ctx):
        Path(os.environ['STARTED']).touch()
        if ctx.cancel.wait(15):
            Path(os.environ['CANCELLED']).touch()
        return {}

    def close(self):
        pass

build_server(BlockedStage()).run()
time.sleep(15)  # Acknowledging shutdown is not proof of process exit.
"#;
    let launch = EngineLaunch::new(python)
        .args(["-c", script])
        .cwd(repo_root().join("engine"))
        .env("STARTED", &started)
        .env("CANCELLED", &cancelled)
        .env("TRANSLY_WORKSPACE", root.path());
    let stub = StubProvider::start();
    let config = JobHostConfig::new(root.path().to_path_buf(), launch)
        .with_provider_profile(stub.profile())
        .with_provider_credential(stub.credential())
        .with_cloud_enabled(true);
    let host = JobHost::open(config).expect("job host");
    let pid = host.engine_diagnostics().pid.expect("engine pid");
    host.invoke("create_job", create_args("https://fixture.test/single_manual"))
        .expect("video job");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let running = started.exists();
    let exiting = Instant::now();
    host.shutdown();
    assert!(running, "the engine never received the stage");
    assert!(exiting.elapsed() < Duration::from_secs(6), "shutdown waited for the stage");
    assert!(cancelled.exists(), "the running stage did not receive shutdown");
    #[cfg(unix)]
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .expect("probe engine pid")
        .status
        .success();
    #[cfg(windows)]
    let alive = {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("probe engine pid");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    };
    assert!(!alive, "engine pid {pid} survived shutdown");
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

    let stub = StubProvider::start();
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), launch)
        .with_workspace(workspace.path())
        .with_provider_profile(stub.profile())
        .with_provider_credential(stub.credential())
        .with_cloud_enabled(true);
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
    let stub = StubProvider::start();
    let (host, _root) = open_fixture_host(&workspace, &stub).expect("fixture host");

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
    let stub = StubProvider::start();
    let (host, _root) = open_fixture_host(&workspace, &stub).expect("fixture host");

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
fn a_failed_video_job_resume_without_a_ref_fails_fast_and_keeps_state() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let stub = StubProvider::start();
    let (host, _root) = open_fixture_host(&workspace, &stub).expect("fixture host");

    let created = host
        .invoke("create_job", create_args("https://fixture.test/region_restricted"))
        .expect("video job");
    let job_id = created["id"].as_str().expect("job id").to_owned();

    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "failed", "region job: {summary}");
    let attempt = summary["attempt"].as_u64().expect("attempt");
    let generation = summary["generation"].as_u64().expect("generation");

    // Cleanup dropped the transient video ref, so a stage retry can never
    // resume: the command refuses before mutating the job or queueing it.
    let resume = host
        .invoke("resume_job", json!({ "job_id": job_id }))
        .expect_err("resume without a transient ref");
    assert_eq!(resume.code, ErrorCode::SourceUnavailable);
    assert_eq!(resume.message_key.as_str(), "job.source_reacquire_required");

    let after = host
        .invoke("get_job", json!({ "job_id": job_id }))
        .expect("get_job");
    assert_eq!(after["state"], "failed", "resume mutated the job: {after}");
    assert_eq!(after["attempt"].as_u64().expect("attempt"), attempt);
    assert_eq!(after["generation"].as_u64().expect("generation"), generation);

    let _ = host.shutdown();
}

#[test]
fn an_auto_multi_language_job_waits_then_cancels() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    if std::env::var_os("TRANSLY_MODEL_ASSETS").is_none() {
        // The VAD stage needs the Silero weights. Without them the engine
        // classifies MODEL_UNAVAILABLE and the Job never reaches the language
        // wait, so this behaviour is unverified rather than passed.
        eprintln!("skip: no TRANSLY_MODEL_ASSETS (Silero VAD weights)");
        return;
    }
    let workspace = tempfile::tempdir().expect("workspace");
    let stub = StubProvider::start();
    let (host, _root) = open_fixture_host(&workspace, &stub).expect("fixture host");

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
    let stub = StubProvider::start();
    let (host, _root) = open_hardsub_host(&workspace, &stub, offline_install).expect("hardsub host");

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
    let stub = StubProvider::start();
    let (host, _root) = open_hardsub_host(&workspace, &stub, offline_install).expect("hardsub host");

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
    // the in-memory video ref and the granted workspace. Job creation still needs
    // a selected provider, so the loopback stub is the profile.
    let stub = StubProvider::start();
    let root = tempfile::tempdir().expect("data root");
    let workspace = tempfile::tempdir().expect("workspace");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .without_worker()
        .with_workspace(workspace.path())
        .with_provider_profile(stub.profile())
        .with_provider_credential(stub.credential())
        .with_cloud_enabled(true);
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

    let picture = workspace.path().join("cached.mp4");
    std::fs::write(&picture, b"local grant").expect("playback file");
    let playable = host.invoke("create_job", local_create_args(picture.to_str().unwrap()))
        .expect("playable video");
    let rerun = host.invoke("video_set_hardsub_region", json!({
        "document_id": playable["document_id"],
        "region": parsed,
    })).expect("reprocess the displayed video");
    assert_ne!(rerun["id"], playable["id"]);
    let replay_id = rerun["id"].as_str().expect("new job");
    let saved = std::fs::read(workspace.path().join(format!("region-{replay_id}.json")))
        .expect("confirmation belongs to the new job");
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&saved).unwrap(), parsed);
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

    let link = host
        .invoke("create_job", create_args("https://fixture.test/no_subtitle"))
        .expect("link video job");
    let link_id = link["id"].as_str().expect("link job id").to_owned();
    let accepted = host
        .invoke(
            "video_set_hardsub_region",
            json!({
                "job_id": link_id,
                "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
            }),
        )
        .expect("link region accepted");
    assert_eq!(accepted["job_id"], link_id);
    assert!(workspace.path().join(format!("region-{link_id}.json")).is_file());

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
fn stopping_or_deleting_pending_consent_releases_the_video_without_installing() {
    let workspace = tempfile::tempdir().expect("workspace");
    let stub = StubProvider::start();
    let Some((host, _root)) = open_hardsub_host(&workspace, &stub, |_, _, _| {
        panic!("deferred download must not run")
    }) else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    for command in ["cancel_job", "delete_job"] {
        let job_id = start_missing_ocr_job(&host, workspace.path());
        let pending = wait_terminal(&host, &job_id);
        assert_eq!(pending["state"], "interrupted", "{pending}");
        let args = json!({ "job_id": job_id });
        let blocked = host.invoke("resume_job", args.clone()).unwrap_err();
        assert_eq!(blocked.code, ErrorCode::RevisionConflict);
        host.invoke(command, args.clone()).expect("stop pending job");
        let stopped = wait_terminal(&host, &job_id);
        assert_eq!(stopped["state"], "cancelled");
        assert!(stopped["error"].is_null());
        assert!(host.invoke("approve_job_model_download", args).is_err());
        assert_video_released(&host, workspace.path(), &job_id);
    }
    host.shutdown();
}

#[test]
fn a_local_video_with_missing_ocr_weights_is_a_model_unavailable_pause() {
    let Some(_python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let stub = StubProvider::start();
    let (host, _root) = open_hardsub_host(&workspace, &stub, offline_install).expect("hardsub host");
    let job_id = start_missing_ocr_job(&host, workspace.path());
    approve_download(&host, &job_id, "ocr_hardsub", "rapidocr-ppocrv5-onnx");

    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "failed", "no-weights job: {summary}");
    assert_eq!(
        summary["error"]["code"], "MODEL_UNAVAILABLE",
        "missing OCR weights is a classified pause, not an empty success: {summary}"
    );
    assert_eq!(summary["error"]["stage"], "ocr_hardsub");
    assert_eq!(summary["error"]["details"]["component"], "rapidocr-ppocrv5-onnx");
    assert_video_released(&host, workspace.path(), &job_id);
    let _ = host.shutdown();
}

#[test]
fn video_keeps_the_source_and_region_through_ocr_retry_then_cleans_up_on_cancel() {
    let workspace = tempfile::tempdir().expect("workspace");
    let stub = StubProvider::start();
    let (requests, installs) = mpsc::channel();
    let Some((host, _root)) = open_hardsub_host(&workspace, &stub, move |model, intent, _| {
        let (respond, response) = mpsc::channel();
        requests.send((model.to_owned(), intent.to_owned(), respond)).unwrap();
        response.recv_timeout(Duration::from_secs(30)).expect("install response")
    }) else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let job_id = start_missing_ocr_job(&host, workspace.path());
    approve_download(&host, &job_id, "ocr_hardsub", "rapidocr-ppocrv5-onnx");
    // The fixture stays unrecognized after a successful install. A second request
    // proves the worker reached OCR again, rather than losing the source or box.
    for attempt in 1..=2 {
        let (model, intent, respond) = installs.recv_timeout(Duration::from_secs(30)).expect("OCR install");
        assert_eq!(model, "rapidocr-ppocrv5-onnx");
        assert_eq!(intent, format!("job:{job_id}:1:{model}"));
        for stage in ["region", "detect_region", "sample_frames"] {
            assert!(workspace.path().join(format!("{stage}-{job_id}.json")).is_file(), "{stage}");
        }
        host.invoke("video_set_hardsub_region", json!({
            "job_id": job_id,
            "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
        })).expect("the active job still owns the source");
        if attempt == 2 {
            host.invoke("cancel_job", json!({ "job_id": job_id })).expect("cancel during install");
        }
        respond.send(Ok(())).unwrap();
    }
    let summary = wait_terminal(&host, &job_id);
    assert_eq!(summary["state"], "cancelled", "late install completion: {summary}");
    assert_video_released(&host, workspace.path(), &job_id);
    let _ = host.shutdown();
}

#[test]
fn video_retries_only_vad_with_the_same_source_and_audio_after_install() {
    let Some(python) = resolve_python() else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace");
    let root = tempfile::tempdir().expect("data root");
    let entry = root.path().join("missing_vad.py");
    std::fs::write(&entry, r#"
from pathlib import Path
from transly_engine.asr.fixtures import configure_test_fixtures
from transly_engine.pipelines.dispatch import PipelineDispatcher
from transly_engine.pipelines.registry import load_builtin_registry
from transly_engine.protocol.server import main
from transly_engine.video.fixtures import test_fixtures_dir

root = Path(__file__).parent

class VideoTrace(PipelineDispatcher):
    def dispatch(self, ctx):
        with (root / ctx.job_id).open('a') as trace:
            print(ctx.stage, file=trace)
        if ctx.stage in ('vad', 'transcribe'):
            assert ctx.generation == 1 and ctx.input_refs[0]['url'] == 'https://fixture.test/no_subtitle'
            # Use real model lookup until the installer enables the ASR fixtures.
            configure_test_fixtures(test_fixtures_dir() if (root / 'installed').exists() else None)
        return super().dispatch(ctx)

raise SystemExit(main(dispatcher=VideoTrace(load_builtin_registry())))
"#).expect("VAD fixture");
    let engine = repo_root().join("engine");
    let fixtures = repo_root().join("tests/fixtures/video");
    let launch = EngineLaunch::new(python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine)
        .env("TRANSLY_MODEL_ASSETS", root.path().join("models"))
        .env("TRANSLY_WORKSPACE", workspace.path())
        .resource(&entry)
        .arg("--test-fixtures")
        .arg(&fixtures)
        .resource(&fixtures);
    let stub = StubProvider::start();
    let (requests, installs) = mpsc::channel();
    let config = JobHostConfig::new(root.path(), launch)
        .with_workspace(workspace.path())
        .with_provider_profile(stub.profile())
        .with_provider_credential(stub.credential())
        .with_cloud_enabled(true)
        .with_model_installer(Arc::new(move |model, intent, _| {
            let (respond, response) = mpsc::channel();
            requests.send((model.to_owned(), intent.to_owned(), respond)).unwrap();
            response.recv_timeout(Duration::from_secs(30)).expect("install response")
        }));
    let host = JobHost::open(config).expect("video host");
    let created = host.invoke("create_job", create_args("https://fixture.test/no_subtitle"))
        .expect("video job");
    let job_id = created["id"].as_str().expect("job id");
    let pending = wait_terminal(&host, job_id);
    assert_eq!(pending["state"], "interrupted", "{pending}");
    assert_eq!(pending["error"]["code"], "DEPENDENCY_MISSING");
    assert_eq!(pending["error"]["stage"], "vad");
    assert_eq!(pending["error"]["details"]["component"], "silero-vad-onnx");
    assert!(installs.try_recv().is_err(), "installer ran before consent");
    let audio = workspace.path().join(format!("media-{job_id}/no_subtitle.wav"));
    let original = std::fs::read(&audio).expect("retained audio");
    assert!(!original.is_empty());
    let other = host.invoke("create_job", create_args("https://fixture.test/region_restricted"))
        .expect("another video can use the worker");
    let other = wait_terminal(&host, other["id"].as_str().unwrap());
    assert_eq!(other["state"], "failed", "{other}");
    assert_eq!(other["error"]["domain_code"], "VL_REGION_RESTRICTED");
    assert_eq!(std::fs::read(&audio).unwrap(), original);
    let shared = workspace.path().join("media");
    std::fs::create_dir_all(&shared).unwrap();
    let unrelated = shared.join("other.wav");
    std::fs::write(&unrelated, b"another job").unwrap();
    approve_download(&host, job_id, "vad", "silero-vad-onnx");
    let (model, intent, respond) = installs.recv_timeout(Duration::from_secs(30)).expect("VAD install");
    assert_eq!(model, "silero-vad-onnx");
    assert_eq!(intent, format!("job:{job_id}:1:{model}"));
    respond.send(Err(JobFailure::new(ErrorCode::ModelUnavailable, "error.model_unavailable", true)
        .model_install_error(transly_core::ModelInstallError {
            code: "PAUSED".to_owned(), retryable: true, message_key: "model.error.paused".to_owned(),
            action_ids: vec!["model.resume".to_owned()], diagnostic_id: Some("fixture".to_owned()),
            dependency: None,
        }))).unwrap();
    let paused = wait_terminal(&host, job_id);
    assert_eq!(paused["state"], "interrupted", "{paused}");
    assert_eq!(paused["error"]["details"]["model_install_error"]["code"], "PAUSED");
    assert_eq!(paused["stage"], "vad");
    assert_eq!(paused["error"]["details"]["model_download"]["decision"], "approved");
    assert_eq!(std::fs::read(&audio).unwrap(), original);
    let resumed = host.invoke("resume_job", json!({ "job_id": job_id })).expect("continue install");
    assert_eq!(resumed["generation"], pending["generation"]);
    let (_, retry_intent, respond) = installs.recv_timeout(Duration::from_secs(30)).expect("resumed VAD install");
    assert_eq!(retry_intent, intent);
    host.invoke("video_set_hardsub_region", json!({
        "job_id": job_id,
        "region": { "x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95 },
    })).expect("the active job still owns the source");
    assert_eq!(std::fs::read(&audio).unwrap(), original);
    std::fs::write(root.path().join("installed"), model).expect("enable ASR fixtures");
    respond.send(Ok(())).unwrap();
    let summary = wait_terminal(&host, job_id);
    assert_eq!(summary["state"], "succeeded", "{summary}");
    assert_eq!(summary["generation"], pending["generation"]);
    let page = host.invoke("list_segments", json!({
        "document_id": created["document_id"], "limit": 10,
    })).expect("transcribed segments");
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let trace = std::fs::read_to_string(root.path().join(job_id)).unwrap();
    // Pending, approved, resumed after PAUSED, then retried with the install.
    let mut stages = trace.lines().skip_while(|stage| *stage != "vad");
    assert!(stages.by_ref().eq(["vad", "vad", "vad", "vad", "transcribe", "cleanup"]), "{trace}");
    assert_video_released(&host, workspace.path(), job_id);
    assert_eq!(std::fs::read(unrelated).unwrap(), b"another job");
    let _ = host.shutdown();
}
