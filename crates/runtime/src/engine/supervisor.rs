//! The single engine supervisor: spawn, handshake, probes, bounded restarts and
//! generation-scoped interruption.
//!
//! `engine.run` is never replayed. A failing process ends its started Jobs as
//! interrupted; resuming them is the canonical Job state machine's decision.

use crate::engine::frame::{encode_line, FrameError, IncomingFrame};
use crate::engine::protocol;
use crate::engine::transport::{Diagnostics, Transport, TransportEvent};
use crate::engine::{
    EngineError, EngineFailure,
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use transly_core::{
    EngineEvent, EngineRunParams, EngineState, Id, Stage, UnitResult, Validate,
};

/// Everything the supervisor needs to start one engine process.
#[derive(Clone, Debug)]
pub struct EngineLaunch {
    executable: PathBuf,
    args: Vec<std::ffi::OsString>,
    cwd: Option<PathBuf>,
    env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    data_endpoint: String,
    resources: Vec<PathBuf>,
}

impl EngineLaunch {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            data_endpoint: "stdio".to_owned(),
            resources: Vec::new(),
        }
    }

    pub fn arg(mut self, argument: impl AsRef<std::ffi::OsStr>) -> Self {
        self.args.push(argument.as_ref().to_owned());
        self
    }

    pub fn args<I, S>(mut self, arguments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.args
            .extend(arguments.into_iter().map(|argument| argument.as_ref().to_owned()));
        self
    }

    pub fn cwd(mut self, directory: impl Into<PathBuf>) -> Self {
        self.cwd = Some(directory.into());
        self
    }

    pub fn env(
        mut self,
        key: impl AsRef<std::ffi::OsStr>,
        value: impl AsRef<std::ffi::OsStr>,
    ) -> Self {
        self.env.push((
            key.as_ref().to_owned(),
            value.as_ref().to_owned(),
        ));
        self
    }

    /// Non-empty audio endpoint handed to `engine.hello`. Until T20 provides a
    /// UDS/named pipe the control channel advertises `stdio`.
    pub fn data_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.data_endpoint = endpoint.into();
        self
    }

    /// A file or directory that must exist before the engine is spawned.
    pub fn resource(mut self, path: impl AsRef<Path>) -> Self {
        self.resources.push(path.as_ref().to_path_buf());
        self
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn data_endpoint_str(&self) -> &str {
        &self.data_endpoint
    }

    pub(crate) fn arguments(&self) -> &[std::ffi::OsString] {
        &self.args
    }

    pub(crate) fn working_directory(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    pub(crate) fn environment(&self) -> &[(std::ffi::OsString, std::ffi::OsString)] {
        &self.env
    }

    fn verify(&self) -> Result<(), EngineError> {
        if self.data_endpoint.trim().is_empty() {
            return Err(EngineError::ResourceVerification(
                "data endpoint is empty".to_owned(),
            ));
        }
        resolve_executable(&self.executable)?;
        for resource in &self.resources {
            let resolved = resource.canonicalize().map_err(|error| {
                EngineError::ResourceVerification(format!("{}: {error}", resource.display()))
            })?;
            if !resolved.is_file() && !resolved.is_dir() {
                return Err(EngineError::ResourceVerification(format!(
                    "{} is neither a file nor a directory",
                    resource.display()
                )));
            }
        }
        if let Some(cwd) = &self.cwd {
            if !cwd.is_dir() {
                return Err(EngineError::ResourceVerification(format!(
                    "working directory {} does not exist",
                    cwd.display()
                )));
            }
        }
        Ok(())
    }
}

fn resolve_executable(path: &Path) -> Result<PathBuf, EngineError> {
    if path.components().count() > 1 || path.is_absolute() {
        let resolved = path.canonicalize().map_err(|error| {
            EngineError::ResourceVerification(format!("{}: {error}", path.display()))
        })?;
        if !resolved.is_file() {
            return Err(EngineError::ResourceVerification(format!(
                "{} is not a file",
                resolved.display()
            )));
        }
        return Ok(resolved);
    }
    let search = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&search) {
        for candidate in executable_candidates(&directory, path) {
            if candidate.is_file() {
                return candidate.canonicalize().map_err(|error| {
                    EngineError::ResourceVerification(format!("{}: {error}", candidate.display()))
                });
            }
        }
    }
    Err(EngineError::ResourceVerification(format!(
        "{} was not found on PATH",
        path.display()
    )))
}

#[cfg(not(windows))]
fn executable_candidates(directory: &Path, name: &Path) -> Vec<PathBuf> {
    vec![directory.join(name)]
}

