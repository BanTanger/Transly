//! The local llama-server runtime: one process per model, guarded on macOS and
//! Job-contained on Windows.
//!
//! This module owns start, readiness, `/props` verification and a verified stop.
//! It does not own the 900 s idle TTL, the restart budget or the OOM chain: the
//! scheduler calls [`LocalLlmRuntime::stop`] and decides what comes next. A stop
//! only reports success after the process is reaped and the endpoint stops
//! answering, so a released GPU lease is never a guess.

pub(crate) mod diagnostics;
pub(crate) mod launch;
pub(crate) mod sys;
mod client;

use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use transly_core::{
    EffortLevel, KvCacheType, ProvenanceKind, Protocol, ProviderKind, ProviderProfile,
    TranslationParameters, TranslationUsage,
};

use crate::containment::{self, ChildContainment};
use crate::llm::error::{LlmError, LocalFailure, Origin};
use crate::llm::provider::ProviderCredential;
use crate::llm::request::{
    ActualProvenance, CancelToken, Endpoint, TranslationBatch, TranslationObserver,
    TranslationRequest,
};
use crate::llm::{json_out, prompt, MAX_REQUEST_TIMEOUT};

pub use launch::LocalEndpoint;
pub use diagnostics::RuntimeDiagnostics;

use diagnostics::DiagnosticsHandle;
use launch::LlamaLaunch;

/// The startup budget from `20-desktop-integration.md` §1.
const STARTUP_DEADLINE: Duration = Duration::from_secs(90);
/// Two seconds of grace before a stop escalates to the contained kill.
const STOP_GRACE: Duration = Duration::from_secs(6);
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(20);
/// Ready/busy probe interval from `16-model-manager.md` §7. The app polls with
/// this cadence; the runtime itself never sleeps on a policy timer.
pub const LIVENESS_PROBE_INTERVAL: Duration = Duration::from_secs(5);
/// Consecutive missed probes that count as a crash.
pub const LIVENESS_MISS_LIMIT: u32 = 3;

/// One periodic liveness result. `Crashed` means the scheduler must stop and
/// reclaim the slot before any restart decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveness {
    /// `/health` 200.
    Ready,
    /// `/health` 503 while the server is loading or busy. Never treated as
    /// ready again by itself.
    Loading,
    /// One or two missed probes. Still holding the slot.
    Unresponsive,
    /// The child exited or three consecutive probes were missed.
    Crashed,
}

/// Readiness reported by the local server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthState {
    /// `/health` returned 200.
    Ready,
    /// `/health` returned 503: the model is still loading.
    Loading,
    /// Connection refused, timed out, or answered something else.
    Unreachable,
    /// This runtime object is stopped.
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lifecycle {
    Starting,
    Running,
    Stopped,
}

/// Everything needed to start one local model. Every field comes from the
/// selected `ProviderProfile`, the verified model asset and the app's own
/// executable; none of it is a second configuration source.
pub struct LocalRuntimeSpec {
    /// The app executable that owns the `--supervise-llama` branch.
    pub supervisor_exe: PathBuf,
    /// The verified `llama-server` binary.
    pub executable: PathBuf,
    /// The verified GGUF file (first shard for a split model).
    pub model_path: PathBuf,
    /// Alias `/v1/chat/completions` will address.
    pub model_alias: String,
    pub ctx_size: u32,
    pub kv_type_k: KvCacheType,
    pub kv_type_v: KvCacheType,
    pub gpu_layers: i32,
    /// Random per-run key. Not a security boundary; the UDS/Job is.
    pub api_key: ProviderCredential,
    /// Preferred parent of the private per-run socket directory (Unix). Long
    /// paths use a private directory under `/tmp` to fit macOS `sun_path`.
    pub socket_root: PathBuf,
    /// Server session nonce recorded in the containment identity.
    pub session_nonce: String,
}

