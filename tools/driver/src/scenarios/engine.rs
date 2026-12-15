use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::scenario_registry::{ScenarioDescriptor, ScenarioFn};
use serde_json::{json, Value};
use transly_core::{
    Digest, EngineRunParams, EngineState, Id, InputRef, JobOptions, Lang, Label, OutputFormat,
    Quality, Stage, TranslateInputSegment, TranslateUnit, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{
    EngineError, EngineFailure, EngineLaunch, EngineLifecycleEvent, EnginePhase, EngineSettings,
    EngineSupervisor,
};
use uuid::Uuid;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "engine-lifecycle",
        description: "engine handshake, control responsiveness, bounded restarts and parent exit",
        run: run as ScenarioFn,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    if arguments.iter().any(|argument| argument == "--help" || argument == "-h") {
        println!(
            "usage: transly-driver scenario engine-lifecycle [--faults all|none]"
        );
        return Ok(());
    }
    let faults = parse_faults(arguments)?;

    real_engine_lifecycle()?;
    raw_generation_and_frame_limits()?;
    if faults {
        blocked_worker_keeps_control()?;
        crash_budget_interrupts_without_replay()?;
        protocol_mismatch_is_fatal()?;
        oversized_engine_frame_is_fatal()?;
        resource_verification_is_fatal()?;
        stdin_eof_exits_engine()?;
        parent_death_leaves_no_orphan()?;
    }
    println!("engine-lifecycle: ok (faults={})", if faults { "all" } else { "none" });
    Ok(())
}

fn parse_faults(arguments: &[String]) -> Result<bool, String> {
    let mut faults = false;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--faults" => {
                let value = arguments
                    .get(index + 1)
                    .ok_or_else(|| "--faults needs a value".to_owned())?;
                faults = match value.as_str() {
                    "all" => true,
                    "none" => false,
                    other => return Err(format!("unknown --faults value: {other}")),
                };
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(faults)
}

// ---------------------------------------------------------------------------
// Shared fixtures
// ---------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn engine_dir() -> PathBuf {
    repo_root().join("engine")
}

fn engine_entry() -> PathBuf {
    engine_dir().join("entry.py")
}

fn python() -> String {
    std::env::var("TRANSLY_TEST_PYTHON").unwrap_or_else(|_| {
        if cfg!(windows) {
            "python".to_owned()
        } else {
            "python3".to_owned()
        }
    })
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

fn id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("UUIDv7")
}

fn digest(seed: u8) -> Digest {
    let character = (b'a' + seed % 26) as char;
    Digest::try_from(format!("sha256:{}", character.to_string().repeat(64))).expect("digest")
}

fn lang(value: &str) -> Lang {
    Lang::try_from(value.to_owned()).expect("language")
}

fn run_params(job_id: Id, generation: u32, url: String) -> EngineRunParams {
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
                    segment_id: id(),
                    source_text: "hello".to_owned(),
                    source_lang: lang("en"),
                    source_revision: 1,
                }],
            }),
        },
    }
}

fn harness(dir: &Path, name: &str, body: &str) -> Result<PathBuf, String> {
    let path = dir.join(name);
    std::fs::write(&path, format!("import os\nimport sys\n\n{body}\n"))
        .map_err(|error| format!("harness script: {error}"))?;
    Ok(path)
}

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

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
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
    {
        let filter = format!("PID eq {pid}");
        Command::new("tasklist")
            .args(["/FI", filter.as_str(), "/NH"])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
}