#[cfg(windows)]
fn executable_candidates(directory: &Path, name: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![directory.join(name)];
    if name.extension().is_none() {
        let extensions = std::env::var_os("PATHEXT").unwrap_or_default();
        for extension in std::env::split_paths(&extensions) {
            let suffix = extension.to_string_lossy();
            let suffix = suffix.trim_start_matches('.');
            if suffix.is_empty() {
                continue;
            }
            let mut candidate = std::ffi::OsString::from(directory.join(name));
            candidate.push(".");
            candidate.push(suffix);
            candidates.push(PathBuf::from(candidate));
        }
    }
    candidates
}

/// Probe and restart policy from `docs/design/20-desktop-integration.md` §1.
#[derive(Clone, Debug)]
pub struct EngineSettings {
    pub handshake_timeout: Duration,
    pub ping_interval: Duration,
    pub ping_deadline: Duration,
    pub probe_failures: u32,
    pub cancel_deadline: Duration,
    pub release_deadline: Duration,
    pub restart_window: Duration,
    pub max_restarts: u32,
    pub backoff: Vec<Duration>,
    pub graceful_exit: Duration,
    pub shutdown_grace: Duration,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(15),
            ping_interval: Duration::from_secs(5),
            ping_deadline: Duration::from_secs(2),
            probe_failures: 3,
            cancel_deadline: Duration::from_secs(2),
            release_deadline: Duration::from_secs(2),
            restart_window: Duration::from_secs(5 * 60),
            max_restarts: 2,
            backoff: vec![Duration::from_secs(1), Duration::from_secs(2)],
            graceful_exit: Duration::from_secs(3),
            shutdown_grace: Duration::from_secs(3),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveJob {
    pub job_id: Id,
    pub generation: u32,
}

#[derive(Clone, Debug)]
pub enum EngineLifecycleEvent {
    Ready { generation: u32 },
    Progress(EngineEvent),
    JobInterrupted { job_id: Id, generation: u32 },
    Failed { reason: EngineFailure },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnginePhase {
    Starting,
    Ready,
    Backoff,
    Failed(EngineFailure),
    Stopped,
}

#[derive(Default)]
struct EventHubInner {
    senders: Mutex<Vec<Sender<EngineLifecycleEvent>>>,
}

#[derive(Clone, Default)]
struct EventHub {
    inner: Arc<EventHubInner>,
}

impl EventHub {
    fn subscribe(&self) -> Receiver<EngineLifecycleEvent> {
        let (sender, receiver) = mpsc::channel();
        self.inner
            .senders
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(sender);
        receiver
    }

    fn send(&self, event: EngineLifecycleEvent) {
        let mut senders = self
            .inner
            .senders
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        senders.retain(|sender| sender.send(event.clone()).is_ok());
    }
}

struct EngineProcess {
    generation: u32,
    transport: Transport,
    pending: Mutex<HashMap<String, Sender<Result<IncomingFrame, EngineError>>>>,
    failure: Mutex<Option<EngineFailure>>,
    failure_tx: Sender<EngineFailure>,
    events: EventHub,
}

/// How often a progress-tapped wait wakes to drain the event channel.
const PROGRESS_PUMP_INTERVAL: Duration = Duration::from_millis(50);

/// The per-run view of one Job's progress events.
struct EventTap<'job, 'callback> {
    events: Receiver<EngineLifecycleEvent>,
    job_id: &'job Id,
    generation: u32,
    callback: Option<&'callback mut dyn FnMut(&EngineEvent)>,
    playback_bytes: Option<u64>,
    cancel_deadline: Duration,
}

fn drain_progress(tap: &mut EventTap<'_, '_>) -> bool {
    let mut advanced = false;
    while let Ok(event) = tap.events.try_recv() {
        if let EngineLifecycleEvent::Progress(progress) = event {
            if progress.job_id != *tap.job_id || progress.generation != tap.generation {
                continue;
            }
            if let Some(bytes) = &mut tap.playback_bytes {
                if progress.payload.stage == Stage::ProbeMedia && progress.payload.completed > *bytes {
                    *bytes = progress.payload.completed;
                    advanced = true;
                }
            }
            if let Some(callback) = &mut tap.callback {
                callback(&progress);
            }
        }
    }
    advanced
}

impl EngineProcess {
    fn cancel(&self, job_id: Id, generation: u32, deadline: Duration) -> Result<(), EngineError> {
        let request = protocol::cancel(self.generation, generation, job_id);
        let bytes = encode_request(&request)?;
        let frame = self.request(bytes, request.request_id.as_str(), deadline)?;
        protocol::response_accepted(frame)
    }

    fn request(
        &self,
        bytes: Vec<u8>,
        request_id: &str,
        deadline: Duration,
    ) -> Result<IncomingFrame, EngineError> {
        self.request_written(bytes, request_id, deadline).1
    }

