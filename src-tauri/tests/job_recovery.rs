use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig, JobHostEvent, StageCall, StageDispatch, StageFailure};
use transly_app::PipelineDispatcher;
use transly_core::{
    ErrorCode, JobState, JobSummary, Stage, TerminalOutcome, TranslateOutput, TranslateOutputSegment,
    UnitOutput,
};
use transly_runtime::engine::EngineLaunch;
use transly_store::Database;

// Run with engine/.venv or TRANSLY_TEST_PYTHON set to the engine interpreter:
// cargo test --locked -p transly-app --test job_recovery persisted_cancel_wins -- --nocapture
#[test]
fn persisted_cancel_wins_over_a_completed_translation() {
    const TIMEOUT: Duration = Duration::from_secs(30);

    struct HoldTranslation(mpsc::Sender<mpsc::Sender<()>>);

    impl StageDispatch for HoldTranslation {
        fn dispatch(&self, call: StageCall<'_>) -> Result<UnitOutput, StageFailure> {
            if call.stage != Stage::Translate {
                return PipelineDispatcher::builtin().dispatch(call);
            }
            let request = call.translation.expect("translation request").request;
            let segments = request.segments.iter().map(|segment| TranslateOutputSegment {
                segment_id: segment.segment_id.clone(),
                text: "你好".to_owned(),
            }).collect();
            // The provider has succeeded, but the worker cannot commit its output yet.
            let (release, resume) = mpsc::channel();
            self.0.send(release).unwrap();
            resume.recv_timeout(TIMEOUT).expect("release translation");
            Ok(UnitOutput::Translate(TranslateOutput { segments }))
        }
    }

    let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("engine");
    let python = std::env::var_os("TRANSLY_TEST_PYTHON").map(PathBuf::from).or_else(|| {
        let venv = engine.join(".venv/bin/python");
        venv.is_file().then_some(venv)
    });
    let Some(python) = python else {
        eprintln!("skip: no engine Python (TRANSLY_TEST_PYTHON or engine/.venv/bin/python)");
        return;
    };
    let entry = engine.join("entry.py");
    let launch = EngineLaunch::new(python)
        .arg(&entry)
        .cwd(&engine)
        .env("PYTHONPATH", &engine)
        .resource(&entry);
    let root = tempfile::tempdir().unwrap();
    let (ready, completed) = mpsc::channel();
    let host = JobHost::open(
        JobHostConfig::new(root.path(), launch)
            .with_cloud_enabled(true)
            .with_dispatcher(Arc::new(HoldTranslation(ready))),
    ).unwrap();
    let db = Database::open(root.path()).unwrap();
    let created = host.invoke("create_text_job", json!({
        "client_request_id": uuid::Uuid::now_v7().to_string(),
        "text": "Hello.", "source_lang": "en", "options": { "target_lang": "zh-Hans" }
    })).unwrap();
    let job: JobSummary = serde_json::from_value(created).unwrap();
    let release = completed.recv_timeout(TIMEOUT).expect("translation ready to commit");
    let events = host.subscribe();
    host.invoke("cancel_job", json!({ "job_id": job.id })).unwrap();
    let cancelling = db.get_job_entity(&job.id).unwrap();
    assert_eq!(cancelling.state, JobState::Cancelling);
    assert_eq!(cancelling.stage, Stage::Translate);
    assert_eq!(cancelling.generation, job.generation);
    assert!(cancelling.cancel_requested);

    release.send(()).unwrap();
    let terminal = loop {
        if let JobHostEvent::Job(event) = events.recv_timeout(TIMEOUT).expect("terminal job event") {
            if event.job_id == job.id && event.state.is_terminal() {
                break event;
            }
        }
    };
    host.shutdown();
    let finished = db.get_job_entity(&job.id).unwrap();
    assert_eq!(finished.state, JobState::Cancelled, "{:?}", finished.error);
    assert_eq!(finished.terminal_outcome, Some(TerminalOutcome::Cancelled));
    assert!(finished.cancel_requested);
    assert!(finished.error.is_none());
    assert_eq!(finished.generation, job.generation);
    assert!(finished.event_seq > cancelling.event_seq);
    assert_eq!(terminal.state, finished.state);
    assert_eq!(terminal.event_seq, finished.event_seq);
    let page = db.list_segments(job.document_id.as_ref().unwrap(), None, 10, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].selected_translation.is_none());
    let count: i64 = db.read(|conn| {
        Ok(conn.query_row("SELECT COUNT(*) FROM translation WHERE job_id = ?1", [job.id.as_str()], |row| row.get(0))?)
    }).unwrap();
    assert_eq!(count, 0, "late translation was committed");
}