impl LocalRuntimeSpec {
    /// Build the spec from the selected local profile, so `ctx_size`, KV types
    /// and `gpu_layers` come from the one snapshot the Job requested. The alias
    /// and the verified asset paths come from the caller because they are not
    /// part of the profile.
    pub fn from_profile(
        profile: &ProviderProfile,
        supervisor_exe: impl Into<PathBuf>,
        executable: impl Into<PathBuf>,
        model_path: impl Into<PathBuf>,
        socket_root: impl Into<PathBuf>,
        model_alias: impl Into<String>,
        session_nonce: impl Into<String>,
    ) -> Result<Self, LlmError> {
        if profile.kind != ProviderKind::Local || profile.protocol != Protocol::LlamaServer {
            return Err(LlmError::UnsupportedProtocol);
        }
        let runtime = profile
            .runtime
            .as_ref()
            .ok_or(LlmError::InvalidRequest(
                "local profile has no runtime parameters",
            ))?;
        Ok(Self {
            supervisor_exe: supervisor_exe.into(),
            executable: executable.into(),
            model_path: model_path.into(),
            model_alias: model_alias.into(),
            ctx_size: runtime.ctx_size,
            kv_type_k: runtime.kv_type_k,
            kv_type_v: runtime.kv_type_v,
            gpu_layers: runtime.gpu_layers,
            api_key: ProviderCredential::ephemeral(),
            socket_root: socket_root.into(),
            session_nonce: session_nonce.into(),
        })
    }
}

impl std::fmt::Debug for LocalRuntimeSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalRuntimeSpec")
            .field("supervisor_exe", &self.supervisor_exe)
            .field("executable", &self.executable)
            .field("model_path", &self.model_path)
            .field("model_alias", &self.model_alias)
            .field("ctx_size", &self.ctx_size)
            .field("kv_type_k", &self.kv_type_k)
            .field("kv_type_v", &self.kv_type_v)
            .field("gpu_layers", &self.gpu_layers)
            .field("api_key", &self.api_key)
            .field("socket_root", &self.socket_root)
            .field("session_nonce", &self.session_nonce)
            .finish()
    }
}

pub struct LocalLlmRuntime {
    containment: ChildContainment,
    /// The guard's life pipe. Dropping it is the parent-death signal.
    life_pipe: Option<std::process::ChildStdin>,
    endpoint: LocalEndpoint,
    api_key: ProviderCredential,
    client: reqwest::blocking::Client,
    diagnostics: DiagnosticsHandle,
    readers: Vec<JoinHandle<()>>,
    #[cfg(unix)]
    socket_dir: Option<SocketDir>,
    alias: String,
    model_path: PathBuf,
    ctx_size: u32,
    runtime_version: Option<String>,
    misses: u32,
    lifecycle: Lifecycle,
}

/// The strict reply contract for one local request: one item per segment, in
/// the requested order, with that segment's id fixed by `const`. The pinned
/// llama-server compiles this to a grammar; `items: false` is rejected by its
/// schema converter, so minItems/maxItems carry the length instead.
fn translation_schema(request: &TranslationRequest) -> Option<serde_json::Value> {
    if request.segments.is_empty() {
        return None;
    }
    let prefix: Vec<serde_json::Value> = request
        .segments
        .iter()
        .map(|segment| {
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id", "text"],
                "properties": {
                    "id": { "const": segment.segment_id.as_str() },
                    "text": { "type": "string" },
                },
            })
        })
        .collect();
    let count = request.segments.len();
    Some(json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["translations"],
        "properties": {
            "translations": {
                "type": "array",
                "prefixItems": prefix,
                "minItems": count,
                "maxItems": count,
            },
        },
    }))
}

impl LocalLlmRuntime {
    /// Start the guarded (Unix) or Job-contained (Windows) llama-server and wait
    /// for `/health` 200 plus a `/props` match. On any failure the child is
    /// stopped before the error is returned.
    pub fn launch(spec: LocalRuntimeSpec) -> Result<Self, LlmError> {
        let mut runtime = platform_spawn(&spec)?;
        match runtime.await_ready() {
            Ok(()) => {
                runtime.lifecycle = Lifecycle::Running;
                Ok(runtime)
            }
            Err(error) => {
                let _ = runtime.stop();
                Err(error)
            }
        }
    }

    pub fn endpoint(&self) -> &LocalEndpoint {
        &self.endpoint
    }

    pub fn pid(&self) -> u32 {
        self.containment.identity().pid
    }

    pub fn model_alias(&self) -> &str {
        &self.alias
    }

    pub fn is_running(&self) -> bool {
        self.lifecycle == Lifecycle::Running
    }

    pub fn health(&self) -> HealthState {
        if self.lifecycle != Lifecycle::Running {
            return HealthState::Stopped;
        }
        client::health(&self.client, &client::base_url(&self.endpoint))
    }