    /// Returns whether the frame left this process before waiting for the answer.
    /// `false` means the work never started and must not be reported as a Job
    /// interruption.
    fn request_written(
        &self,
        bytes: Vec<u8>,
        request_id: &str,
        deadline: Duration,
    ) -> (bool, Result<IncomingFrame, EngineError>) {
        self.request_written_with_events(bytes, request_id, deadline, None)
    }

    /// Like [`Self::request_written`], but drains this Job's progress events
    /// while the answer is outstanding. Events arrive on their own frames, so a
    /// blocking `recv` would starve them until the stage returned.
    fn request_written_with_events(
        &self,
        bytes: Vec<u8>,
        request_id: &str,
        deadline: Duration,
        mut tap: Option<EventTap<'_, '_>>,
    ) -> (bool, Result<IncomingFrame, EngineError>) {
        let failure = self.failure.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(reason) = failure.as_ref() {
            return (false, Err(EngineError::Failed(reason.clone())));
        }
        let (sender, receiver) = mpsc::channel();
        self.pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(request_id.to_owned(), sender);
        drop(failure);
        let written = self.transport.send(&bytes);
        if let Err(error) = written {
            self.pending
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(request_id);
            return (false, Err(error));
        }
        let waited = if let Some(tap) = tap.as_mut() {
            let mut expires_at = Instant::now() + deadline;
            // A short tick keeps progress fresh without polling the transport.
            loop {
                let remaining = expires_at.saturating_duration_since(Instant::now());
                match receiver.recv_timeout(remaining.min(PROGRESS_PUMP_INTERVAL)) {
                    Ok(result) => {
                        // Frames arrive in stdout order, so every progress event
                        // written before the response is already in the channel.
                        drain_progress(tap);
                        break Ok(result);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if drain_progress(tap) {
                            expires_at = Instant::now() + deadline;
                        } else if Instant::now() >= expires_at {
                            if tap.playback_bytes.is_some() {
                                // Cancel acknowledges the token, not completion. Wait for the
                                // original run to release the generation before cleanup.
                                let grace = tap.cancel_deadline;
                                if self.cancel(tap.job_id.clone(), tap.generation, grace).is_err()
                                    || !matches!(receiver.recv_timeout(grace), Ok(Ok(_)))
                                {
                                    self.fail(EngineFailure::Timeout);
                                    self.transport.terminate(grace);
                                }
                            }
                            break Err(EngineError::Timeout);
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break Err(EngineError::Stopped),
                }
            }
        } else {
            match receiver.recv_timeout(deadline) {
                Ok(result) => Ok(result),
                Err(RecvTimeoutError::Timeout) => Err(EngineError::Timeout),
                Err(RecvTimeoutError::Disconnected) => Err(EngineError::Stopped),
            }
        };
        match waited {
            Ok(result) => (true, result),
            Err(error) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(request_id);
                (true, Err(error))
            }
        }
    }

    fn resolve(&self, frame: IncomingFrame) {
        let request_id = match &frame {
            IncomingFrame::Response(response) => response.request_id.as_str(),
            IncomingFrame::Error(error) => error.request_id.as_str(),
            IncomingFrame::Event(_) => return,
        };
        let sender = self
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(request_id);
        if let Some(sender) = sender {
            let _ = sender.send(Ok(frame));
        }
    }

    fn fail(&self, failure: EngineFailure) {
        {
            let mut slot = self
                .failure
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if slot.is_some() {
                return;
            }
            *slot = Some(failure.clone());
        }
        self.fail_all(match &failure {
            EngineFailure::Shutdown => EngineError::Cancelled,
            other => EngineError::Failed(other.clone()),
        });
        let _ = self.failure_tx.send(failure);
    }

    fn fail_all(&self, error: EngineError) {
        let pending = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            std::mem::take(&mut *pending)
        };
        for (_, sender) in pending {
            let _ = sender.send(Err(clone_error(&error)));
        }
    }
}

fn clone_error(error: &EngineError) -> EngineError {
    match error {
        EngineError::Stopped => EngineError::Stopped,
        EngineError::NotReady { component } => EngineError::NotReady {
            component: component.clone(),
        },
        EngineError::Timeout => EngineError::Timeout,
        EngineError::HandshakeTimeout => EngineError::HandshakeTimeout,
        EngineError::FrameTooLarge => EngineError::FrameTooLarge,
        EngineError::StaleGeneration => EngineError::StaleGeneration,
        EngineError::ProtocolMismatch => EngineError::ProtocolMismatch,
        EngineError::Cancelled => EngineError::Cancelled,
        EngineError::InvalidFrame(detail) => EngineError::InvalidFrame(detail),
        EngineError::InvalidRequest(detail) => EngineError::InvalidRequest(detail),
        EngineError::Failed(failure) => EngineError::Failed(failure.clone()),
        EngineError::Containment(detail) => EngineError::Containment(detail.clone()),
        EngineError::ResourceVerification(detail) => {
            EngineError::ResourceVerification(detail.clone())
        }
        EngineError::Spawn(error) => EngineError::Spawn(std::io::Error::new(
            error.kind(),
            error.to_string(),
        )),
        EngineError::Io(error) => {
            EngineError::Io(std::io::Error::new(error.kind(), error.to_string()))
        }
        EngineError::Transport { code, retryable, domain_code } => EngineError::Transport {
            code: *code,
            retryable: *retryable,
            domain_code: *domain_code,
        },
    }
}

struct RestartBudget {
    window: Duration,
    max_restarts: u32,
    failures: VecDeque<Instant>,
}

impl RestartBudget {
    fn new(window: Duration, max_restarts: u32) -> Self {
        Self {
            window,
            max_restarts,
            failures: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        while let Some(front) = self.failures.front() {
            if now.duration_since(*front) >= self.window {
                self.failures.pop_front();
            } else {
                break;
            }
        }
    }

    fn record(&mut self, now: Instant) {
        self.prune(now);
        self.failures.push_back(now);
    }

    fn exhausted(&self) -> bool {
        self.failures.len() as u32 > self.max_restarts
    }

    fn backoff(&self, settings: &EngineSettings) -> Duration {
        if settings.backoff.is_empty() {
            return Duration::from_secs(1);
        }
        let index = self.failures.len().saturating_sub(1);
        settings
            .backoff
            .get(index)
            .copied()
            .unwrap_or_else(|| *settings.backoff.last().expect("non-empty"))
    }
}

struct Inner {
    launch: EngineLaunch,
    settings: EngineSettings,
    session_nonce: Id,
    next_generation: AtomicU32,
    phase: Mutex<EnginePhase>,
    current: Mutex<Option<Arc<EngineProcess>>>,
    active: Mutex<BTreeMap<String, ActiveJob>>,
    budget: Mutex<RestartBudget>,
    events: EventHub,
    shutdown: AtomicBool,
    expecting_exit: AtomicBool,
}

impl Inner {
    fn phase(&self) -> EnginePhase {
        self.phase
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn set_phase(&self, phase: EnginePhase) {
        *self
            .phase
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = phase;
    }

    fn current_process(&self) -> Option<Arc<EngineProcess>> {
        self.current
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn clear_current(&self) -> Option<Arc<EngineProcess>> {
        self.current
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
    }

    fn interrupt_active_jobs(&self) {
        let jobs: Vec<ActiveJob> = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            std::mem::take(&mut *active).into_values().collect()
        };
        for job in jobs {
            self.events.send(EngineLifecycleEvent::JobInterrupted {
                job_id: job.job_id,
                generation: job.generation,
            });
        }
    }

    fn record_failure(&self) -> (bool, Duration) {
        let now = Instant::now();
        let mut budget = self
            .budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        budget.record(now);
        let exhausted = budget.exhausted();
        let backoff = budget.backoff(&self.settings);
        (exhausted, backoff)
    }
}

/// One supervisor owns exactly one engine process at a time.
pub struct EngineSupervisor {
    inner: Arc<Inner>,
    lifecycle: Mutex<Option<JoinHandle<()>>>,
}

impl EngineSupervisor {
    pub fn start(launch: EngineLaunch, settings: EngineSettings) -> Result<Self, EngineError> {
        Self::start_cancellable(launch, settings, || false)
    }

