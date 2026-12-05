// Real recording command surface from `docs/implementation.md` T20.
//
// Every assertion drives the frozen command path (`desktop_start_capture`,
// `desktop_stop_capture`, `retain_recording`) through `JobHost::invoke`; the
// scenario never calls the audio platform directly. The capture seam is the
// same [`transly_capture::FakePlatform`] the shipped app swaps for the OS
// platform, so the source routing, permission stickiness and stop-to-enqueue
// are exercised end to end while the real device read stays NOT VERIFIED.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_capture::{AudioDevice, AudioSource, Capability, FakePlatform, PermissionStatus};
use transly_core::{ApiError, ErrorCode, Id};
use transly_runtime::engine::EngineLaunch;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario speech [--interactive] [--model-assets <dir>]
           [--evidence <dir>] [--data-root <dir>]

Real recording command surface. Without --interactive the scenario runs the
hermetic host over a `FakePlatform` with a scripted microphone and a denied
system-audio capability, driving only the frozen commands. --interactive runs
the real product platform, which must classify audio as unsupported rather than
fabricate frames (real devices are NOT VERIFIED). --model-assets is accepted
for the frozen command line but only matters to the real-ASR path owned by
T33/T21. --evidence names a directory to write `host.json`.";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "speech",
        description: "recording command surface: source routing, stop-to-enqueue, retain",
        run,
    }]
}

#[derive(Default)]
struct Config {
    interactive: bool,
    model_assets: Option<PathBuf>,
    evidence: Option<PathBuf>,
    data_root: Option<PathBuf>,
}

fn wants_help(arguments: &[String]) -> bool {
    arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
}

fn run(arguments: &[String]) -> Result<(), String> {
    if wants_help(arguments) {
        eprintln!("{USAGE}");
        return Ok(());
    }
    let config = parse(arguments)?;
    execute(&config)
}

fn parse(arguments: &[String]) -> Result<Config, String> {
    let mut config = Config::default();
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--interactive" => {
                config.interactive = true;
                index += 1;
            }
            "--model-assets" => {
                let value = value_of(arguments, index)?;
                set_once(&mut config.model_assets, PathBuf::from(value), "--model-assets")?;
                index += 2;
            }
            "--evidence" => {
                let value = value_of(arguments, index)?;
                set_once(&mut config.evidence, PathBuf::from(value), "--evidence")?;
                index += 2;
            }
            "--data-root" => {
                let value = value_of(arguments, index)?;
                set_once(&mut config.data_root, PathBuf::from(value), "--data-root")?;
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(config)
}

fn value_of(arguments: &[String], index: usize) -> Result<String, String> {
    arguments
        .get(index + 1)
        .cloned()
        .ok_or_else(|| format!("{} requires a value", arguments[index]))
}

fn set_once(slot: &mut Option<PathBuf>, value: PathBuf, flag: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        Err(format!("{flag} was given twice"))
    } else {
        Ok(())
    }
}

/// The host under test, plus the capture seam so the scenario can assert the
/// exact sources the command path asked the platform to start.
struct Host {
    inner: JobHost,
    platform: Arc<FakePlatform>,
}

impl Host {
    fn open(root: &Path, platform: Arc<FakePlatform>) -> Result<Self, String> {
        let config = JobHostConfig::new(
            root.to_path_buf(),
            EngineLaunch::new("transly-driver-engine-unused"),
        )
        .with_capture(platform.clone())
        .without_worker();
        let inner = JobHost::open_hermetic(config)
            .map_err(|error| format!("open hermetic host: {error:?}"))?;
        Ok(Self { inner, platform })
    }

    fn invoke(&self, command: &str, arguments: Value) -> Result<Value, ApiError> {
        self.inner.invoke(command, arguments)
    }

    fn call(&self, command: &str, arguments: Value) -> Result<Value, String> {
        self.invoke(command, arguments)
            .map_err(|error| format!("{command} failed: {}", describe(&error)))
    }

