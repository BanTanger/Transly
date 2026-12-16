//! T03 acceptance: the real Python engine entry speaks the frozen protocol, the
//! supervisor keeps control responsive while a worker is blocked, the restart
//! budget interrupts without replaying, and no verified engine process survives
//! its parent.
//!
//! Normal paths use `engine/entry.py`. Throwaway harness scripts inject only
//! failure behaviour (crash, wrong protocol, oversized frame) or a dispatcher
//! seam; they never fake success.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;
use transly_core::{
    Digest, EngineRunParams, EngineState, Id, InputRef, JobOptions, Lang, Label, OutputFormat,
    Quality, Stage, TranslateInputSegment, TranslateUnit, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{
    EngineError, EngineFailure, EngineLaunch, EngineLifecycleEvent, EnginePhase, EngineSettings,
    EngineSupervisor,
};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

fn engine_dir() -> PathBuf {
    repo_root().join("engine")
}

fn engine_entry() -> PathBuf {
    engine_dir().join("entry.py")
}

fn python() -> String {
    if let Ok(interpreter) = std::env::var("TRANSLY_TEST_PYTHON") {
        return interpreter;
    }
    // The engine declares Python >= 3.12 and runs from `engine/.venv`. A PATH
    // interpreter is not interchangeable: on macOS `python3` is the Command
    // Line Tools shim, a 3.9 launcher that re-execs the framework interpreter,
    // so the engine would run under an unsupported Python and swap its
    // executable image after the supervisor recorded its identity.
    let interpreter = if cfg!(windows) {
        engine_dir().join(".venv").join("Scripts").join("python.exe")
    } else {
        engine_dir().join(".venv").join("bin").join("python")
    };
    assert!(
        interpreter.is_file(),
        "engine interpreter is missing at {}; run `uv sync --project engine --extra test` \
         or point TRANSLY_TEST_PYTHON at a Python >= 3.12 interpreter",
        interpreter.display()
    );
    interpreter.to_string_lossy().into_owned()
}

fn launch_for(script: &Path) -> EngineLaunch {
    EngineLaunch::new(python())
        .arg(script)
        .cwd(engine_dir())
        .env("PYTHONPATH", engine_dir())
        .resource(script)
}

fn real_launch() -> EngineLaunch {
    launch_for(&engine_entry())
}

fn worktree() -> TempDir {
    tempfile::tempdir().expect("temporary directory")
}

fn harness(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("import os\nimport sys\n\n{body}\n")).expect("harness script");
    path
}

const NO_RELEASE_DISPATCHER: &str = r#"
from transly_engine.protocol.server import build_server


class NoReleaseDispatcher:
    def dispatch(self, ctx):
        return {}

    def close(self):
        pass


raise SystemExit(build_server(NoReleaseDispatcher()).run())
"#;

const BLOCKING_DISPATCHER: &str = r#"
import threading
from transly_engine.protocol.server import build_server


class HarnessDispatcher:
    def __init__(self):
        self.release = threading.Event()
        self.log = os.environ["TRANSLY_TEST_LOG"]
        self.mode = os.environ.get("TRANSLY_TEST_MODE", "block")

    def dispatch(self, ctx):
        with open(self.log, "a", encoding="utf-8") as log:
            log.write(str(ctx.request_id) + "\n")
        if self.mode == "crash":
            os._exit(9)
        if self.mode == "crash_after":
            import time
            time.sleep(float(os.environ.get("TRANSLY_TEST_CRASH_AFTER", "0.05")))
            os._exit(9)
        # Cancellation is cooperative: wait on the token the engine sets, then
        # return so the worker can answer with CAPTURE_CANCELLED.
        ctx.cancel.wait(120)
        return {}

    def close(self):
        pass


raise SystemExit(build_server(HarnessDispatcher()).run())
"#;

fn id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("canonical UUIDv7")
}

fn digest(seed: u8) -> Digest {
    let character = (b'a' + seed % 26) as char;
    Digest::try_from(format!("sha256:{}", character.to_string().repeat(64)))
        .expect("canonical digest")
}

fn lang(value: &str) -> Lang {
    Lang::try_from(value.to_owned()).expect("language tag")
}