fn expect_ready(supervisor: &EngineSupervisor) -> Result<(), String> {
    let state = supervisor
        .ping(Duration::from_secs(2))
        .map_err(|error| format!("ping: {error}"))?;
    if matches!(state, EngineState::Ready | EngineState::Busy) {
        Ok(())
    } else {
        Err(format!("unexpected engine state: {}", state.as_str()))
    }
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

fn real_engine_lifecycle() -> Result<(), String> {
    let supervisor =
        EngineSupervisor::with_defaults(real_launch()).map_err(|error| format!("handshake: {error}"))?;
    expect_ready(&supervisor)?;
    supervisor
        .cancel(id(), 1)
        .map_err(|error| format!("cancel: {error}"))?;
    let pid = supervisor.pid().ok_or("missing engine pid")?;
    let generation = supervisor.generation();
    supervisor
        .release_gpu(id())
        .map_err(|error| format!("idle release_gpu: {error}"))?;
    let state = supervisor
        .ping(Duration::from_secs(2))
        .map_err(|error| format!("ping after release_gpu: {error}"))?;
    if state != EngineState::Ready {
        return Err(format!("expected ready after release_gpu, got {}", state.as_str()));
    }
    if supervisor.pid() != Some(pid) || supervisor.generation() != generation {
        return Err(format!("release_gpu replaced engine pid {pid} generation {generation}"));
    }
    println!("engine-lifecycle: release_gpu=accepted ping=ready pid={pid} generation={generation}");
    supervisor
        .shutdown(Duration::from_secs(2))
        .map_err(|error| format!("shutdown: {error}"))?;
    if !wait_until(Duration::from_secs(3), || !process_alive(pid)) {
        return Err(format!("engine pid {pid} survived shutdown"));
    }
    Ok(())
}

fn raw_generation_and_frame_limits() -> Result<(), String> {
    let mut engine = RawEngine::spawn()?;
    engine.send(&raw_hello(1, &Uuid::now_v7().to_string()));
    let hello = engine
        .next(Duration::from_secs(15))
        .ok_or("no hello response")?;
    if hello["kind"] != "response" || hello["result"]["state"] != "ready" {
        return Err(format!("unexpected hello response: {hello}"));
    }
    let oversized = format!(
        r#"{{"v":1,"kind":"request","request_id":"{}","engine_generation":1,"method":"engine.ping","params":{{}},"pad":"{}"}}"#,
        Uuid::now_v7(),
        "x".repeat(1024 * 1024 + 8)
    );
    engine.send_raw(oversized.as_bytes())?;
    let rejected = engine
        .next(Duration::from_secs(5))
        .ok_or("no frame-too-large response")?;
    if rejected["error"]["code"] != "IPC_FRAME_TOO_LARGE" {
        return Err(format!("engine accepted an oversized frame: {rejected}"));
    }
    engine.send(&json!({
        "v": 1,
        "kind": "request",
        "request_id": Uuid::now_v7().to_string(),
        "engine_generation": 1,
        "method": "engine.ping",
        "params": {},
    }));
    let pong = engine.next(Duration::from_secs(5)).ok_or("no ping after oversize")?;
    if pong["kind"] != "response" {
        return Err(format!("unexpected ping response: {pong}"));
    }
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
        .ok_or("no stale-generation response")?;
    if stale["error"]["code"] != "PROTOCOL_MISMATCH" {
        return Err(format!("stale generation was not rejected: {stale}"));
    }
    if !wait_until(Duration::from_secs(5), || {
        matches!(engine.child.try_wait(), Ok(Some(_)))
    }) {
        return Err("stale generation did not stop the engine".to_owned());
    }
    Ok(())
}

fn blocked_worker_keeps_control() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let script = harness(directory.path(), "blocked.py", BLOCKING_DISPATCHER)?;
    let log = directory.path().join("runs.log");
    let launch = launch_for(&script)
        .env("TRANSLY_TEST_LOG", &log)
        .env("TRANSLY_TEST_MODE", "block");
    let supervisor =
        EngineSupervisor::start(launch, EngineSettings::default()).map_err(|error| error.to_string())?;
    let job_id = id();
    let params = run_params(job_id.clone(), 1, "https://example.com".to_owned());
    std::thread::scope(|scope| {
        let run = scope.spawn(|| supervisor.run(params, Duration::from_secs(60)));
        if !wait_until(Duration::from_secs(10), || !read_lines(&log).is_empty()) {
            return Err("harness never received engine.run".to_owned());
        }
        let started = Instant::now();
        expect_ready(&supervisor)?;
        if started.elapsed() >= Duration::from_secs(2) {
            return Err("ping was blocked by the worker".to_owned());
        }
        let cancel_started = Instant::now();
        supervisor
            .cancel(job_id.clone(), 1)
            .map_err(|error| format!("cancel: {error}"))?;
        if cancel_started.elapsed() >= Duration::from_secs(2) {
            return Err("cancel was blocked by the worker".to_owned());
        }
        let outcome = run.join().map_err(|_| "run thread panicked".to_owned())?;
        if !matches!(outcome, Err(EngineError::Cancelled)) {
            return Err(format!("cancelled run returned {outcome:?}"));
        }
        Ok(())
    })?;
    let pid = supervisor.pid().ok_or("missing engine pid")?;
    supervisor
        .shutdown(Duration::from_secs(1))
        .map_err(|error| format!("shutdown: {error}"))?;
    if !wait_until(Duration::from_secs(3), || !process_alive(pid)) {
        return Err(format!("engine pid {pid} survived a blocked-worker shutdown"));
    }
    Ok(())
}

fn crash_budget_interrupts_without_replay() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let script = harness(directory.path(), "crash.py", BLOCKING_DISPATCHER)?;
    let log = directory.path().join("runs.log");
    let launch = launch_for(&script)
        .env("TRANSLY_TEST_LOG", &log)
        .env("TRANSLY_TEST_MODE", "crash");
    let settings = EngineSettings {
        max_restarts: 2,
        ..EngineSettings::default()
    };
    let supervisor = EngineSupervisor::start(launch, settings).map_err(|error| error.to_string())?;
    let events = supervisor.subscribe();
    let job_id = id();
    for attempt in 0..3u32 {
        if attempt > 0
            && !wait_until(Duration::from_secs(15), || {
                supervisor.is_ready() && supervisor.generation() == attempt + 1
            })
        {
            return Err(format!("restart {attempt} never became ready"));
        }
        let result = supervisor.run(
            run_params(job_id.clone(), attempt + 1, "https://example.com".to_owned()),
            Duration::from_secs(10),
        );
        if !matches!(result, Err(EngineError::Failed(_))) {
            return Err(format!("crash {attempt} returned {result:?}"));
        }
    }
    if !wait_until(Duration::from_secs(10), || matches!(
        supervisor.phase(),
        EnginePhase::Failed(_)
    )) {
        return Err("restart budget never failed".to_owned());
    }
    if supervisor.generation() != 3 {
        return Err(format!("expected two restarts, got generation {}", supervisor.generation()));
    }
    let mut interrupted = 0usize;
    while let Ok(event) = events.try_recv() {
        if let EngineLifecycleEvent::JobInterrupted { job_id: interrupted_job, .. } = event {
            if interrupted_job != job_id {
                return Err("interruption named another job".to_owned());
            }
            interrupted += 1;
        }
    }
    if interrupted != 3 {
        return Err(format!("expected 3 interruptions, got {interrupted}"));
    }
    let dispatches = read_lines(&log).len();
    if dispatches != 3 {
        return Err(format!("engine.run was replayed: {dispatches} dispatches"));
    }
    Ok(())
}