    /// Cancel a pending first handshake through the same teardown as timeout.
    pub fn start_cancellable(
        launch: EngineLaunch,
        settings: EngineSettings,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, EngineError> {
        if cancelled() {
            return Err(EngineError::Cancelled);
        }
        launch.verify()?;
        let session_nonce = protocol::next_request_id();
        let inner = Arc::new(Inner {
            launch,
            budget: Mutex::new(RestartBudget::new(
                settings.restart_window,
                settings.max_restarts,
            )),
            settings,
            session_nonce,
            next_generation: AtomicU32::new(0),
            phase: Mutex::new(EnginePhase::Starting),
            current: Mutex::new(None),
            active: Mutex::new(BTreeMap::new()),
            events: EventHub::default(),
            shutdown: AtomicBool::new(false),
            expecting_exit: AtomicBool::new(false),
        });
        let (started_tx, started_rx) = mpsc::channel();
        let lifecycle_inner = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("transly-engine-lifecycle".to_owned())
            .spawn(move || run_lifecycle(lifecycle_inner, started_tx))
            .map_err(EngineError::Spawn)?;
        let timeout = inner.settings.handshake_timeout + Duration::from_secs(5);
        let started = Instant::now();
        let result = loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if cancelled() {
                break Err(EngineError::Cancelled);
            }
            if remaining.is_zero() {
                break Err(EngineError::HandshakeTimeout);
            }
            match started_rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break Err(EngineError::Stopped),
                Ok(result) => break Ok(result),
            }
        };
        match result {
            Ok(Ok(())) => Ok(Self {
                inner,
                lifecycle: Mutex::new(Some(handle)),
            }),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            Err(error) => {
                inner.shutdown.store(true, Ordering::SeqCst);
                inner.expecting_exit.store(true, Ordering::SeqCst);
                if let Some(process) = inner.clear_current() {
                    process.transport.close_stdin();
                    process.transport.terminate(Duration::from_millis(500));
                }
                let _ = handle.join();
                Err(error)
            }
        }
    }