    /// One liveness probe with the documented three-strike rule. A 503 is
    /// `Loading`, not a miss, but it is also never reported as `Ready`.
    pub fn probe(&mut self) -> Liveness {
        if self.lifecycle != Lifecycle::Running {
            return Liveness::Crashed;
        }
        if let Some(status) = self.containment.try_wait() {
            self.diagnostics
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .exit_code = status.code();
            return Liveness::Crashed;
        }
        match client::health(&self.client, &client::base_url(&self.endpoint)) {
            HealthState::Ready => {
                self.misses = 0;
                Liveness::Ready
            }
            HealthState::Loading => Liveness::Loading,
            HealthState::Unreachable | HealthState::Stopped => {
                self.misses = self.misses.saturating_add(1);
                if self.misses >= LIVENESS_MISS_LIMIT {
                    Liveness::Crashed
                } else {
                    Liveness::Unresponsive
                }
            }
        }
    }

    pub fn diagnostics(&self) -> RuntimeDiagnostics {
        diagnostics::snapshot(&self.diagnostics)
    }

    /// Translate one batch. The profile must already have passed
    /// [`crate::llm::ensure_route`]; this method re-checks its own preconditions.
    pub fn translate(
        &self,
        profile: &ProviderProfile,
        request: &TranslationRequest,
        cancel: &CancelToken,
        observer: &mut dyn TranslationObserver,
    ) -> Result<TranslationBatch, LlmError> {
        if self.lifecycle != Lifecycle::Running {
            return Err(LlmError::Stopped);
        }
        if profile.kind != ProviderKind::Local || profile.protocol != Protocol::LlamaServer {
            return Err(LlmError::UnsupportedProtocol);
        }
        request.check()?;
        let parameters = TranslationParameters {
            temperature: profile.defaults.temperature,
            top_p: None,
            top_k: None,
            // No thinking directive is sent; `enable_thinking` is explicitly off
            // when the template supports it.
            thinking: false,
            effort: EffortLevel::None,
        };
        let rendered = prompt::build_local(request, &self.alias);
        let mut body = serde_json::Map::new();
        body.insert("model".into(), json!(self.alias));
        body.insert(
            "messages".into(),
            json!([
                { "role": "system", "content": rendered.system },
                { "role": "user", "content": rendered.user },
            ]),
        );
        body.insert("temperature".into(), json!(parameters.temperature));
        body.insert("max_tokens".into(), json!(profile.defaults.max_tokens));
        body.insert("stream".into(), json!(true));
        body.insert("stream_options".into(), json!({ "include_usage": true }));
        if profile.capabilities.json_schema {
            // Pin the exact id of every requested segment position. A grammar
            // built from enum + length still permits duplicate ids, so each
            // position carries its own `const` id via `prefixItems`, and
            // minItems == maxItems == N makes a missing or extra item impossible.
            if let Some(schema) = translation_schema(request) {
                body.insert(
                    "response_format".into(),
                    json!({
                        "type": "json_schema",
                        "json_schema": { "name": "translations", "strict": true, "schema": schema },
                    }),
                );
            }
        } else if profile.capabilities.json_object {
            body.insert("response_format".into(), json!({ "type": "json_object" }));
        }
        if profile.capabilities.thinking_toggle && !profile.defaults.thinking {
            body.insert(
                "chat_template_kwargs".into(),
                json!({ "enable_thinking": false }),
            );
        }
        let encoded = serde_json::to_vec(&serde_json::Value::Object(body))
            .map_err(|_| LlmError::Runtime("local request encoding"))?;
        let timeout = Duration::from_millis(u64::from(profile.transport.timeout_ms.max(1)))
            .min(MAX_REQUEST_TIMEOUT);
        let deadline = Instant::now() + timeout;
        let outcome = client::stream_chat(
            &self.client,
            &client::base_url(&self.endpoint),
            self.api_key.secret(),
            encoded,
            deadline,
            cancel,
            observer,
        )?;
        let segments = json_out::parse(&outcome.text, request, Origin::Local)?;
        let usage = TranslationUsage {
            input_tokens: outcome
                .usage
                .as_ref()
                .and_then(|usage| usage.prompt_tokens),
            output_tokens: outcome
                .usage
                .as_ref()
                .and_then(|usage| usage.completion_tokens),
        };
        Ok(TranslationBatch {
            segments,
            provenance: ActualProvenance {
                provider_profile_id: profile.id.clone(),
                provider_profile_revision: profile.revision,
                provider_kind: ProvenanceKind::Local,
                protocol: profile.protocol,
                // The alias the server was actually launched with, not a
                // requested label that may differ.
                model_label: self.alias.clone(),
                model_asset_id: profile.model_ref.clone(),
                runtime_version: self.runtime_version.clone(),
                endpoint: match &self.endpoint {
                    LocalEndpoint::UnixSocket(path) => Endpoint::UnixSocket(path.clone()),
                    LocalEndpoint::Loopback { port } => Endpoint::Loopback(*port),
                },
                parameters,
                usage,
                prompt_template_version: prompt::TEMPLATE_VERSION.to_owned(),
                prompt_template_sha256: prompt::template_sha256(),
            },
        })
    }