fn run_params(job_id: Id, generation: u32, url: String) -> EngineRunParams {
    let segment_id = id();
    EngineRunParams {
        job_id,
        generation,
        input_refs: vec![InputRef::Web(transly_core::InputWebRef {
            kind: transly_core::InputWebTag::Web,
            url,
        })],
        options: JobOptions {
            quality: Quality::Standard,
            target_lang: lang("zh-Hans"),
            provider_profile_id: None,
            source_lang: None,
            output_format: OutputFormat::None,
            bilingual: false,
            polish: false,
            allow_stale_user: false,
            rerun_nonce: None,
            selected_segment_ids: Vec::new(),
            keyword_rules_version: Label::try_from("v1".to_owned()).expect("label"),
            pipeline_schema_version: 1,
        },
        unit: UnitSpec {
            stage: Stage::Translate,
            unit_key: digest(1),
            input_fingerprint: digest(2),
            execution_fingerprint: digest(3),
            payload: UnitPayload::Translate(TranslateUnit {
                segments: vec![TranslateInputSegment {
                    segment_id,
                    source_text: "hello".to_owned(),
                    source_lang: lang("en"),
                    source_revision: 1,
                }],
            }),
        },
    }
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    Command::new("tasklist")
        .args(["/FI", filter.as_str(), "/NH"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Real entry: handshake, ping, shutdown
// ---------------------------------------------------------------------------

#[test]
fn real_engine_handshake_ping_and_bounded_shutdown() {
    let supervisor = EngineSupervisor::with_defaults(real_launch()).expect("engine handshake");
    assert_eq!(supervisor.generation(), 1);
    assert_eq!(
        supervisor.ping(Duration::from_secs(2)).expect("ping"),
        EngineState::Ready
    );

    let pid = supervisor.pid().expect("engine pid");
    supervisor
        .shutdown(Duration::from_secs(2))
        .expect("graceful shutdown");
    assert!(matches!(supervisor.phase(), EnginePhase::Stopped));
    assert!(wait_until(Duration::from_secs(3), || !process_alive(pid)));
}

#[test]
fn missing_release_capability_never_confirms_and_stops_the_owned_process() {
    // The delivered engine answers `release_gpu`; this fixture keeps the
    // contract honest by omitting it, exactly like a capability-less build.
    let directory = worktree();
    let script = harness(directory.path(), "no_release.py", NO_RELEASE_DISPATCHER);
    let supervisor =
        EngineSupervisor::with_defaults(launch_for(&script)).expect("engine handshake");
    let pid = supervisor.pid().expect("engine pid");
    let released_generation = supervisor.generation();
    let result = supervisor.release_gpu(id());
    assert!(matches!(result, Err(EngineError::Transport {
        code: transly_core::TransportCode::EngineCrashed, retryable: true, ..
    })), "missing release must be classified, got {result:?}");

    // No acknowledgement was received, so the process the supervisor owned
    // must be gone inside the window it budgets for an unconfirmed release.
    // This is the contract: an engine that cannot prove the lease is released
    // is terminated, not trusted.
    assert!(wait_until(Duration::from_secs(3), || !process_alive(pid)),
        "an unconfirmed release must terminate the owned engine");

    // The restart budget may bring up a fresh engine once the failed process is
    // gone. That recovery is only legitimate as a new generation and a new
    // process; the released generation itself must never be published ready
    // again, so the readiness check is scoped to the generation, never global.
    if wait_until(Duration::from_secs(10), || supervisor.is_ready()) {
        assert_ne!(
            supervisor.generation(),
            released_generation,
            "an unconfirmed release must not republish the released generation"
        );
    }
    supervisor.shutdown(Duration::from_secs(2)).expect("shutdown");
}

#[test]
fn no_started_job_is_replayed_and_a_generation_change_interrupts_it() {
    let directory = worktree();
    let script = harness(directory.path(), "crash.py", BLOCKING_DISPATCHER);
    let log = directory.path().join("runs.log");
    let settings = EngineSettings {
        max_restarts: 2,
        ..EngineSettings::default()
    };
    let launch = launch_for(&script)
        .env("TRANSLY_TEST_LOG", &log)
        .env("TRANSLY_TEST_MODE", "crash");
    let supervisor = EngineSupervisor::start(launch, settings).expect("harness handshake");
    let events = supervisor.subscribe();
    let job_id = id();

    for attempt in 0..3u32 {
        if attempt > 0 {
            assert!(
                wait_until(Duration::from_secs(15), || {
                    supervisor.is_ready() && supervisor.generation() == attempt + 1
                }),
                "restart {attempt} should reach ready"
            );
        }
        let result = supervisor.run(
            run_params(job_id.clone(), attempt + 1, "https://example.com".to_owned()),
            Duration::from_secs(10),
        );
        assert!(matches!(result, Err(EngineError::Failed(_))));
    }

    assert!(wait_until(Duration::from_secs(10), || matches!(
        supervisor.phase(),
        EnginePhase::Failed(_)
    )));
    assert_eq!(supervisor.generation(), 3, "two restarts only");

    let mut interrupted = 0usize;
    let mut failed = 0usize;
    while let Ok(event) = events.try_recv() {
        match event {
            EngineLifecycleEvent::JobInterrupted {
                job_id: interrupted_job,
                generation,
            } => {
                assert_eq!(interrupted_job, job_id);
                assert!(generation >= 1);
                interrupted += 1;
            }
            EngineLifecycleEvent::Failed { .. } => failed += 1,
            _ => {}
        }
    }
    assert_eq!(interrupted, 3, "each crash interrupts the started job");
    assert_eq!(failed, 1, "the third crash stops automatic recovery");
    assert_eq!(
        read_lines(&log).len(),
        3,
        "engine.run must be written once per explicit attempt, never replayed"
    );
}

#[test]
fn blocked_worker_keeps_ping_and_cancel_responsive_and_shutdown_bounded() {
    let directory = worktree();
    let script = harness(directory.path(), "blocked.py", BLOCKING_DISPATCHER);
    let log = directory.path().join("runs.log");
    let launch = launch_for(&script)
        .env("TRANSLY_TEST_LOG", &log)
        .env("TRANSLY_TEST_MODE", "block");
    let supervisor = EngineSupervisor::start(launch, EngineSettings::default())
        .expect("harness handshake");
    let job_id = id();
    let params = run_params(job_id.clone(), 1, "https://example.com".to_owned());

    let outcome = std::thread::scope(|scope| {
        let run = scope.spawn(|| supervisor.run(params, Duration::from_secs(60)));
        assert!(
            wait_until(Duration::from_secs(10), || !read_lines(&log).is_empty()),
            "the harness must receive engine.run"
        );

        let started = Instant::now();
        let state = supervisor.ping(Duration::from_secs(2)).expect("ping while busy");
        assert!(matches!(state, EngineState::Ready | EngineState::Busy));
        assert!(started.elapsed() < Duration::from_secs(2));

        let cancel_started = Instant::now();
        supervisor
            .cancel(job_id.clone(), 1)
            .expect("cancel accepted while busy");
        assert!(cancel_started.elapsed() < Duration::from_secs(2));

        run.join().expect("run thread")
    });
    assert!(matches!(outcome, Err(EngineError::Cancelled)));

    let pid = supervisor.pid().expect("engine pid");
    supervisor
        .shutdown(Duration::from_secs(1))
        .expect("bounded shutdown with a blocked worker");
    assert!(wait_until(Duration::from_secs(3), || !process_alive(pid)));
}

#[test]
fn concurrent_run_for_the_same_job_never_overwrites_the_running_generation() {
    let directory = worktree();
    let script = harness(directory.path(), "duplicate.py", BLOCKING_DISPATCHER);
    let log = directory.path().join("runs.log");
    let launch = launch_for(&script)
        .env("TRANSLY_TEST_LOG", &log)
        .env("TRANSLY_TEST_MODE", "block");
    let supervisor = EngineSupervisor::start(launch, EngineSettings::default())
        .expect("harness handshake");
    let job_id = id();

    let outcome = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            supervisor.run(
                run_params(job_id.clone(), 1, "https://example.com".to_owned()),
                Duration::from_secs(60),
            )
        });
        assert!(
            wait_until(Duration::from_secs(10), || !read_lines(&log).is_empty()),
            "the first run must reach the dispatcher"
        );

        let same_generation = supervisor.run(
            run_params(job_id.clone(), 1, "https://example.com".to_owned()),
            Duration::from_secs(2),
        );
        assert!(
            matches!(same_generation, Err(EngineError::InvalidRequest(_))),
            "a duplicate generation must be rejected, got {same_generation:?}"
        );

        let next_generation = supervisor.run(
            run_params(job_id.clone(), 2, "https://example.com".to_owned()),
            Duration::from_secs(2),
        );
        assert!(
            matches!(next_generation, Err(EngineError::InvalidRequest(_))),
            "a newer generation must not overwrite the running one, got {next_generation:?}"
        );

        assert_eq!(read_lines(&log).len(), 1, "engine.run must not be replayed");
        let active = supervisor.active_jobs();
        assert_eq!(active.len(), 1, "the running generation must survive");
        assert_eq!(active[0].generation, 1);
        assert_eq!(active[0].job_id, job_id);

        supervisor
            .cancel(job_id.clone(), 1)
            .expect("cancel the running generation");
        first.join().expect("first run thread")
    });
    assert!(matches!(outcome, Err(EngineError::Cancelled)));

    let pid = supervisor.pid().expect("engine pid");
    supervisor
        .shutdown(Duration::from_secs(1))
        .expect("shutdown");
    assert!(wait_until(Duration::from_secs(3), || !process_alive(pid)));
}