    /// The sources `start_capture` was asked to capture, in order. This is the
    /// proof that capture only begins on the user's command, for the requested
    /// source only.
    fn started_sources(&self) -> Vec<(AudioSource, Option<String>)> {
        self.platform.audio_started.lock().unwrap().clone()
    }

    fn shutdown(self) {
        self.inner.shutdown();
    }
}

fn describe(error: &ApiError) -> String {
    serde_json::to_string(error).unwrap_or_else(|_| format!("{:?}", error.code))
}

/// One `desktop_start_capture` projection.
#[derive(serde::Deserialize)]
struct StartResult {
    capture_id: String,
    #[serde(default)]
    state: String,
}

/// One `desktop_stop_capture` projection.
#[derive(serde::Deserialize)]
struct StopResult {
    capture_id: String,
    job_id: Id,
    document_id: Id,
    asset_id: Id,
    duration_ms: u64,
    byte_size: u64,
    outcome: String,
}

/// One `retain_recording` projection.
#[derive(serde::Deserialize)]
struct RetainResult {
    #[serde(default)]
    retention: String,
}

fn start(host: &Host, source: &str, device_id: Option<&str>) -> Result<StartResult, String> {
    let value = host.call(
        "desktop_start_capture",
        json!({
            "kind": source,
            "options": { "device_id": device_id },
        }),
    )?;
    serde_json::from_value(value).map_err(|error| format!("start: {error}"))
}

fn stop(host: &Host, capture_id: &str) -> Result<StopResult, String> {
    let value = host.call(
        "desktop_stop_capture",
        json!({ "capture_id": capture_id }),
    )?;
    serde_json::from_value(value).map_err(|error| format!("stop: {error}"))
}

fn retain(host: &Host, asset_id: &Id) -> Result<RetainResult, String> {
    let value = host.call("retain_recording", json!({ "asset_id": asset_id.as_str() }))?;
    serde_json::from_value(value).map_err(|error| format!("retain: {error}"))
}

/// Read-only store snapshot used to prove no Document/Job/Segment exists before
/// stop and exactly one job_temp Asset exists after.
fn snapshot(root: &Path) -> Result<Snapshot, String> {
    let database = transly_store::Database::open(root)
        .map_err(|error| format!("open store for snapshot: {error:?}"))?;
    let count = |table: &'static str| -> Result<i64, String> {
        database
            .read(move |connection| {
                let sql = format!("SELECT COUNT(*) FROM {table}");
                connection
                    .query_row(&sql, [], |row| row.get(0))
                    .map_err(transly_store::StoreError::from)
            })
            .map_err(|error| format!("count {table}: {error:?}"))
    };
    let documents = count("document")?;
    let jobs = count("job")?;
    let segments = count("segment")?;
    let assets = count("asset")?;
    let queued_jobs = database
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM job WHERE state = 'queued'",
                    [],
                    |row| row.get(0),
                )
                .map_err(transly_store::StoreError::from)
        })
        .map_err(|error| format!("count queued jobs: {error:?}"))?;
    let job_temp_assets = database
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM asset WHERE retention = 'job_temp'",
                    [],
                    |row| row.get(0),
                )
                .map_err(transly_store::StoreError::from)
        })
        .map_err(|error| format!("count job_temp assets: {error:?}"))?;
    drop(database);
    Ok(Snapshot {
        documents,
        jobs,
        segments,
        assets,
        queued_jobs,
        job_temp_assets,
    })
}

#[derive(Debug, Default, serde::Serialize)]
struct Snapshot {
    documents: i64,
    jobs: i64,
    segments: i64,
    assets: i64,
    queued_jobs: i64,
    job_temp_assets: i64,
}

impl Snapshot {
    fn check(
        &self,
        documents: i64,
        jobs: i64,
        segments: i64,
        assets: i64,
        what: &str,
    ) -> Result<(), String> {
        if self.documents != documents
            || self.jobs != jobs
            || self.segments != segments
            || self.assets != assets
        {
            return Err(format!(
                "{what}: expected {documents} documents, {jobs} jobs, {segments} segments, \
                 {assets} assets; got {} documents, {} jobs, {} segments, {} assets",
                self.documents, self.jobs, self.segments, self.assets
            ));
        }
        Ok(())
    }
}