    /// Stop and wait. Success means the process is reaped and nothing answers on
    /// the endpoint any more. Idempotent.
    pub fn stop(&mut self) -> Result<(), LlmError> {
        if self.lifecycle == Lifecycle::Stopped {
            return Ok(());
        }
        // Closing the life pipe lets the guard TERM, wait 2 s and KILL its child.
        // On Windows there is no guard, so the contained Job kill is the stop.
        drop(self.life_pipe.take());
        if cfg!(unix) {
            // Give the guard its documented TERM / 2 s / KILL window.
            let _ = wait_for_containment(&mut self.containment, STOP_GRACE);
        }
        // Reclaim the contained group even when the guard already exited: a dead
        // guard is not proof that its llama child released the device.
        self.containment.terminate(Duration::from_secs(2));
        let _ = wait_for_containment(&mut self.containment, Duration::from_secs(2));
        let exit = self.containment.try_wait();
        if let Some(status) = &exit {
            self.diagnostics
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .exit_code = status.code();
        }
        let still_answering = matches!(
            client::health(&self.client, &client::base_url(&self.endpoint)),
            HealthState::Ready | HealthState::Loading
        );
        #[cfg(unix)]
        drop(self.socket_dir.take());
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        self.lifecycle = Lifecycle::Stopped;
        let reaped = exit.is_some() || self.containment.try_wait().is_some();
        if !reaped || still_answering {
            return Err(LlmError::Local(LocalFailure::EndpointStillLive));
        }
        Ok(())
    }

    fn await_ready(&mut self) -> Result<(), LlmError> {
        let started = Instant::now();
        let base = client::base_url(&self.endpoint);
        loop {
            if let Some(status) = self.containment.try_wait() {
                let diagnostics = diagnostics::snapshot(&self.diagnostics);
                let exit = status.code().or(diagnostics.exit_code);
                self.diagnostics
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .exit_code = exit;
                return Err(if diagnostics.out_of_memory {
                    LlmError::OutOfMemory
                } else if diagnostics.model_load_failed {
                    LlmError::Local(LocalFailure::MissingModel)
                } else if diagnostics.template_failed {
                    LlmError::Local(LocalFailure::MissingTemplate)
                } else {
                    LlmError::Local(LocalFailure::GuardExited)
                });
            }
            match client::health(&self.client, &base) {
                HealthState::Ready => return self.verify_props(),
                HealthState::Loading | HealthState::Unreachable => {}
                HealthState::Stopped => return Err(LlmError::Stopped),
            }
            if started.elapsed() >= STARTUP_DEADLINE {
                return Err(LlmError::Local(LocalFailure::HealthDeadline));
            }
            thread::sleep(Duration::from_secs(1));
        }
    }

    /// `/props` must agree with what was asked for: the effective ctx, the model
    /// file and a real chat template. Missing template is fatal, never a reason
    /// to download or default anything.
    fn verify_props(&mut self) -> Result<(), LlmError> {
        let props = client::fetch_props(
            &self.client,
            &client::base_url(&self.endpoint),
            self.api_key.secret(),
        )?;
        let ctx = props.ctx_size.ok_or(LlmError::Local(LocalFailure::PropsMismatch))?;
        if ctx != self.ctx_size {
            return Err(LlmError::Local(LocalFailure::PropsMismatch));
        }
        match props.chat_template.as_deref() {
            Some(template) if !template.trim().is_empty() => {}
            _ => return Err(LlmError::Local(LocalFailure::MissingTemplate)),
        }
        match props.model_path.as_deref() {
            Some(path) => {
                let served = Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                let expected = self
                    .model_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                if served != expected {
                    return Err(LlmError::Local(LocalFailure::PropsMismatch));
                }
            }
            None => return Err(LlmError::Local(LocalFailure::MissingModel)),
        }
        self.runtime_version = props
            .build_info
            .map(|info| info.chars().take(200).collect::<String>())
            .filter(|info| !info.trim().is_empty());
        Ok(())
    }
}