#[test]
fn real_engine_reports_missing_capability_instead_of_faking_a_unit() {
    let supervisor = EngineSupervisor::with_defaults(real_launch()).expect("engine handshake");
    let result = supervisor.run(
        run_params(id(), 1, "https://example.com".to_owned()),
        Duration::from_secs(5),
    );
    assert!(
        matches!(result, Err(EngineError::NotReady { .. })),
        "the default dispatcher must fail closed, got {result:?}"
    );
    assert!(supervisor.active_jobs().is_empty());
    assert_eq!(
        supervisor.ping(Duration::from_secs(2)).expect("still ready"),
        EngineState::Ready
    );
}

#[test]
fn outgoing_frames_over_one_mib_are_refused_before_write() {
    let supervisor = EngineSupervisor::with_defaults(real_launch()).expect("engine handshake");
    let params = run_params(
        id(),
        1,
        format!("https://example.com/{}", "a".repeat(1024 * 1024 + 16)),
    );
    let result = supervisor.run(params, Duration::from_secs(2));
    assert!(matches!(result, Err(EngineError::FrameTooLarge)));
    assert!(supervisor.active_jobs().is_empty());
    assert_eq!(
        supervisor.ping(Duration::from_secs(2)).expect("still ready"),
        EngineState::Ready
    );
}