fn row(root: &Path, table: &str, column: &str, id: &str) -> Result<Option<String>, String> {
    let database = transly_store::Database::open(root)
        .map_err(|error| format!("open store: {error:?}"))?;
    let sql = format!("SELECT {column} FROM {table} WHERE id = ?1");
    let value = database
        .read(move |connection| {
            let mut statement = connection.prepare(&sql)?;
            let mut rows = statement.query([id])?;
            match rows.next()? {
                Some(row) => Ok(Some(row.get::<_, String>(0)?)),
                None => Ok(None),
            }
        })
        .map_err(|error| format!("read {table}.{column}: {error:?}"))?;
    drop(database);
    Ok(value)
}

fn wav_header_ok(path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!(
            "{} is not a valid WAV ({bytes} bytes)",
            path.display(),
            bytes = bytes.len()
        ));
    }
    Ok(())
}

fn check(condition: bool, message: impl FnOnce() -> String) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message())
    }
}

/// A fresh data root for one hermetic verification block. `--data-root` names a
/// parent directory and each block uses its own child, so assertions never
/// count a prior block's entities.
fn fresh_root(config: &Config, name: &str) -> Result<PathBuf, String> {
    match &config.data_root {
        Some(parent) => {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create --data-root {}: {error}", parent.display()))?;
            let path = parent.join(format!("speech-{}-{}", name, std::process::id()));
            std::fs::create_dir_all(&path)
                .map_err(|error| format!("create data root {}: {error}", path.display()))?;
            Ok(std::path::absolute(path)
                .map_err(|error| format!("resolve data root: {error}"))?)
        }
        None => tempfile::tempdir()
            .map_err(|error| format!("create data root: {error}"))
            .map(|dir| dir.path().to_path_buf()),
    }
}

fn execute(config: &Config) -> Result<(), String> {
    if config.interactive {
        return execute_interactive(config);
    }
    execute_hermetic(config)
}

