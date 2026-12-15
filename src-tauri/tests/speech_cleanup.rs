//! T20 speech cleanup acceptance: an in-flight recording is discarded on exit,
//! and a crash-restarted cancelling Job does not leak its `job_temp` WAV.
//!
//! These tests drive the frozen command path (`desktop_start_capture`,
//! `desktop_stop_capture`, `cancel_job`) over a hermetic host with a
//! [`FakePlatform`], then inspect the store and the filesystem for the exact
//! leak each fix closes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_capture::{AudioSource, FakePlatform};
use transly_core::{Id, JobState};
use transly_runtime::engine::EngineLaunch;
use transly_store::Database;

fn engine_launch() -> EngineLaunch {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    EngineLaunch::new("python3").cwd(root.join("engine"))
}

fn host(root: &Path, platform: Arc<FakePlatform>, worker: bool) -> UiHost {
    let mut config = JobHostConfig::new(root.to_path_buf(), engine_launch())
        .with_capture(platform);
    if !worker {
        config = config.without_worker();
    }
    UiHost::new(Some(JobHost::open_hermetic(config).expect("hermetic host")))
}

fn recording_wav_path(capture_id: &str) -> PathBuf {
    std::env::temp_dir().join(format!("transly-recording-{capture_id}.wav"))
}

fn start_microphone(host: &UiHost) -> String {
    let started = invoke_checked(
        host,
        "desktop_start_capture",
        Some(json!({ "kind": "microphone", "options": { "device_id": null } })),
    )
    .expect("desktop_start_capture");
    started["capture_id"]
        .as_str()
        .expect("capture_id")
        .to_owned()
}

fn job_temp_asset_count(root: &Path, job_id: &str) -> i64 {
    let database = Database::open(root).expect("open store");
    database
        .read(move |connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM asset WHERE job_id = ?1 AND retention = 'job_temp'",
                    [job_id],
                    |row| row.get(0),
                )
                .map_err(transly_store::StoreError::from)
        })
        .expect("count job_temp assets")
}

fn job_state(root: &Path, job_id: &str) -> String {
    let database = Database::open(root).expect("open store");
    database
        .read(move |connection| {
            connection
                .query_row(
                    "SELECT state FROM job WHERE id = ?1",
                    [job_id],
                    |row| row.get(0),
                )
                .map_err(transly_store::StoreError::from)
        })
        .expect("read job state")
}

fn row_count(root: &Path, table: &'static str, id: &str) -> i64 {
    let database = Database::open(root).expect("open store");
    database
        .read(move |connection| {
            let sql = format!("SELECT COUNT(*) FROM {table} WHERE id = ?1");
            connection
                .query_row(&sql, [id], |row| row.get(0))
                .map_err(transly_store::StoreError::from)
        })
        .expect("count rows")
}

#[test]
fn exit_while_recording_deletes_the_temp_wav() {
    let platform = Arc::new(
        FakePlatform::new().with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]]),
    );
    let root = tempfile::tempdir().expect("data root");
    let host = host(root.path(), platform, true);

    let capture_id = start_microphone(&host);
    let wav = recording_wav_path(&capture_id);
    assert!(
        wav.exists(),
        "temp WAV should exist while recording: {}",
        wav.display()
    );

    // Closing the window (exit) stops the in-flight recording and removes the
    // unsaved temp WAV instead of leaking it into $TMPDIR.
    host.shutdown();
    assert!(
        !wav.exists(),
        "temp WAV leaked after exit: {}",
        wav.display()
    );
}