    pub fn with_defaults(launch: EngineLaunch) -> Result<Self, EngineError> {
        Self::start(launch, EngineSettings::default())
    }

    pub fn subscribe(&self) -> Receiver<EngineLifecycleEvent> {
        self.inner.events.subscribe()
    }

    pub fn phase(&self) -> EnginePhase {
        self.inner.phase()
    }

    pub fn is_ready(&self) -> bool {
        self.process().is_ok()
    }

    pub fn generation(&self) -> u32 {
        self.inner
            .current_process()
            .map(|process| process.generation)
            .unwrap_or_else(|| self.inner.next_generation.load(Ordering::SeqCst))
    }

    pub fn pid(&self) -> Option<u32> {
        self.process().ok().map(|process| process.transport.pid())
    }

    pub fn diagnostics(&self) -> Diagnostics {
        self.inner
            .current_process()
            .map(|process| process.transport.diagnostics())
            .unwrap_or_default()
    }

    pub fn active_jobs(&self) -> Vec<ActiveJob> {
        self.inner
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn process(&self) -> Result<Arc<EngineProcess>, EngineError> {
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return Err(EngineError::Stopped);
        }
        match self.inner.phase() {
            EnginePhase::Ready => {
                let process = self
                    .inner
                    .current_process()
                    .ok_or(EngineError::NotReady { component: None })?;
                let failure = process.failure.lock()
                    .unwrap_or_else(|poison| poison.into_inner()).clone();
                match failure {
                    Some(reason) => Err(EngineError::Failed(reason)),
                    None => Ok(process),
                }
            }
            EnginePhase::Failed(failure) => Err(EngineError::Failed(failure)),
            EnginePhase::Stopped => Err(EngineError::Stopped),
            _ => Err(EngineError::NotReady { component: None }),
        }
    }

    pub fn ping(&self, deadline: Duration) -> Result<EngineState, EngineError> {
        let process = self.process()?;
        let request = protocol::ping(process.generation);
        let request_id = request.request_id.as_str().to_owned();
        let bytes = encode_request(&request)?;
        let frame = process.request(bytes, &request_id, deadline)?;
        protocol::response_state(frame)
    }

    /// Dispatch one unit. `engine.run` is written once; a failed process ends the
    /// Job as interrupted instead of replaying it.
    pub fn run(
        &self,
        params: EngineRunParams,
        deadline: Duration,
    ) -> Result<UnitResult, EngineError> {
        self.run_inner(params, deadline, None)
    }

    /// Dispatch one unit while forwarding its `job.progress` events.
    ///
    /// The engine writes progress as its own event frames, so the wait for the
    /// response pumps this Job's events instead of blocking until the stage
    /// returns. The callback runs on the calling (Job worker) thread.
    pub fn run_with_progress(
        &self,
        params: EngineRunParams,
        deadline: Duration,
        on_progress: impl FnMut(&EngineEvent),
    ) -> Result<UnitResult, EngineError> {
        let mut on_progress = on_progress;
        self.run_inner(params, deadline, Some(&mut on_progress))
    }