/// The hermetic verification: a scripted platform, a denied system-audio
/// capability, and only the frozen command path.
fn execute_hermetic(config: &Config) -> Result<(), String> {
    let mut facts: Vec<Value> = Vec::new();

    // Source routing: capture only starts on the user's command for the
    // requested source, and a denied system-audio never falls back to the mic.
    let root = fresh_root(config, "routing")?;
    {
        let platform = Arc::new(
            FakePlatform::new()
                .with_audio_devices(
                    AudioSource::Microphone,
                    vec![AudioDevice::new("mic-1", "Test Microphone")],
                )
                .with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]])
                .with_permission(Capability::SystemAudio, PermissionStatus::Denied),
        );
        let host = Host::open(&root, platform)?;

        // No capture before the user command.
        check(host.started_sources().is_empty(), || {
            "capture started before desktop_start_capture".to_owned()
        })?;
        // No entity exists before start, and none appears while recording.
        snapshot(&root)?.check(0, 0, 0, 0, "before start")?;

        // A denied system-audio source is refused and never switched to mic.
        let refusal = host
            .invoke("desktop_start_capture", json!({ "kind": "system_audio" }))
            .err()
            .ok_or("system_audio start unexpectedly succeeded")?;
        check(
            refusal.code == ErrorCode::PermissionDenied,
            || format!("system_audio refusal code was {:?}", refusal.code),
        )?;
        check(host.started_sources().is_empty(), || {
            "denied system_audio fell back to the microphone".to_owned()
        })?;

        // The microphone starts only now, with the requested device.
        let started = start(&host, "microphone", Some("mic-1"))?;
        check(started.state == "recording", || {
            format!("microphone start state was {:?}", started.state)
        })?;
        let sources = host.started_sources();
        check(
            sources == vec![(AudioSource::Microphone, Some("mic-1".to_owned()))],
            || format!("unexpected started sources: {sources:?}"),
        )?;

        // The command layer stays responsive while a recording thread runs: a
        // second start returns immediately with the already-recording error.
        let second = host
            .invoke(
                "desktop_start_capture",
                json!({ "kind": "microphone", "options": { "device_id": "mic-1" } }),
            )
            .err()
            .ok_or("second start unexpectedly succeeded")?;
        check(
            second.code == ErrorCode::InvalidArgument,
            || format!("second start code was {:?}", second.code),
        )?;
        // Still no entity, and no inference, before stop.
        snapshot(&root)?.check(0, 0, 0, 0, "while recording")?;
        check(host.inner.observations().is_empty(), || {
            "inference ran before stop".to_owned()
        })?;

        // Stop enqueues a job_temp Asset and creates the Document + queued Job.
        let stopped = stop(&host, &started.capture_id)?;
        check(stopped.outcome == "stopped", || {
            format!("stop outcome was {:?}", stopped.outcome)
        })?;
        let after = snapshot(&root)?;
        after.check(1, 1, 0, 1, "after stop")?;
        check(after.queued_jobs == 1 && after.job_temp_assets == 1, || {
            format!("expected 1 queued job and 1 job_temp asset, got {after:?}")
        })?;

        // The Document is a speech Document, the Job a queued speech Job, the
        // Asset a job_temp audio Asset pointing into the job generation dir.
        check(
            row(&root, "document", "kind", stopped.document_id.as_str())?.as_deref() == Some("speech"),
            || "document kind is not speech".to_owned(),
        )?;
        check(
            row(&root, "job", "pipeline", stopped.job_id.as_str())?.as_deref() == Some("speech"),
            || "job pipeline is not speech".to_owned(),
        )?;
        check(
            row(&root, "asset", "kind", stopped.asset_id.as_str())?.as_deref() == Some("audio"),
            || "asset kind is not audio".to_owned(),
        )?;
        check(
            row(&root, "asset", "retention", stopped.asset_id.as_str())?.as_deref()
                == Some("job_temp"),
            || "asset retention is not job_temp".to_owned(),
        )?;
        let relative = row(&root, "asset", "relative_path", stopped.asset_id.as_str())?
            .ok_or("asset has no relative_path")?;
        check(
            relative == format!("cache/jobs/{}/1/recording.wav", stopped.job_id.as_str()),
            || format!("unexpected asset relative_path {relative}"),
        )?;
        let wav = root.join(&relative);
        wav_header_ok(&wav)?;

        // No partial events: the recording produces no segments, and no
        // inference observation was recorded.
        check(host.inner.observations().is_empty(), || {
            "inference ran during stop".to_owned()
        })?;

        facts.push(json!({
            "step": "source_routing_and_stop_to_enqueue",
            "capture_id": stopped.capture_id,
            "job_id": stopped.job_id,
            "document_id": stopped.document_id,
            "asset_id": stopped.asset_id,
            "duration_ms": stopped.duration_ms,
            "byte_size": stopped.byte_size,
            "started_sources": sources,
            "observations": host.inner.observations().len(),
        }));

        host.shutdown();
    }

    // Explicit save only flips the retention category; a second recording still
    // queues independently, and both jobs survive a shutdown.
    let root = fresh_root(config, "retain")?;
    {
        let platform = Arc::new(
            FakePlatform::new()
                .with_audio_devices(
                    AudioSource::Microphone,
                    vec![AudioDevice::new("mic-2", "Second Microphone")],
                )
                .with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]]),
        );
        let host = Host::open(&root, platform)?;

        let first = stop(&host, &start(&host, "microphone", None)?.capture_id)?;
        let retained = retain(&host, &first.asset_id)?;
        check(
            retained.retention == "persistent",
            || format!("retain retention was {:?}", retained.retention),
        )?;
        check(
            row(&root, "asset", "retention", first.asset_id.as_str())?.as_deref()
                == Some("persistent"),
            || "retain did not promote the asset".to_owned(),
        )?;
        let retained_path = row(&root, "asset", "relative_path", first.asset_id.as_str())?
            .ok_or("retained asset has no relative_path")?;
        check(
            retained_path == format!("assets/{}/recording.wav", first.asset_id.as_str()),
            || format!("retain did not move the asset: {retained_path}"),
        )?;

        // A second recording queues a second, distinct job.
        let second = stop(&host, &start(&host, "microphone", None)?.capture_id)?;
        check(second.job_id != first.job_id, || "two recordings shared a job".to_owned())?;
        check(second.document_id != first.document_id, || {
            "two recordings shared a document".to_owned()
        })?;
        let after = snapshot(&root)?;
        after.check(2, 2, 0, 2, "after two recordings")?;
        // The retained asset stays persistent; the second remains job_temp.
        check(after.job_temp_assets == 1, || {
            format!("expected 1 job_temp asset after retain, got {after:?}")
        })?;

        facts.push(json!({
            "step": "retain_and_multiple_recordings",
            "retained_asset": first.asset_id,
            "second_job": second.job_id,
        }));

        // Closing the window (shutdown) never cancels the queued jobs: both
        // remain queued, including the one whose asset was already retained.
        host.shutdown();
        let after_shutdown = snapshot(&root)?;
        check(after_shutdown.queued_jobs == 2, || {
            format!("queued jobs changed after shutdown: {after_shutdown:?}")
        })?;
    }

    write_evidence(config, &facts)?;
    println!(
        "speech: source routing, denial-no-fallback, stop-to-enqueue, retain and \
         multi-record queue verified; no inference or partial events observed"
    );
    Ok(())
}