// ---------------------------------------------------------------------------
// Failure paths: harness-injected only
// ---------------------------------------------------------------------------

#[test]
fn incompatible_protocol_is_fatal_and_never_restarts() {
    let directory = worktree();
    let spawns = directory.path().join("spawns.log");
    let body = format!(
        r#"
import json


def write(frame):
    sys.stdout.write(json.dumps(frame, separators=(",", ":")) + "\n")
    sys.stdout.flush()


with open({spawns:?}, "a", encoding="utf-8") as log:
    log.write("spawn\n")

request = json.loads(sys.stdin.readline() or "{{}}")
write(
    {{
        "v": 2,
        "kind": "response",
        "request_id": request.get("request_id"),
        "engine_generation": request.get("engine_generation", 1),
        "result": {{"state": "ready"}},
    }}
)
import time

time.sleep(30)
"#,
        spawns = spawns.to_string_lossy()
    );
    let script = harness(directory.path(), "mismatch.py", &body);
    let result = EngineSupervisor::start(launch_for(&script), EngineSettings::default());
    let error = match result {
        Ok(_) => panic!("protocol mismatch must not be accepted"),
        Err(error) => error,
    };
    assert!(
        matches!(error, EngineError::Failed(EngineFailure::Protocol(_))),
        "unexpected error: {error}"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(read_lines(&spawns).len(), 1, "no automatic restart");
}

#[test]
fn supervisor_rejects_a_response_from_an_old_generation() {
    let directory = worktree();
    let body = r#"
import json


def write(frame):
    sys.stdout.write(json.dumps(frame, separators=(",", ":")) + "\n")
    sys.stdout.flush()


request = json.loads(sys.stdin.readline() or "{}")
write(
    {
        "v": 1,
        "kind": "response",
        "request_id": request.get("request_id"),
        "engine_generation": 99,
        "result": {"state": "ready"},
    }
)
import time

time.sleep(30)
"#;
    let script = harness(directory.path(), "old_generation.py", body);
    match EngineSupervisor::start(launch_for(&script), EngineSettings::default()) {
        Ok(_) => panic!("a foreign generation must not be accepted"),
        Err(EngineError::StaleGeneration) => {}
        Err(error) => panic!("unexpected stale-generation error: {error}"),
    }
}

#[test]
fn engine_frame_over_one_mib_fails_the_process() {
    let directory = worktree();
    let body = r#"
import json


def write(frame):
    sys.stdout.write(json.dumps(frame, separators=(",", ":")) + "\n")
    sys.stdout.flush()


request = json.loads(sys.stdin.readline() or "{}")
write(
    {
        "v": 1,
        "kind": "response",
        "request_id": request.get("request_id"),
        "engine_generation": request.get("engine_generation", 1),
        "result": {"state": "ready"},
    }
)
sys.stdout.write('{"v":1,"kind":"event"' + " " * (1024 * 1024 + 16) + "\n")
sys.stdout.flush()
import time

time.sleep(30)
"#;
    let script = harness(directory.path(), "oversized.py", body);
    let settings = EngineSettings {
        max_restarts: 0,
        ..EngineSettings::default()
    };
    let supervisor = EngineSupervisor::start(launch_for(&script), settings).expect("handshake");
    assert!(wait_until(Duration::from_secs(5), || matches!(
        supervisor.phase(),
        EnginePhase::Failed(EngineFailure::FrameTooLarge)
    )));
}

#[test]
fn quitting_during_the_first_handshake_cancels_the_pending_start() {
    let directory = TempDir::new().unwrap();
    let seen = directory.path().join("received-hello");
    let script = harness(directory.path(), "stall.py", &format!(
        "import time\nsys.stdin.readline()\nopen({:?}, 'w').close()\ntime.sleep(30)\n",
        seen.to_string_lossy(),
    ));
    let result = EngineSupervisor::start_cancellable(
        launch_for(&script), EngineSettings::default(), || seen.is_file(),
    );
    assert!(matches!(result, Err(EngineError::Cancelled)));
}

#[test]
fn resource_verification_failure_never_spawns() {
    let missing = engine_dir().join("entry-does-not-exist.py");
    let launch = EngineLaunch::new(python())
        .arg(&missing)
        .cwd(engine_dir())
        .resource(&missing);
    match EngineSupervisor::start(launch, EngineSettings::default()) {
        Ok(_) => panic!("missing resources must be rejected"),
        Err(error) => assert!(matches!(error, EngineError::ResourceVerification(_))),
    }
}

// ---------------------------------------------------------------------------
// Raw protocol checks against the real entry
// ---------------------------------------------------------------------------

struct RawEngine {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl RawEngine {
    fn spawn() -> Self {
        let mut child = Command::new(python())
            .arg(engine_entry())
            .current_dir(engine_dir())
            .env("PYTHONPATH", engine_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn engine");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { return };
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        Self {
            stdin: child.stdin.take().expect("stdin"),
            child,
            lines,
        }
    }

    fn send(&mut self, frame: &Value) {
        serde_json::to_writer(&mut self.stdin, frame).expect("serialize frame");
        self.stdin.write_all(b"\n").expect("frame newline");
        self.stdin.flush().expect("frame flush");
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        self.stdin.write_all(bytes).expect("raw bytes");
        self.stdin.write_all(b"\n").expect("frame newline");
        self.stdin.flush().expect("frame flush");
    }

    fn next(&mut self, timeout: Duration) -> Option<Value> {
        self.lines
            .recv_timeout(timeout)
            .ok()
            .and_then(|line| serde_json::from_str(&line).ok())
    }
}

fn raw_hello(generation: u32, nonce: &str) -> Value {
    json!({
        "v": 1,
        "kind": "request",
        "request_id": Uuid::now_v7().to_string(),
        "engine_generation": generation,
        "method": "engine.hello",
        "params": {
            "protocol_version": 1,
            "session_nonce": nonce,
            "engine_generation": generation,
            "data_endpoint": "stdio",
        },
    })
}

#[test]
fn real_engine_rejects_stale_generation_and_oversized_inbound_frames() {
    let mut engine = RawEngine::spawn();
    engine.send(&raw_hello(1, &Uuid::now_v7().to_string()));
    let hello = engine.next(Duration::from_secs(15)).expect("hello response");
    assert_eq!(hello["kind"], "response");
    assert_eq!(hello["result"]["state"], "ready");

    let oversized = format!(
        r#"{{"v":1,"kind":"request","request_id":"{}","engine_generation":1,"method":"engine.ping","params":{{}},"pad":"{}"}}"#,
        Uuid::now_v7(),
        "x".repeat(1024 * 1024 + 8)
    );
    engine.send_raw(oversized.as_bytes());
    let rejected = engine
        .next(Duration::from_secs(5))
        .expect("frame-too-large response");
    assert_eq!(rejected["kind"], "error");
    assert_eq!(rejected["error"]["code"], "IPC_FRAME_TOO_LARGE");

    engine.send(&json!({
        "v": 1,
        "kind": "request",
        "request_id": Uuid::now_v7().to_string(),
        "engine_generation": 1,
        "method": "engine.ping",
        "params": {},
    }));
    let pong = engine.next(Duration::from_secs(5)).expect("ping after oversize");
    assert_eq!(pong["kind"], "response");

    engine.send(&json!({
        "v": 1,
        "kind": "request",
        "request_id": Uuid::now_v7().to_string(),
        "engine_generation": 2,
        "method": "engine.ping",
        "params": {},
    }));
    let stale = engine
        .next(Duration::from_secs(5))
        .expect("stale-generation response");
    assert_eq!(stale["kind"], "error");
    assert_eq!(stale["error"]["code"], "PROTOCOL_MISMATCH");

    let exited = wait_until(Duration::from_secs(5), || {
        matches!(engine.child.try_wait(), Ok(Some(_)))
    });
    assert!(exited, "stale generation is fatal for the engine process");
}

// ---------------------------------------------------------------------------
// Parent exit never leaves a verified orphan
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn stdin_eof_exits_the_engine_within_three_seconds() {
    let supervisor = EngineSupervisor::with_defaults(real_launch()).expect("engine handshake");
    let pid = supervisor.pid().expect("engine pid");
    drop(supervisor);
    assert!(
        wait_until(Duration::from_secs(4), || !process_alive(pid)),
        "engine pid {pid} survived parent exit"
    );
}

#[cfg(unix)]
#[test]
fn parent_death_leaves_no_engine_process_behind() {
    let directory = worktree();
    let pid_file = directory.path().join("engine.pid");
    let body = format!(
        r#"
import subprocess

entry = os.environ["TRANSLY_TEST_ENTRY"]
engine_dir = os.environ["TRANSLY_TEST_ENGINE_DIR"]
child = subprocess.Popen(
    [sys.executable, entry],
    stdin=subprocess.PIPE,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    cwd=engine_dir,
)
with open({pid_file:?}, "w", encoding="utf-8") as handle:
    handle.write(str(child.pid))
os._exit(0)
"#,
        pid_file = pid_file.to_string_lossy()
    );
    let script = harness(directory.path(), "dying_parent.py", &body);
    let status = Command::new(python())
        .arg(&script)
        .current_dir(engine_dir())
        .env("PYTHONPATH", engine_dir())
        .env("TRANSLY_TEST_ENTRY", engine_entry())
        .env("TRANSLY_TEST_ENGINE_DIR", engine_dir())
        .status()
        .expect("helper parent");
    assert!(status.success());
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("engine pid file")
        .trim()
        .parse()
        .expect("numeric pid");
    assert!(
        wait_until(Duration::from_secs(4), || !process_alive(pid)),
        "engine pid {pid} outlived its parent"
    );
}

const PROGRESS_DISPATCHER: &str = r#"
import time
from transly_engine.protocol.server import build_server


class ProgressDispatcher:
    def dispatch(self, ctx):
        ctx.report_progress(1024, 4096)
        time.sleep(0.15)
        ctx.report_progress(4096, 4096)
        return {
            "segments": [
                {"segment_id": segment["segment_id"], "text": "translated"}
                for segment in ctx.payload["segments"]
            ]
        }

    def close(self):
        pass


raise SystemExit(build_server(ProgressDispatcher()).run())
"#;

#[test]
fn run_with_progress_delivers_job_progress_before_the_unit_returns() {
    let directory = worktree();
    let script = harness(directory.path(), "progress.py", PROGRESS_DISPATCHER);
    let supervisor =
        EngineSupervisor::with_defaults(launch_for(&script)).expect("engine handshake");
    let job_id = id();
    let mut seen: Vec<(Stage, u64, Option<u64>)> = Vec::new();
    let result = supervisor
        .run_with_progress(
            run_params(job_id.clone(), 1, "https://fixture.test/one".to_owned()),
            Duration::from_secs(10),
            |event| seen.push((event.payload.stage, event.payload.completed, event.payload.total)),
        )
        .expect("progress run");
    assert_eq!(result.job_id, job_id);
    assert_eq!(
        seen,
        vec![
            (Stage::Translate, 1024, Some(4096)),
            (Stage::Translate, 4096, Some(4096)),
        ]
    );
    supervisor
        .shutdown(Duration::from_secs(2))
        .expect("graceful shutdown");
}

#[test]
fn playback_renews_only_on_new_bytes_and_cancels_a_stalled_probe_before_retry() {
    let directory = worktree();
    let script = harness(directory.path(), "playback.py", r#"
import time
from pathlib import Path
from transly_engine.protocol.server import build_server

class Playback:
    def dispatch(self, ctx):
        if ctx.generation == 1:
            for count in range(1, 11):
                ctx.report_progress(count, None)
                time.sleep(0.12)
        elif ctx.generation == 2:
            for _ in range(15):
                ctx.report_progress(1, None)
                if ctx.cancel.wait(0.12):
                    Path(__file__).with_suffix('.cancelled').touch()
                    break
        elif ctx.generation == 4:
            time.sleep(120)  # A responsive control loop but an uncooperative worker.
        return {}

    def close(self):
        pass

raise SystemExit(build_server(Playback()).run())
"#);
    let settings = EngineSettings {
        cancel_deadline: Duration::from_millis(500),
        ..EngineSettings::default()
    };
    let supervisor = EngineSupervisor::start(launch_for(&script), settings).expect("engine");
    let job_id = id();
    let probe = |generation| {
        let mut params = run_params(job_id.clone(), generation, "https://fixture.test/video".into());
        params.input_refs = vec![InputRef::Video(transly_core::InputVideoRef {
            kind: transly_core::InputVideoTag::Video,
            url: "https://fixture.test/video".into(),
            browser: transly_core::Browser::None,
            profile_ref: Label::try_from("fixture".to_owned()).unwrap(),
            media_path: None,
        })];
        params.unit.stage = Stage::ProbeMedia;
        params.unit.payload = UnitPayload::Empty(transly_core::EmptyPayload {});
        supervisor.run_with_progress(params, Duration::from_millis(600), |_| {})
    };
    probe(1).expect("a moving transfer outlives the initial wait");
    assert!(matches!(probe(2), Err(EngineError::Timeout)));
    assert!(script.with_extension("cancelled").is_file());
    assert!(supervisor.active_jobs().is_empty());
    probe(3).expect("the same job can run again");
    let pid = supervisor.pid().expect("running engine");
    assert!(matches!(probe(4), Err(EngineError::Timeout)));
    assert!(wait_until(Duration::from_secs(5), || !process_alive(pid)));
    assert!(supervisor.active_jobs().is_empty());
    supervisor.shutdown(Duration::from_secs(2)).expect("shutdown");
}