#[test]
fn restarting_twice_interrupts_only_queued_jobs_that_lost_their_input() {
    let root = tempfile::tempdir().unwrap();
    let open = || {
        JobHost::open_hermetic(
            JobHostConfig::new(root.path(), EngineLaunch::new("python3"))
                .with_cloud_enabled(true)
                .without_worker(),
        )
        .unwrap()
    };
    let (web, video, text) = {
        let host = open();
        let create = |command, args| {
            let job: JobSummary = serde_json::from_value(host.invoke(command, args).unwrap()).unwrap();
            assert_eq!(job.state, JobState::Queued);
            job
        };
        let web = create(
            "create_web_job",
            json!({
                "client_request_id": uuid::Uuid::now_v7().to_string(),
                "url": "https://example.com/article?section=2"
            }),
        );
        let video = create(
            "create_job",
            json!({
                "client_request_id": uuid::Uuid::now_v7().to_string(),
                "pipeline": "video_link",
                "input_ref": {
                    "type": "video", "url": "https://example.com/video.mp4",
                    "browser": "none", "profile_ref": "fixture", "media_path": null
                }
            }),
        );
        let text = create(
            "create_text_job",
            json!({
                "client_request_id": uuid::Uuid::now_v7().to_string(),
                "text": "hello", "source_lang": "en", "options": {}
            }),
        );
        (web, video, text)
    };

    for _ in 0..2 {
        let host = open();
        let db = Database::open(root.path()).unwrap();
        assert_eq!(db.get_job(&text.id).unwrap(), text);
        for original in [&web, &video] {
            let recovered = db.get_job_entity(&original.id).unwrap();
            assert_eq!(recovered.state, JobState::Interrupted);
            assert!(!recovered.cancel_requested);
            assert!(recovered.error.is_none());
            assert_eq!(recovered.event_seq, original.event_seq + 1);
            assert_eq!(recovered.generation, original.generation);
            assert_eq!(recovered.stage, original.stage);
            let error = host
                .invoke("resume_job", json!({ "job_id": original.id }))
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::SourceUnavailable);
            assert_eq!(error.message_key.as_str(), "job.source_reacquire_required");
            let approval = host
                .invoke("approve_job_model_download", json!({ "job_id": original.id }))
                .unwrap_err();
            assert_eq!(approval.code, ErrorCode::SourceUnavailable);
        }
    }
}

#[test]
fn lost_video_input_invalidates_pending_consent_on_restart() {
    let root = tempfile::tempdir().unwrap();
    let open = || JobHost::open_hermetic(
        JobHostConfig::new(root.path(), EngineLaunch::new("python3"))
            .with_cloud_enabled(true)
            .without_worker(),
    ).unwrap();
    let host = open();
    let created = host.invoke("create_job", json!({
        "client_request_id": uuid::Uuid::now_v7().to_string(),
        "pipeline": "video_link",
        "input_ref": {
            "type": "video", "url": "https://example.com/video.mp4",
            "browser": "none", "profile_ref": "fixture", "media_path": null
        }
    })).unwrap();
    let id = serde_json::from_value(created["id"].clone()).unwrap();
    let db = Database::open(root.path()).unwrap();
    let mut job = db.get_job_entity(&id).unwrap();
    job.state = JobState::Interrupted;
    job.stage = transly_core::Stage::Vad;
    job.checkpoint.stage = job.stage;
    job.error = Some(serde_json::from_value(json!({
        "code": "DEPENDENCY_MISSING", "domain": null, "domain_code": null,
        "stage": "vad", "retryable": false, "message_key": "stage.dependency_missing",
        "details": {
            "segment_id": null, "asset_id": null, "component": "silero-vad-onnx",
            "model_download": {
                "catalog_id": "silero-vad-onnx", "generation": job.generation,
                "size_bytes": 123, "source_url": "https://example.com/weights",
                "license": null, "decision": "pending"
            }
        }
    })).unwrap());
    job.event_seq += 1;
    let generation = job.generation;
    db.update_job(job, generation).unwrap();
    drop(db);
    host.shutdown();
    let host = open();
    let args = json!({ "job_id": id });
    let recovered = host.invoke("get_job", args.clone()).unwrap();
    assert_eq!(recovered["state"], "interrupted");
    assert_eq!(recovered["stage"], "vad");
    assert!(recovered["error"].is_null());
    let error = host.invoke("approve_job_model_download", args).unwrap_err();
    assert_eq!(error.code, ErrorCode::SourceUnavailable);
    host.shutdown();
}