fn protocol_mismatch_is_fatal() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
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
    let script = harness(directory.path(), "mismatch.py", &body)?;
    match EngineSupervisor::start(launch_for(&script), EngineSettings::default()) {
        Ok(_) => return Err("incompatible protocol was accepted".to_owned()),
        Err(EngineError::Failed(EngineFailure::Protocol(_))) => {}
        Err(error) => return Err(format!("unexpected mismatch error: {error}")),
    }
    std::thread::sleep(Duration::from_millis(300));
    if read_lines(&spawns).len() != 1 {
        return Err("protocol mismatch triggered a restart".to_owned());
    }
    Ok(())
}

fn oversized_engine_frame_is_fatal() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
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
    let script = harness(directory.path(), "oversized.py", body)?;
    let settings = EngineSettings {
        max_restarts: 0,
        ..EngineSettings::default()
    };
    let supervisor = EngineSupervisor::start(launch_for(&script), settings)
        .map_err(|error| error.to_string())?;
    if !wait_until(Duration::from_secs(5), || matches!(
        supervisor.phase(),
        EnginePhase::Failed(EngineFailure::FrameTooLarge)
    )) {
        return Err(format!("oversized frame phase: {:?}", supervisor.phase()));
    }
    Ok(())
}

fn resource_verification_is_fatal() -> Result<(), String> {
    let missing = engine_dir().join("entry-does-not-exist.py");
    let launch = EngineLaunch::new(python())
        .arg(&missing)
        .cwd(engine_dir())
        .resource(&missing);
    match EngineSupervisor::start(launch, EngineSettings::default()) {
        Err(EngineError::ResourceVerification(_)) => Ok(()),
        Ok(_) => Err("missing engine resources were accepted".to_owned()),
        Err(error) => Err(format!("unexpected resource error: {error}")),
    }
}

fn stdin_eof_exits_engine() -> Result<(), String> {
    let supervisor =
        EngineSupervisor::with_defaults(real_launch()).map_err(|error| error.to_string())?;
    let pid = supervisor.pid().ok_or("missing engine pid")?;
    drop(supervisor);
    if wait_until(Duration::from_secs(4), || !process_alive(pid)) {
        Ok(())
    } else {
        Err(format!("engine pid {pid} survived parent stdin EOF"))
    }
}

fn parent_death_leaves_no_orphan() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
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
    let script = harness(directory.path(), "dying_parent.py", &body)?;
    let status = Command::new(python())
        .arg(&script)
        .current_dir(engine_dir())
        .env("PYTHONPATH", engine_dir())
        .env("TRANSLY_TEST_ENTRY", engine_entry())
        .env("TRANSLY_TEST_ENGINE_DIR", engine_dir())
        .status()
        .map_err(|error| format!("helper parent: {error}"))?;
    if !status.success() {
        return Err(format!("helper parent exited with {status}"));
    }
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .map_err(|error| format!("engine pid file: {error}"))?
        .trim()
        .parse()
        .map_err(|error| format!("engine pid: {error}"))?;
    if wait_until(Duration::from_secs(4), || !process_alive(pid)) {
        Ok(())
    } else {
        Err(format!("engine pid {pid} outlived its parent"))
    }
}

// ---------------------------------------------------------------------------
// Raw transport against the real entry
// ---------------------------------------------------------------------------

struct RawEngine {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl RawEngine {
    fn spawn() -> Result<Self, String> {
        let mut child = Command::new(python())
            .arg(engine_entry())
            .current_dir(engine_dir())
            .env("PYTHONPATH", engine_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("spawn engine: {error}"))?;
        let stdout = child.stdout.take().ok_or("engine stdout")?;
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
        Ok(Self {
            stdin: child.stdin.take().ok_or("engine stdin")?,
            child,
            lines,
        })
    }

    fn send(&mut self, frame: &Value) {
        serde_json::to_writer(&mut self.stdin, frame).expect("frame json");
        self.stdin.write_all(b"\n").expect("frame newline");
        self.stdin.flush().expect("frame flush");
    }

    fn send_raw(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stdin
            .write_all(bytes)
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|error| format!("raw frame: {error}"))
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
