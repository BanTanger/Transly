use serde_json::json;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_core::{ErrorCode, JobState, JobSummary};
use transly_runtime::engine::EngineLaunch;
use transly_store::Database;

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