impl Drop for LocalLlmRuntime {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn wait_for_containment(guard: &mut ChildContainment, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    loop {
        if guard.try_wait().is_some() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn session_nonce(input: &str) -> String {
    let filtered: String = input
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .take(32)
        .collect();
    if filtered.len() >= 4 {
        filtered
    } else {
        uuid::Uuid::now_v7()
            .simple()
            .to_string()
            .chars()
            .take(8)
            .collect()
    }
}

/// The guard's one handshake line.
#[derive(Deserialize)]
struct GuardEvent {
    #[serde(default)]
    schema_version: Option<u32>,
    #[serde(default)]
    event: String,
}

#[cfg(unix)]
struct SocketDir(PathBuf);

#[cfg(unix)]
impl SocketDir {
    const FILE: &'static str = "llama.sock";

    fn create(root: &Path) -> Result<Self, LlmError> {
        use std::os::unix::fs::DirBuilderExt;

        if !root.is_absolute() {
            return Err(LlmError::Guard("socket path"));
        }
        let name = format!("transly-llm-{}", uuid::Uuid::now_v7().simple());
        let path_bytes = root.as_os_str().len() + 1 + name.len() + 1 + Self::FILE.len();
        let parent = if path_bytes > launch::MAX_SOCKET_PATH_BYTES {
            // macOS TMPDIR can itself be too long for a Unix socket.
            Path::new("/tmp")
        } else {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(root)
                .map_err(|_| LlmError::Local(LocalFailure::InvalidEndpoint))?;
            root
        };
        let dir = parent.join(name);
        // Never reuse an existing directory or unlink another run's socket.
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| LlmError::Local(LocalFailure::InvalidEndpoint))?;
        Ok(Self(dir))
    }

    fn socket_path(&self) -> PathBuf {
        self.0.join(Self::FILE)
    }
}

#[cfg(unix)]
impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn platform_spawn(spec: &LocalRuntimeSpec) -> Result<LocalLlmRuntime, LlmError> {
    use std::io::Write;

    if !spec.supervisor_exe.is_absolute() || !spec.supervisor_exe.is_file() {
        return Err(LlmError::Local(LocalFailure::Spawn));
    }
    let nonce = session_nonce(&spec.session_nonce);
    let dir = SocketDir::create(&spec.socket_root)?;
    let launch = LlamaLaunch {
        executable: launch::validate_executable(&spec.executable)?,
        model_path: launch::validate_model(&spec.model_path)?,
        alias: spec.model_alias.clone(),
        ctx_size: spec.ctx_size,
        kv_type_k: spec.kv_type_k,
        kv_type_v: spec.kv_type_v,
        gpu_layers: spec.gpu_layers,
        api_key: spec.api_key.secret().to_owned(),
        endpoint: LocalEndpoint::UnixSocket(dir.socket_path()),
    };
    launch.check()?;
    let descriptor = launch.descriptor()?;
    let prepared = containment::prepare().map_err(|_| LlmError::Local(LocalFailure::Spawn))?;
    let mut command = Command::new(&spec.supervisor_exe);
    command.arg(crate::llm::guard::GUARD_FLAG);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    containment::configure(&mut command);
    let mut child = command
        .spawn()
        .map_err(|_| LlmError::Local(LocalFailure::Spawn))?;
    let session = format!("llama-{nonce}");
    let mut life_pipe = match child.stdin.take() {
        Some(pipe) => pipe,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LlmError::Local(LocalFailure::Spawn));
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut containment = prepared
        .adopt(child, &session)
        .map_err(|_| LlmError::Local(LocalFailure::Spawn))?;
    let line = match serde_json::to_string(&descriptor) {
        Ok(line) => line,
        Err(_) => {
            containment.terminate(Duration::from_secs(2));
            return Err(LlmError::Runtime("descriptor encoding"));
        }
    };
    if writeln!(life_pipe, "{line}")
        .and_then(|()| life_pipe.flush())
        .is_err()
    {
        containment.terminate(Duration::from_secs(2));
        return Err(LlmError::Local(LocalFailure::Spawn));
    }

    let diagnostics = diagnostics::handle();
    let started = match stdout {
        Some(stdout) => await_guard_started(stdout),
        None => Err(LlmError::Local(LocalFailure::Spawn)),
    };
    let reader = match started {
        Ok(reader) => reader,
        Err(error) => {
            containment.terminate(Duration::from_secs(2));
            return Err(error);
        }
    };
    let mut readers = vec![reader];
    if let Some(stderr) = stderr {
        readers.push(diagnostics::spawn_guard_metadata(stderr, diagnostics.clone()));
    }
    let client = client::build_client(&launch.endpoint, MAX_REQUEST_TIMEOUT)?;
    Ok(LocalLlmRuntime {
        containment,
        life_pipe: Some(life_pipe),
        endpoint: launch.endpoint,
        api_key: spec.api_key.clone(),
        client,
        diagnostics,
        readers,
        socket_dir: Some(dir),
        alias: launch.alias,
        model_path: launch.model_path,
        ctx_size: launch.ctx_size,
        runtime_version: None,
        misses: 0,
        lifecycle: Lifecycle::Starting,
    })
}

/// The guard reports its spawned child on the first stdout line. The reader
/// thread then drains the pipe so the guard can never block on a full buffer.
#[cfg(unix)]
fn await_guard_started(stdout: ChildStdout) -> Result<JoinHandle<()>, LlmError> {
    use std::io::{BufRead, BufReader};

    use crate::llm::local::launch::DESCRIPTOR_SCHEMA;

    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let outcome = match reader.read_line(&mut line) {
            Ok(0) => Err(LlmError::Local(LocalFailure::GuardExited)),
            Ok(_) => match serde_json::from_str::<GuardEvent>(line.trim()) {
                Ok(event)
                    if event.event == "started"
                        && event.schema_version == Some(DESCRIPTOR_SCHEMA) =>
                {
                    Ok(())
                }
                Ok(event) if event.event == "rejected" => {
                    Err(LlmError::Local(LocalFailure::GuardRejected))
                }
                _ => Err(LlmError::Guard("guard handshake")),
            },
            Err(_) => Err(LlmError::Local(LocalFailure::GuardExited)),
        };
        let _ = sender.send(outcome);
        let mut sink = String::new();
        loop {
            sink.clear();
            match reader.read_line(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });
    match receiver.recv_timeout(HANDSHAKE_DEADLINE) {
        Ok(outcome) => outcome.map(|()| reader),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(LlmError::Local(LocalFailure::HealthDeadline)),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(LlmError::Local(LocalFailure::GuardExited))
        }
    }
}

#[cfg(windows)]
fn platform_spawn(spec: &LocalRuntimeSpec) -> Result<LocalLlmRuntime, LlmError> {
    let launch = LlamaLaunch {
        executable: launch::validate_executable(&spec.executable)?,
        model_path: launch::validate_model(&spec.model_path)?,
        alias: spec.model_alias.clone(),
        ctx_size: spec.ctx_size,
        kv_type_k: spec.kv_type_k,
        kv_type_v: spec.kv_type_v,
        gpu_layers: spec.gpu_layers,
        api_key: spec.api_key.secret().to_owned(),
        endpoint: LocalEndpoint::Loopback { port: 0 },
    };
    launch.check()?;
    let mut command = Command::new(&launch.executable);
    command.args(launch.arguments());
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let prepared = containment::prepare().map_err(|_| LlmError::Local(LocalFailure::Spawn))?;
    containment::configure(&mut command);
    let mut child = command
        .spawn()
        .map_err(|_| LlmError::Local(LocalFailure::Spawn))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let containment = match prepared.adopt(child, &session_nonce(&spec.session_nonce)) {
        Ok(containment) => containment,
        Err(_) => {
            return Err(LlmError::Local(LocalFailure::Spawn));
        }
    };
    let diagnostics = diagnostics::handle();
    let mut readers = Vec::new();
    let port = match stdout {
        Some(stdout) => {
            let (port, reader) = discover_port(stdout)?;
            readers.push(reader);
            port
        }
        None => return Err(LlmError::Local(LocalFailure::Spawn)),
    };
    if let Some(stderr) = stderr {
        readers.push(diagnostics::spawn_llama_stderr(stderr, diagnostics.clone()));
    }
    let endpoint = LocalEndpoint::Loopback { port };
    let client = client::build_client(&endpoint, MAX_REQUEST_TIMEOUT)?;
    Ok(LocalLlmRuntime {
        containment,
        life_pipe: None,
        endpoint,
        api_key: spec.api_key.clone(),
        client,
        diagnostics,
        readers,
        alias: launch.alias,
        model_path: launch.model_path,
        ctx_size: launch.ctx_size,
        runtime_version: None,
        misses: 0,
        lifecycle: Lifecycle::Starting,
    })
}

/// llama-server with `--port 0` prints the bound port. Parse it from the stream.
#[cfg(windows)]
fn discover_port(stdout: ChildStdout) -> Result<(u16, JoinHandle<()>), LlmError> {
    use std::io::{BufRead, BufReader};

    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut sent = false;
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if !sent {
                if let Some(port) = parse_listening_port(&line) {
                    let _ = sender.send(port);
                    sent = true;
                }
            }
        }
    });
    match receiver.recv_timeout(HANDSHAKE_DEADLINE) {
        Ok(port) => Ok((port, reader)),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(LlmError::Local(LocalFailure::HealthDeadline)),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(LlmError::Local(LocalFailure::GuardExited))
        }
    }
}