/// The product platform on this host must classify audio capture as unsupported
/// rather than fabricate frames. This is the only thing `--interactive` proves;
/// real device capture remains NOT VERIFIED.
fn execute_interactive(config: &Config) -> Result<(), String> {
    let root = match &config.data_root {
        Some(path) => {
            std::fs::create_dir_all(path)
                .map_err(|error| format!("create --data-root {}: {error}", path.display()))?;
            std::path::absolute(path)
                .map_err(|error| format!("resolve --data-root {}: {error}", path.display()))?
        }
        None => tempfile::tempdir()
            .map_err(|error| format!("create data root: {error}"))?
            .path()
            .to_path_buf(),
    };
    let _ = config.model_assets;
    let config = JobHostConfig::new(
        root.clone(),
        EngineLaunch::new("transly-driver-engine-unused"),
    );
    let host = JobHost::open_hermetic(config)
        .map_err(|error| format!("open hermetic host: {error:?}"))?;
    let result = host
        .invoke(
            "desktop_start_capture",
            json!({ "kind": "microphone", "options": { "device_id": null } }),
        );
    match result {
        Ok(_) => {
            host.shutdown();
            Err("product platform started an audio capture on a host with no real device".into())
        }
        Err(error) => {
            host.shutdown();
            check(
                matches!(
                    error.code,
                    ErrorCode::InternalError | ErrorCode::SourceUnavailable | ErrorCode::PermissionDenied
                ),
                || format!(
                    "product platform returned an unexpected classification {:?}",
                    error.code
                ),
            )?;
            println!(
                "speech: product platform classified audio capture as {:?}; real device read NOT VERIFIED",
                error.code
            );
            Ok(())
        }
    }
}

fn write_evidence(config: &Config, facts: &[Value]) -> Result<(), String> {
    let Some(directory) = &config.evidence else {
        return Ok(());
    };
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("create --evidence {}: {error}", directory.display()))?;
    let report = json!({
        "scenario": "speech",
        "surface": "hermetic command path",
        "facts": facts,
        "not_verified": ["real audio device capture", "Windows named pipe", "packaged app"],
    });
    std::fs::write(
        directory.join("host.json"),
        serde_json::to_string_pretty(&report).map_err(|error| format!("serialize evidence: {error}"))?,
    )
    .map_err(|error| format!("write evidence: {error}"))?;
    Ok(())
}