#[test]
fn exit_after_stop_without_save_purges_the_speech_rows() {
    let platform = Arc::new(
        FakePlatform::new().with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]]),
    );
    let root = tempfile::tempdir().expect("data root");
    let data_root = root.path().to_path_buf();
    let host = host(&data_root, platform, false);

    let capture_id = start_microphone(&host);
    let stopped = invoke_checked(
        &host,
        "desktop_stop_capture",
        Some(json!({ "capture_id": capture_id })),
    )
    .expect("desktop_stop_capture");
    let job_id = stopped["job_id"].as_str().expect("job_id").to_owned();
    let document_id = stopped["document_id"]
        .as_str()
        .expect("document_id")
        .to_owned();
    let asset_id = stopped["asset_id"].as_str().expect("asset_id").to_owned();

    // Stop registers the Document, Job and job_temp Asset.
    assert_eq!(row_count(&data_root, "document", &document_id), 1);
    assert_eq!(row_count(&data_root, "job", &job_id), 1);
    assert_eq!(row_count(&data_root, "asset", &asset_id), 1);

    // Exit without `retain_recording`: the unsaved recording leaves no
    // Document, Job or audio Asset behind.
    host.shutdown();
    assert_eq!(row_count(&data_root, "document", &document_id), 0);
    assert_eq!(row_count(&data_root, "job", &job_id), 0);
    assert_eq!(row_count(&data_root, "asset", &asset_id), 0);
}

#[test]
fn crash_restart_interrupts_running_work_and_cleans_only_the_cancelling_job() {
    let root = tempfile::tempdir().expect("data root");
    let data_root = root.path().to_path_buf();

    // First process: record + stop to enqueue a `job_temp` Asset, cancel the
    // queued Job so it is `cancelling`, then crash by dropping the host without
    // a shutdown.
    let (job_id, wav, running_id) = {
        let platform = Arc::new(
            FakePlatform::new()
                .with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]]),
        );
        let host = host(&data_root, platform, false);

        let capture_id = start_microphone(&host);
        let stopped = invoke_checked(
            &host,
            "desktop_stop_capture",
            Some(json!({ "capture_id": capture_id })),
        )
        .expect("desktop_stop_capture");
        let job_id = stopped["job_id"].as_str().expect("job_id").to_owned();
        let wav = data_root.join(format!("cache/jobs/{job_id}/1/recording.wav"));

        // A queued speech Job with its `job_temp` WAV exists after stop.
        assert_eq!(job_temp_asset_count(&data_root, &job_id), 1);
        assert!(wav.exists(), "job_temp WAV should exist: {}", wav.display());

        // Cancel the queued Job so it is `cancelling` before the crash.
        invoke_checked(&host, "cancel_job", Some(json!({ "job_id": job_id })))
            .expect("cancel_job");
        assert_eq!(job_state(&data_root, &job_id), "cancelling");

        let capture_id = start_microphone(&host);
        let stopped = invoke_checked(
            &host,
            "desktop_stop_capture",
            Some(json!({ "capture_id": capture_id })),
        )
        .expect("second recording");
        let running_id: Id = serde_json::from_value(stopped["job_id"].clone()).unwrap();
        let db = Database::open(&data_root).unwrap();
        let mut running = db.get_job_entity(&running_id).unwrap();
        running.state = JobState::Running;
        let generation = running.generation;
        db.update_job(running, generation).unwrap();

        // Crash: `host` is dropped here without `shutdown()`, leaving the
        // cancelling Job and its `job_temp` Asset behind.
        (job_id, wav, running_id)
    };

    // The crash left the row and the WAV behind, exactly the leak under test.
    assert_eq!(job_temp_asset_count(&data_root, &job_id), 1);
    assert!(wav.exists(), "leaked WAV should survive before restart");

    // Reopening runs `interrupt_stale`, which finishes the cancellation and
    // deletes the unsaved `job_temp` Asset (row and file).
    for _ in 0..2 {
        let reopened = host(&data_root, Arc::new(FakePlatform::new()), false);
        let args = json!({ "job_id": running_id });
        let summary = invoke_checked(&reopened, "get_job", Some(args)).unwrap();
        assert_eq!(summary["state"], "interrupted");
        let db = Database::open(&data_root).unwrap();
        let running = db.get_job_entity(&running_id).unwrap();
        assert!(!running.cancel_requested);
        assert!(running.finished_at.is_none());
        assert!(running.terminal_outcome.is_none());
        assert_eq!(job_temp_asset_count(&data_root, running_id.as_str()), 1);
    }

    assert_eq!(job_state(&data_root, &job_id), "cancelled");
    assert_eq!(job_temp_asset_count(&data_root, &job_id), 0);
    assert!(
        !wav.exists(),
        "job_temp WAV leaked after crash restart: {}",
        wav.display()
    );
}