    fn run_inner(
        &self,
        params: EngineRunParams,
        deadline: Duration,
        on_progress: Option<&mut dyn FnMut(&EngineEvent)>,
    ) -> Result<UnitResult, EngineError> {
        params.validate().map_err(EngineError::InvalidRequest)?;
        let process = self.process()?;
        let job_id = params.job_id.clone();
        let job_generation = params.generation;
        {
            let mut active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            // A running Job keeps its generation until the process ends and the
            // canonical Job is interrupted. Overwriting the entry would lose
            // that interruption and could replay work, so reject instead.
            if active.contains_key(job_id.as_str()) {
                return Err(EngineError::InvalidRequest(
                    "job generation is already running",
                ));
            }
            active.insert(
                job_id.as_str().to_owned(),
                ActiveJob {
                    job_id: job_id.clone(),
                    generation: job_generation,
                },
            );
        }
        let playback = params.unit.stage == Stage::ProbeMedia;
        let request = protocol::run(process.generation, params);
        let request_id = request.request_id.as_str().to_owned();
        let bytes = match encode_request(&request) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.inner
                    .active
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(job_id.as_str());
                return Err(error);
            }
        };
        let tap = (playback || on_progress.is_some()).then(|| EventTap {
            events: process.events.subscribe(),
            job_id: &job_id,
            generation: job_generation,
            callback: on_progress,
            playback_bytes: playback.then_some(0),
            cancel_deadline: self.inner.settings.cancel_deadline,
        });
        let (written, result) = process.request_written_with_events(
            bytes, &request_id, deadline, tap,
        );
        let result = result.and_then(protocol::response_unit);
        match result {
            Ok(unit) => {
                self.inner
                    .active
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(job_id.as_str());
                Ok(unit)
            }
            Err(error) => {
                if !written
                    || !keeps_job_active(&error)
                    || (playback && matches!(error, EngineError::Timeout))
                {
                    self.inner
                        .active
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .remove(job_id.as_str());
                }
                Err(error)
            }
        }
    }

    pub fn cancel(&self, job_id: Id, generation: u32) -> Result<(), EngineError> {
        self.process()?.cancel(job_id, generation, self.inner.settings.cancel_deadline)
    }

    pub fn release_gpu(&self, lease_id: Id) -> Result<(), EngineError> {
        let process = self.process()?;
        let request = protocol::release_gpu(process.generation, lease_id);
        let request_id = request.request_id.as_str().to_owned();
        let bytes = encode_request(&request)?;
        let result = process
            .request(bytes, &request_id, self.inner.settings.release_deadline)
            .and_then(protocol::response_accepted);
        if result.is_err() {
            self.inner.set_phase(EnginePhase::Backoff);
            process.fail(EngineFailure::IpcEof);
            process.transport.terminate(self.inner.settings.graceful_exit);
        }
        result
    }

    /// Graceful stop: send `engine.shutdown`, wait for the process, then stop the
    /// lifecycle thread. A process that ignores the deadline is killed with its
    /// own group.
    pub fn shutdown(&self, deadline: Duration) -> Result<(), EngineError> {
        self.stop(Some(deadline))
    }