#[cfg(windows)]
fn parse_listening_port(line: &str) -> Option<u16> {
    let marker = "127.0.0.1:";
    let start = line.find(marker)? + marker.len();
    let digits: String = line[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn long_data_root_gets_private_bindable_sockets_and_independent_cleanup() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("Library/Application Support/com.transly.app/transly/llm-sockets");
        let first = SocketDir::create(&root).unwrap();
        let second = SocketDir::create(&root).unwrap();
        let socket = first.socket_path();
        let parent = socket.parent().unwrap();
        assert!(socket.as_os_str().len() <= 100);
        assert_eq!(parent.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let listener = UnixListener::bind(&socket).unwrap();
        let other = UnixListener::bind(second.socket_path()).unwrap();
        drop(listener);
        drop(first);
        assert!(!parent.exists());
        assert!(second.socket_path().exists());
        drop(other);
    }

    #[test]
    fn session_nonce_is_filesystem_safe() {
        assert_eq!(session_nonce("../a-b_c-1234"), "abc1234");
        let generated = session_nonce("");
        assert_eq!(generated.len(), 8);
        assert!(generated.chars().all(|character| character.is_ascii_alphanumeric()));
    }

    fn request_with_ids(count: usize) -> TranslationRequest {
        let segments = (0..count)
            .map(|_| crate::llm::request::TranslationSegment {
                segment_id: transly_core::Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap(),
                source_text: "hello".to_owned(),
                source_revision: 1,
                context: Vec::new(),
            })
            .collect();
        TranslationRequest {
            job_id: transly_core::Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap(),
            generation: 1,
            source_lang: transly_core::Lang::try_from("en".to_owned()).unwrap(),
            target_lang: transly_core::Lang::try_from("zh-Hans".to_owned()).unwrap(),
            quality: transly_core::Quality::Standard,
            context_mode: transly_core::ContextMode::SentenceWindow,
            segments,
            glossary: Vec::new(),
        }
    }

    #[test]
    fn local_qwen_keeps_each_source_under_its_own_id_without_sentence_neighbours() {
        let mut request = request_with_ids(2);
        request.segments[0].source_text = "Read the atlas.".into();
        request.segments[1].source_text = "Check the context:\nPage 12.".into();
        for (index, neighbour) in [(0, 1), (1, 0)] {
            let other = &request.segments[neighbour];
            let context = crate::llm::ContextSegment {
                segment_id: other.segment_id.clone(),
                source_text: other.source_text.clone(),
                source_revision: other.source_revision,
            };
            request.segments[index].context.push(context);
        }
        request.glossary.push(crate::llm::GlossaryEntry {
            source: "atlas".into(),
            target: "地图集".into(),
            match_mode: transly_core::MatchMode::Word,
            case_sensitive: true,
            note: "reference book".into(),
        });

        let alias = "qwen3-4b-q4_k_m";
        let local = prompt::build_local(&request, alias);
        let cloud = prompt::build(&request);
        assert!(cloud.user.contains("context:\n- Read the atlas.\nsource:"));
        assert_eq!(prompt::build_local(&request, "hunyuan-mt-7b-q4_k_m").user, cloud.user);
        request.context_mode = transly_core::ContextMode::ComicPage;
        assert_eq!(prompt::build_local(&request, alias).user, cloud.user);

        request.context_mode = transly_core::ContextMode::SentenceWindow;
        for segment in &mut request.segments {
            segment.context.clear();
        }
        let plain = prompt::build(&request);
        assert_eq!(local.system, plain.system);
        assert_eq!(local.user, plain.user);
        assert!(local.user.contains("atlas => 地图集 (word, case-sensitive) note: reference book"));
        assert!(local.user.contains(&format!(
            "=== {} ===\nsource:\nRead the atlas.\n=== {} ===\nsource:\nCheck the context:\nPage 12.\n",
            request.segments[0].segment_id.as_str(),
            request.segments[1].segment_id.as_str(),
        )));
    }

    #[test]
    fn hunyuan_placeholder_or_missing_second_id_cannot_be_committed() {
        let request = request_with_ids(2);
        let schema = translation_schema(&request).expect("translation schema");
        let translations = &schema["properties"]["translations"];
        assert_eq!(translations["minItems"], 2);
        for (index, segment) in request.segments.iter().enumerate() {
            assert_eq!(translations["prefixItems"][index]["properties"]["id"]["const"],
                segment.segment_id.as_str());
        }
        let placeholder = r#"{"translations":[{"id":"seg-1","text":"译文"}]}"#;
        assert!(json_out::parse(placeholder, &request, Origin::Local).is_err());
    }

    #[test]
    fn a_one_segment_request_schema_pins_only_that_id() {
        let request = request_with_ids(1);
        let schema = translation_schema(&request).expect("schema");
        let translations = &schema["properties"]["translations"];
        let prefix = translations["prefixItems"].as_array().expect("prefixItems");
        assert_eq!(prefix.len(), 1);
        assert_eq!(
            prefix[0]["properties"]["id"]["const"].as_str(),
            Some(request.segments[0].segment_id.as_str())
        );
        assert_eq!(translations["minItems"], serde_json::json!(1));
        assert_eq!(translations["maxItems"], serde_json::json!(1));
    }

    #[test]
    fn the_schema_pins_every_requested_id_at_its_own_position() {
        let request = request_with_ids(3);
        let schema = translation_schema(&request).expect("schema");
        let translations = &schema["properties"]["translations"];
        let prefix = translations["prefixItems"]
            .as_array()
            .expect("prefixItems");
        assert_eq!(prefix.len(), 3);
        let mut ids = std::collections::BTreeSet::new();
        for (position, entry) in prefix.iter().enumerate() {
            let id = entry["properties"]["id"]["const"]
                .as_str()
                .expect("const id");
            assert_eq!(id, request.segments[position].segment_id.as_str());
            assert!(ids.insert(id.to_owned()), "duplicate const id in schema");
            assert_eq!(entry["additionalProperties"], serde_json::json!(false));
        }
        assert_eq!(translations["minItems"], serde_json::json!(3));
        assert_eq!(translations["maxItems"], serde_json::json!(3));
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    }

    #[cfg(windows)]
    #[test]
    fn parses_the_bound_port() {
        assert_eq!(
            parse_listening_port("main: server is listening on http://127.0.0.1:54321"),
            Some(54321)
        );
        assert_eq!(parse_listening_port("no port here"), None);
    }
}

/// The scheduler's only stopping hook. `Ok` is returned only after
/// [`LocalLlmRuntime::stop`] reaped the child and the endpoint went silent, so a
/// released GPU lease is never an assumption.
impl crate::scheduler::RuntimeControl for LocalLlmRuntime {
    fn stop_and_wait(
        &mut self,
        _lease: &crate::scheduler::Lease,
    ) -> Result<(), crate::scheduler::StopError> {
        self.stop().map_err(|error| match error {
            LlmError::Local(LocalFailure::EndpointStillLive) => {
                crate::scheduler::StopError::StillRunning
            }
            other => crate::scheduler::StopError::Failed(other.reason().to_owned()),
        })
    }
}