    fn stop(&self, deadline: Option<Duration>) -> Result<(), EngineError> {
        let expires = Instant::now() + deadline.unwrap_or(Duration::from_secs(3));
        let reap_grace = self.inner.settings.shutdown_grace;
        self.inner.shutdown.store(true, Ordering::SeqCst);
        self.inner.expecting_exit.store(true, Ordering::SeqCst);
        let mut result = Ok(());
        if let Some(process) = self.inner.clear_current() {
            process.fail(EngineFailure::Shutdown);
            let frame = deadline.and_then(|grace| {
                let millis = grace.as_millis().min(u32::MAX as u128) as u32;
                encode_request(&protocol::shutdown(process.generation, millis)).ok()
            });
            if process.transport.shutdown(frame, expires, reap_grace).is_none() {
                result = Err(EngineError::Timeout);
            }
        }
        if let Some(handle) = self
            .lifecycle
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
        {
            while !handle.is_finished() {
                if Instant::now() >= expires + reap_grace {
                    return Err(EngineError::Timeout);
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = handle.join();
        }
        result
    }
}

fn keeps_job_active(error: &EngineError) -> bool {
    matches!(
        error,
        EngineError::Timeout
            | EngineError::Stopped
            | EngineError::StaleGeneration
            | EngineError::Failed(_)
    )
}

impl Drop for EngineSupervisor {
    fn drop(&mut self) {
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.stop(None);
    }
}

fn encode_request<T: serde::Serialize>(request: &T) -> Result<Vec<u8>, EngineError> {
    encode_line(request).map_err(|error| match error {
        FrameError::TooLarge => EngineError::FrameTooLarge,
        other => EngineError::InvalidFrame(other.detail()),
    })
}

fn run_lifecycle(inner: Arc<Inner>, started: Sender<Result<(), EngineError>>) {
    let mut first = true;
    loop {
        if inner.shutdown.load(Ordering::SeqCst) {
            inner.set_phase(EnginePhase::Stopped);
            return;
        }
        let generation = inner.next_generation.fetch_add(1, Ordering::SeqCst) + 1;
        inner.set_phase(EnginePhase::Starting);

        let spawned = Transport::spawn(&inner.launch, inner.session_nonce.as_str());
        let (transport, events) = match spawned {
            Ok(value) => value,
            Err(error) => {
                let failure = failure_from_error(&error);
                if first {
                    fail_start(&inner, &started, error, failure);
                    return;
                }
                if !restart_or_fail(&inner, failure) {
                    return;
                }
                continue;
            }
        };

        let (failure_tx, failure_rx) = mpsc::channel();
        let process = Arc::new(EngineProcess {
            generation,
            transport,
            pending: Mutex::new(HashMap::new()),
            failure: Mutex::new(None),
            failure_tx,
            events: inner.events.clone(),
        });
        *inner
            .current
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::clone(&process));
        if inner.shutdown.load(Ordering::SeqCst) {
            if let Some(process) = inner.clear_current() {
                process.transport.terminate(inner.settings.shutdown_grace);
            }
            inner.set_phase(EnginePhase::Stopped);
            return;
        }

        let route_process = Arc::clone(&process);
        if thread::Builder::new()
            .name("transly-engine-router".to_owned())
            .spawn(move || route_frames(route_process, events))
            .is_err()
        {
            process.fail(EngineFailure::Spawn(
                "frame router thread could not start".to_owned(),
            ));
        }

        match handshake(&inner, &process) {
            Ok(()) => {}
            Err(error) => {
                if let Some(process) = inner.clear_current() {
                    process.transport.terminate(inner.settings.graceful_exit);
                }
                let failure = failure_from_error(&error);
                if first || failure.is_fatal() {
                    fail_start(&inner, &started, error, failure);
                    return;
                }
                if !restart_or_fail(&inner, failure) {
                    return;
                }
                continue;
            }
        }

        inner.set_phase(EnginePhase::Ready);
        if first {
            first = false;
            let _ = started.send(Ok(()));
        }
        inner
            .events
            .send(EngineLifecycleEvent::Ready { generation });

        let failure = probe(&inner, &process, &failure_rx);
        if let Some(process) = inner.clear_current() {
            process.transport.terminate(inner.settings.graceful_exit);
        }

        if inner.shutdown.load(Ordering::SeqCst) || matches!(failure, EngineFailure::Shutdown) {
            inner.set_phase(EnginePhase::Stopped);
            return;
        }

        inner.interrupt_active_jobs();
        if !restart_or_fail(&inner, failure) {
            return;
        }
    }
}

fn fail_start(
    inner: &Arc<Inner>,
    started: &Sender<Result<(), EngineError>>,
    error: EngineError,
    failure: EngineFailure,
) {
    inner.set_phase(EnginePhase::Failed(failure.clone()));
    inner
        .events
        .send(EngineLifecycleEvent::Failed { reason: failure });
    let _ = started.send(Err(error));
}

fn restart_or_fail(inner: &Arc<Inner>, failure: EngineFailure) -> bool {
    if failure.is_fatal() {
        inner.set_phase(EnginePhase::Failed(failure.clone()));
        inner
            .events
            .send(EngineLifecycleEvent::Failed { reason: failure });
        return false;
    }
    let (exhausted, backoff) = inner.record_failure();
    if exhausted {
        inner.set_phase(EnginePhase::Failed(failure.clone()));
        inner
            .events
            .send(EngineLifecycleEvent::Failed { reason: failure });
        return false;
    }
    inner.set_phase(EnginePhase::Backoff);
    thread::sleep(backoff);
    if inner.shutdown.load(Ordering::SeqCst) {
        inner.set_phase(EnginePhase::Stopped);
        return false;
    }
    true
}

fn failure_from_error(error: &EngineError) -> EngineFailure {
    match error {
        EngineError::ProtocolMismatch => EngineFailure::Protocol("protocol mismatch"),
        EngineError::StaleGeneration => EngineFailure::Protocol("stale generation"),
        EngineError::Timeout | EngineError::HandshakeTimeout => EngineFailure::Timeout,
        EngineError::FrameTooLarge => EngineFailure::FrameTooLarge,
        EngineError::Failed(failure) => failure.clone(),
        EngineError::Stopped => EngineFailure::IpcEof,
        EngineError::Spawn(error) => EngineFailure::Spawn(error.to_string()),
        EngineError::Containment(detail) => EngineFailure::Containment(detail.clone()),
        EngineError::Io(_) => EngineFailure::IpcEof,
        EngineError::InvalidFrame(detail) => EngineFailure::Protocol(detail),
        other => EngineFailure::Protocol(other_display(other)),
    }
}

fn other_display(error: &EngineError) -> &'static str {
    match error {
        EngineError::NotReady { .. } => "engine not ready",
        EngineError::Cancelled => "engine cancelled",
        EngineError::Transport { .. } => "engine reported an error",
        EngineError::ResourceVerification(_) => "resource verification",
        EngineError::InvalidRequest(_) => "invalid request",
        _ => "engine request failed",
    }
}

fn handshake(inner: &Arc<Inner>, process: &Arc<EngineProcess>) -> Result<(), EngineError> {
    let request = protocol::hello(
        process.generation,
        &inner.session_nonce,
        inner.launch.data_endpoint_str(),
    );
    let request_id = request.request_id.as_str().to_owned();
    let bytes = encode_request(&request)?;
    let frame = process.request(bytes, &request_id, inner.settings.handshake_timeout)?;
    if let IncomingFrame::Response(response) = &frame {
        if response.engine_generation != process.generation {
            return Err(EngineError::StaleGeneration);
        }
    }
    protocol::response_state(frame).map(|_| ())
}

fn ping_process(inner: &Arc<Inner>, process: &Arc<EngineProcess>) -> Result<EngineState, EngineError> {
    let request = protocol::ping(process.generation);
    let request_id = request.request_id.as_str().to_owned();
    let bytes = encode_request(&request)?;
    let frame = process.request(bytes, &request_id, inner.settings.ping_deadline)?;
    protocol::response_state(frame)
}

fn probe(
    inner: &Arc<Inner>,
    process: &Arc<EngineProcess>,
    failures: &Receiver<EngineFailure>,
) -> EngineFailure {
    let mut consecutive = 0u32;
    loop {
        if inner.shutdown.load(Ordering::SeqCst) || inner.expecting_exit.load(Ordering::SeqCst) {
            return EngineFailure::Shutdown;
        }
        match failures.recv_timeout(inner.settings.ping_interval) {
            Ok(failure) => return failure,
            Err(RecvTimeoutError::Disconnected) => return EngineFailure::IpcEof,
            Err(RecvTimeoutError::Timeout) => match ping_process(inner, process) {
                Ok(_) => consecutive = 0,
                Err(EngineError::ProtocolMismatch) => {
                    return EngineFailure::Protocol("protocol mismatch")
                }
                Err(_) => {
                    consecutive += 1;
                    if consecutive >= inner.settings.probe_failures {
                        return EngineFailure::Timeout;
                    }
                }
            },
        }
    }
}

fn route_frames(process: Arc<EngineProcess>, events: Receiver<TransportEvent>) {
    while let Ok(event) = events.recv() {
        match event {
            TransportEvent::Frame(IncomingFrame::Response(response)) => {
                if response.engine_generation != process.generation {
                    stale(&process);
                    return;
                }
                process.resolve(IncomingFrame::Response(response));
            }
            TransportEvent::Frame(IncomingFrame::Error(error)) => {
                if error.engine_generation != process.generation {
                    stale(&process);
                    return;
                }
                process.resolve(IncomingFrame::Error(error));
            }
            TransportEvent::Frame(IncomingFrame::Event(event)) => {
                if event.engine_generation != process.generation {
                    stale(&process);
                    return;
                }
                process
                    .events
                    .send(EngineLifecycleEvent::Progress(event));
            }
            TransportEvent::Ended(failure) => {
                process.fail(failure);
                return;
            }
        }
    }
    process.fail(EngineFailure::IpcEof);
}

fn stale(process: &Arc<EngineProcess>) {
    process.fail_all(EngineError::StaleGeneration);
    process.fail(EngineFailure::Protocol("stale generation"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_budget_allows_two_restarts_and_then_fails() {
        let mut budget = RestartBudget::new(Duration::from_secs(300), 2);
        let start = Instant::now();
        budget.record(start);
        assert!(!budget.exhausted());
        budget.record(start + Duration::from_secs(1));
        assert!(!budget.exhausted());
        budget.record(start + Duration::from_secs(2));
        assert!(budget.exhausted());
    }

    #[test]
    fn restart_budget_forgets_failures_outside_the_window() {
        let mut budget = RestartBudget::new(Duration::from_secs(300), 2);
        let start = Instant::now();
        budget.record(start);
        budget.record(start + Duration::from_secs(10));
        let later = start + Duration::from_secs(400);
        budget.record(later);
        assert!(!budget.exhausted());
    }

    #[test]
    fn restart_backoff_matches_the_documented_steps() {
        let settings = EngineSettings::default();
        let mut budget = RestartBudget::new(settings.restart_window, settings.max_restarts);
        let start = Instant::now();
        budget.record(start);
        assert_eq!(budget.backoff(&settings), Duration::from_secs(1));
        budget.record(start);
        assert_eq!(budget.backoff(&settings), Duration::from_secs(2));
    }

    #[test]
    fn stderr_classification_rejects_anything_else() {
        use crate::engine::transport::classify;

        assert_eq!(
            classify("transly-engine info engine_started"),
            Some("engine_started".to_owned())
        );
        assert_eq!(classify("Traceback (most recent call last)"), None);
        assert_eq!(
            classify("transly-engine error dispatch_failed /Users/x.jpg"),
            None
        );
    }
}
