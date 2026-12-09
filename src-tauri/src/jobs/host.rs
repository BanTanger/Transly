//! The canonical Job host: one data root, one writer, one engine supervisor,
//! one dispatcher, one worker.
//!
//! The host is the only place that opens the store and the supervisor. The
//! WebView never sees this type directly: T31 registers thin commands that call
//! the same functions the developer driver calls through [`JobHost::invoke`].

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use transly_core::{
    ApiError, Asset, ErrorCode, Id, InputRef, JobEvent, Label, ProviderProfile, Stage,
};
use transly_runtime::engine::{
    EngineLaunch, EnginePhase, EngineSettings, EngineSupervisor, PROTOCOL_VERSION,
};
use transly_runtime::llm::{
    CancelToken, LocalLlmRuntime, LlmError, ProviderCredential,
};
use transly_runtime::scheduler::{Clock, FailureClass, RestartBudget, SystemClock, IDLE_TTL};
use transly_runtime::secrets::{default_store, SecretRef, SecretStore};
use transly_store::{Assets, Database, StoreError};

use crate::jobs::dispatch::{ModelCallOutcome, StageDispatch};
use crate::jobs::error::{api_error, JobFailure};
use crate::jobs::{recover, store_ext, worker};

/// Builds an already-started local runtime for one validated model asset. The
/// T09 scheduler or the T31 wiring supplies this; with no factory a local
/// profile fails as `MODEL_UNAVAILABLE` and never falls through to the cloud.
pub type LocalRuntimeFactory =
    Arc<dyn Fn(&ProviderProfile, &Asset) -> Result<LocalLlmRuntime, LlmError> + Send + Sync>;

/// The Job-layer seam that installs a missing catalog model so a failed stage
/// can retry. Tests override it with a recorder; production drives the real
/// model service through [`Host::install_catalog_model`]. Arguments are the
/// catalog id, the derived intent key and the Job's cancel token.
pub type ModelAutoInstaller =
    Arc<dyn Fn(&str, &str, &CancelToken) -> Result<(), JobFailure> + Send + Sync>;

pub struct JobHostConfig {
    /// Fresh or existing data root. The application owns the single-instance
    /// lock above it; the host never opens a second lock.
    pub data_root: PathBuf,
    /// Packaged engine (or a test engine) launched through the T03 supervisor.
    pub engine: EngineLaunch,
    /// Explicitly selected provider profile. Never a default cloud profile.
    pub provider_profile: Option<ProviderProfile>,
    /// In-memory credential. Never serialized, logged or sent to Python.
    pub provider_credential: Option<ProviderCredential>,
    /// Product default is `false`; a cloud profile requires this and an explicit
    /// selected profile id.
    pub cloud_enabled: bool,
    pub local_runtime: Option<LocalRuntimeFactory>,
    /// Test seam for the fixed dispatcher. `None` builds the real
    /// `PipelineDispatcher`.
    pub dispatcher: Option<Arc<dyn StageDispatch>>,
    /// An engine already owned by the desktop bootstrap. When set, the host
    /// adopts it instead of starting a second engine.
    pub supervisor: Option<Arc<EngineSupervisor>>,
    /// OS credential store for BYOK provider keys. The key never reaches the
    /// database or the WebView; only this store holds it.
    pub secrets: Arc<dyn SecretStore>,
    /// The native-capture seam (T12). The default is the real host-OS platform
    /// (`transly_capture::product_platform()`, or the `Unsupported` platform
    /// where none exists); tests and the driver override it with
    /// [`transly_capture::FakePlatform`] through [`Self::with_capture`].
    pub capture: Arc<dyn transly_capture::Platform>,
    /// The engine's granted workspace. The delivered OCR registration writes
    /// `ocr-<job_id>.json` there; the quick-result flow reads that artifact
    /// instead of inventing block geometry in Rust.
    pub workspace: Option<PathBuf>,
    /// Spawn the single Job worker thread. Product is `true`; a command-surface
    /// test that never wants the worker to consume a queued Job sets this
    /// `false` through [`Self::without_worker`].
    pub worker: bool,
    /// Packaged resource directory, so the model service can find the staged
    /// `llama-server` for its hardware probe. `None` in tests keeps the probe
    /// on host facts only.
    pub resources: Option<PathBuf>,
    /// The models root the model service installs into and reads from. `None`
    /// falls back to `<data_root>/models`; the desktop shell always sets the
    /// resolved install-location root.
    pub models_root: Option<PathBuf>,
    /// Test seam for the Job-initiated model install. `None` uses the real
    /// model service through [`Host::install_catalog_model`].
    pub model_installer: Option<ModelAutoInstaller>,
}

impl JobHostConfig {
    pub fn new(data_root: impl Into<PathBuf>, engine: EngineLaunch) -> Self {
        Self {
            data_root: data_root.into(),
            engine,
            provider_profile: None,
            provider_credential: None,
            cloud_enabled: false,
            local_runtime: None,
            dispatcher: None,
            supervisor: None,
            secrets: Arc::from(default_store()),
            capture: transly_capture::product_platform(),
            workspace: None,
            worker: true,
            resources: None,
            models_root: None,
            model_installer: None,
        }
    }

    /// Pin the models root instead of the `<data_root>/models` default.
    pub fn with_models_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.models_root = Some(root.into());
        self
    }

    /// Install the test seam a failed Job stage calls instead of the real
    /// model service.
    pub fn with_model_installer(mut self, installer: ModelAutoInstaller) -> Self {
        self.model_installer = Some(installer);
        self
    }

    pub fn with_resources(mut self, resources: impl Into<PathBuf>) -> Self {
        self.resources = Some(resources.into());
        self
    }

    pub fn without_worker(mut self) -> Self {
        self.worker = false;
        self
    }

    pub fn with_secret_store(mut self, secrets: Arc<dyn SecretStore>) -> Self {
        self.secrets = secrets;
        self
    }

    pub fn with_supervisor(mut self, supervisor: Arc<EngineSupervisor>) -> Self {
        self.supervisor = Some(supervisor);
        self
    }

    pub fn with_provider_profile(mut self, profile: ProviderProfile) -> Self {
        self.provider_profile = Some(profile);
        self
    }

    pub fn with_provider_credential(mut self, credential: ProviderCredential) -> Self {
        self.provider_credential = Some(credential);
        self
    }

    pub fn with_cloud_enabled(mut self, enabled: bool) -> Self {
        self.cloud_enabled = enabled;
        self
    }

    pub fn with_local_runtime(mut self, factory: LocalRuntimeFactory) -> Self {
        self.local_runtime = Some(factory);
        self
    }

    pub fn with_dispatcher(mut self, dispatcher: Arc<dyn StageDispatch>) -> Self {
        self.dispatcher = Some(dispatcher);
        self
    }

    pub fn with_capture(mut self, capture: Arc<dyn transly_capture::Platform>) -> Self {
        self.capture = capture;
        self
    }

    pub fn with_workspace(mut self, workspace: impl Into<PathBuf>) -> Self {
        self.workspace = Some(workspace.into());
        self
    }
}

/// One provider-call observation. No source or target text, no path, no key.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelCallObservation {
    pub job_id: Id,
    pub generation: u32,
    pub stage: Stage,
    pub segment_ids: Vec<Id>,
    pub context_segment_ids: Vec<Id>,
    /// Context slots whose text was replaced by `[blocked]`.
    pub redacted_context_segment_ids: Vec<Id>,
    pub provider_profile_id: Id,
    pub model_label: String,
    pub outcome: ModelCallOutcome,
}

/// Events for in-process consumers (driver and, later, the Tauri bridge).
#[derive(Clone, Debug)]
pub enum JobHostEvent {
    Job(JobEvent),
    ModelRequestStarted {
        job_id: Id,
        generation: u32,
        stage: Stage,
        segment_ids: Vec<Id>,
    },
    ModelRequestFinished {
        job_id: Id,
        generation: u32,
        stage: Stage,
        outcome: ModelCallOutcome,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineDiagnostics {
    pub ready: bool,
    pub pid: Option<u32>,
    pub generation: u32,
    pub protocol_version: u32,
}

pub(crate) struct Host {
    pub(crate) data_root: PathBuf,
    pub(crate) db: Arc<Database>,
    pub(crate) assets: Assets,
    pub(crate) supervisor: Option<Arc<EngineSupervisor>>,
    pub(crate) dispatcher: Arc<dyn StageDispatch>,
    pub(crate) profile: Option<ProviderProfile>,
    pub(crate) credential: Option<ProviderCredential>,
    pub(crate) cloud_enabled: bool,
    pub(crate) local_runtime: Option<LocalRuntimeFactory>,
    queue: Mutex<VecDeque<Id>>,
    ready: Condvar,
    pub(crate) tokens: Mutex<HashMap<String, CancelToken>>,
    subscribers: Mutex<Vec<mpsc::Sender<JobHostEvent>>>,
    pub(crate) observations: Mutex<Vec<ModelCallObservation>>,
    pub(crate) stopping: AtomicBool,
    pub(crate) secrets: Arc<dyn SecretStore>,
    pub(crate) capture: crate::commands::capture::CaptureState,
    pub(crate) workspace: Option<PathBuf>,
    pub(crate) speech: crate::speech::SpeechState,
    /// The in-memory subtitle-bar session (T33). It never reaches SQLite; the
    /// cue table, clock and calibration region live here while the bar window
    /// is open.
    pub(crate) speech_window: crate::speech_window::BarState,
    /// The in-memory quick-result session. It never reaches SQLite; the Job it
    /// points at is canonical and survives the window.
    pub(crate) quick_result: Mutex<crate::quick_result::Session>,
    /// Transient video input refs (URL + browser + media path) for the current
    /// run. Never persisted: a video Job holds only `Document.source_ref` and an
    /// input fingerprint, so a restart requires re-input (T18/T21).
    pub(crate) video_refs: Mutex<HashMap<String, InputRef>>,
    /// The resident model service (T22 model manager). `None` means the start
    /// has not succeeded yet. A start that failed is retried by the next
    /// `models_*` command through [`Host::model_operations`], not cached for the
    /// whole session, so 重新检测 can bring the service back.
    models: Mutex<Option<Arc<crate::model_operations::ModelOperations>>>,
    /// Where [`Host::model_operations`] builds the service when the start at
    /// host open did not succeed.
    models_root: PathBuf,
    models_resources: Option<PathBuf>,
    /// The Job-initiated model-install seam; `None` uses the real service.
    model_installer: Option<ModelAutoInstaller>,
    /// The one loaded local model. One process per host, exactly like §7's
    /// single GPU lease: a Job takes it while it translates and gives it back,
    /// so a second Job cannot start a second llama-server.
    local_session: Mutex<Option<LocalSession>>,
    /// Ordinary-crash restarts for the local runtime, keyed by catalog id.
    local_restarts: Mutex<RestartBudget>,
    local_clock: Arc<SystemClock>,
}

pub(crate) struct LocalSession {
    pub(crate) asset_id: Id,
    pub(crate) profile_id: Id,
    catalog_id: String,
    /// `None` while a Job holds it; the Job puts it back after the batch.
    runtime: Option<LocalLlmRuntime>,
    busy: bool,
    last_used: Instant,
    started_at: Instant,
}

impl Host {
    pub(crate) fn enqueue(&self, job_id: Id) {
        let mut queue = self.queue.lock().unwrap_or_else(|poison| poison.into_inner());
        if !queue.contains(&job_id) {
            queue.push_back(job_id.clone());
        }
        drop(queue);
        let mut event = crate::logging::LogEvent::new("info", "jobs", "job_queued");
        event.job_id = Some(job_id.as_str().to_owned());
        crate::logging::log_event(event);
        self.ready.notify_one();
    }

    pub(crate) fn next_job(&self) -> Option<Id> {
        let mut queue = self.queue.lock().unwrap_or_else(|poison| poison.into_inner());
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(job_id) = queue.pop_front() {
                return Some(job_id);
            }
            queue = self
                .ready
                .wait(queue)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    pub(crate) fn publish(&self, event: JobHostEvent) {
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        subscribers.retain(|sender| sender.send(event.clone()).is_ok());
    }

    pub(crate) fn subscribe(&self) -> mpsc::Receiver<JobHostEvent> {
        let (sender, receiver) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(sender);
        receiver
    }

    /// The resident model service, starting it on first use after a failed
    /// start. A start that failed at host open is not cached for the session:
    /// the next `models_*` command tries again, so 重新检测 is a real retry.
    pub(crate) fn model_operations(&self) -> Option<Arc<crate::model_operations::ModelOperations>> {
        let mut slot = self.models.lock().unwrap_or_else(|poison| poison.into_inner());
        if slot.is_none() {
            *slot = crate::model_operations::build(
                &self.models_root,
                self.models_resources.as_deref(),
            )
            .map(Arc::new);
        }
        slot.clone()
    }

    /// The catalog id a failed stage may auto-install, or `None` when the
    /// failure names no component or that component must not be auto-installed
    /// (an unknown id, an offline package, an unshipped runtime or a gated
    /// license without a persisted acceptance).
    pub(crate) fn missing_model_catalog_id(&self, failure: &JobFailure) -> Option<String> {
        let component = failure.component.as_ref()?.as_str().to_owned();
        let operations = self.model_operations()?;
        if crate::model_operations::auto_install_blocked(&operations, self.db.as_ref(), &component)
            .is_some()
        {
            return None;
        }
        Some(component)
    }

    /// Install a missing catalog model and wait for it to reach `Installed`.
    /// The seam runs when a test supplied one; production asks the model
    /// service to download the exact entry and polls the operation. Download
    /// ownership stays in `ModelManager`.
    pub(crate) fn install_catalog_model(
        &self,
        job_id: &Id,
        generation: u32,
        catalog_id: &str,
        cancel: &CancelToken,
    ) -> Result<(), JobFailure> {
        let intent_key = format!("job:{}:{}:{}", job_id.as_str(), generation, catalog_id);
        if let Some(installer) = &self.model_installer {
            return installer(catalog_id, &intent_key, cancel);
        }
        let operations = self.model_operations().ok_or_else(|| {
            JobFailure::new(ErrorCode::ModelUnavailable, "error.model_unavailable", false)
                .missing_component(component_label(catalog_id))
        })?;
        let snapshot = crate::model_operations::models_auto_install(
            &operations,
            self.db.as_ref(),
            catalog_id,
            &intent_key,
        )
        .map_err(|_| {
            JobFailure::new(ErrorCode::ModelUnavailable, "error.model_unavailable", false)
                .missing_component(component_label(catalog_id))
        })?;
        let operation_id = snapshot.operation_id;
        loop {
            if cancel.is_cancelled() {
                let _ = crate::model_operations::models_cancel(
                    &operations,
                    crate::model_operations::OperationArgs {
                        operation_id: operation_id.to_string(),
                    },
                );
                return Err(JobFailure::new(ErrorCode::Cancelled, "error.cancelled", false));
            }
            if self.shutting_down() {
                return Err(JobFailure::new(ErrorCode::Cancelled, "error.cancelled", false));
            }
            match operations.manager().operation(operation_id) {
                Some(snapshot) if snapshot.phase == transly_runtime::model_install::OperationPhase::Installed => {
                    return Ok(());
                }
                Some(snapshot)
                    if matches!(
                        snapshot.phase,
                        transly_runtime::model_install::OperationPhase::Failed
                            | transly_runtime::model_install::OperationPhase::Cancelled
                            | transly_runtime::model_install::OperationPhase::Paused
                    ) =>
                {
                    return Err(JobFailure::new(
                        ErrorCode::ModelUnavailable,
                        "error.model_unavailable",
                        false,
                    )
                    .missing_component(component_label(catalog_id)));
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    pub(crate) fn record_observation(&self, observation: ModelCallObservation) {
        self.observations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(observation);
    }

    pub(crate) fn token(&self, job_id: &Id) -> CancelToken {
        let mut tokens = self.tokens.lock().unwrap_or_else(|poison| poison.into_inner());
        tokens
            .entry(job_id.as_str().to_owned())
            .or_insert_with(CancelToken::new)
            .clone()
    }

    pub(crate) fn cancel_token(&self, job_id: &Id) {
        let token = {
            let tokens = self.tokens.lock().unwrap_or_else(|poison| poison.into_inner());
            tokens.get(job_id.as_str()).cloned()
        };
        if let Some(token) = token {
            token.cancel();
        }
    }

    pub(crate) fn forget_token(&self, job_id: &Id) {
        self.tokens
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(job_id.as_str());
    }

    /// Store the transient video input ref for one Job run.
    pub(crate) fn store_video_ref(&self, job_id: &Id, input_ref: InputRef) {
        self.video_refs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(job_id.as_str().to_owned(), input_ref);
    }

    /// The transient video input ref, or `None` after a restart (re-input).
    pub(crate) fn video_ref(&self, job_id: &Id) -> Option<InputRef> {
        self.video_refs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(job_id.as_str())
            .cloned()
    }

    /// Drop the transient video input ref (signed URL / media path) once the Job
    /// reaches its terminal path; the signed media identity never outlives a run.
    pub(crate) fn forget_video_ref(&self, job_id: &Id) {
        self.video_refs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(job_id.as_str());
    }

    pub(crate) fn shutting_down(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Delete a Job's unsaved `job_temp` assets (row and file). Called when the
    /// Job reaches a terminal state and at exit, so a recording the user never
    /// explicitly saved is removed instead of leaking into history or exports.
    /// `retain_recording` promotes the Asset to `persistent` first, so an
    /// explicit save survives this sweep untouched.
    pub(crate) fn delete_job_temp_assets(&self, job_id: &Id) -> Result<(), JobFailure> {
        let assets = store_ext::job_temp_assets(self.db.as_ref(), job_id)?;
        for (asset_id, relative_path) in assets {
            match self.assets.absolute(&relative_path) {
                Ok(path) => {
                    let _ = std::fs::remove_file(&path);
                }
                Err(_) => {}
            }
            self.db
                .delete_asset(asset_id)
                .map_err(JobFailure::from)?;
        }
        Ok(())
    }

    /// Resolve the credential a cloud request may use. The in-memory credential
    /// wins when set (an env-file key from a validation run, or a smoke token);
    /// otherwise the profile's `api_key_ref` is parsed and read from the OS
    /// secret store. A `SecretError` or a missing secret yields `None`, so no
    /// caller can reach the network without a resolved key. The secret is never
    /// logged or serialized here.
    pub(crate) fn resolve_credential(
        &self,
        profile: &ProviderProfile,
    ) -> Option<ProviderCredential> {
        if let Some(credential) = &self.credential {
            return Some(credential.clone());
        }
        let reference = SecretRef::parse(profile.api_key_ref.as_deref()?).ok()?;
        match self.secrets.get(&reference) {
            Ok(Some(secret)) => Some(ProviderCredential::new(secret)),
            Ok(None) | Err(_) => None,
        }
    }

    /// The model asset the host currently has loaded, idle or in a Job.
    pub(crate) fn local_loaded_asset(&self) -> Option<Id> {
        let slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        slot.as_ref()
            .filter(|session| session.runtime.is_some() || session.busy)
            .map(|session| session.asset_id.clone())
    }

    /// Hand the loaded runtime to one Job. The session stays in the host with
    /// an empty slot and `busy`, so `models_unload` reports busy instead of
    /// stopping a process under a live request.
    pub(crate) fn take_local_runtime(&self, profile_id: &Id) -> Option<LocalLlmRuntime> {
        let mut slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let session = slot.as_mut()?;
        if session.busy || &session.profile_id != profile_id {
            return None;
        }
        let runtime = session.runtime.take()?;
        session.busy = true;
        session.last_used = Instant::now();
        Some(runtime)
    }

    /// True when a session exists that this profile may not use: another model,
    /// a Job holding it, or a slot whose runtime was taken. The worker must not
    /// start a second llama-server in that state.
    pub(crate) fn local_session_conflict(&self, profile_id: &Id) -> bool {
        let slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        slot.as_ref()
            .is_some_and(|session| session.busy || &session.profile_id != profile_id)
    }

    /// A Job's runtime stopped answering. Drop the session, reap the process,
    /// and charge one ordinary failure to the model's rolling budget so the next
    /// load backs off instead of reusing a dead object.
    pub(crate) fn discard_crashed_local_runtime(
        &self,
        profile_id: &Id,
        mut runtime: LocalLlmRuntime,
    ) {
        let mut slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let session = match slot.as_ref() {
            Some(session) if &session.profile_id == profile_id => slot.take(),
            _ => None,
        };
        let _ = runtime.stop();
        let Some(session) = session else {
            return;
        };
        let now = self.local_clock.now();
        let mut budget = self
            .local_restarts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        budget.record_failure(&session.catalog_id, now, FailureClass::Ordinary);
    }

    /// Put a Job's runtime back. A stop that raced the unload discards it here
    /// rather than leaking a process.
    pub(crate) fn restore_local_runtime(&self, profile_id: &Id, runtime: LocalLlmRuntime) {
        let mut slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match slot.as_mut() {
            Some(session) if &session.profile_id == profile_id => {
                session.runtime = Some(runtime);
                session.busy = false;
                session.last_used = Instant::now();
            }
            _ => {
                let mut runtime = runtime;
                let _ = runtime.stop();
            }
        }
    }

    /// Start (or keep) the model a user asked to load. Idempotent for the same
    /// profile; a different model stops the old process first.
    pub(crate) fn load_local_runtime(
        &self,
        profile: &ProviderProfile,
        asset: &Asset,
    ) -> Result<(), LlmError> {
        let mut slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(session) = slot.as_ref() {
            if session.profile_id == profile.id && (session.runtime.is_some() || session.busy) {
                return Ok(());
            }
            if session.busy {
                return Err(LlmError::Local(transly_runtime::llm::LocalFailure::Busy));
            }
        }
        if let Some(mut previous) = slot.take() {
            if let Some(mut runtime) = previous.runtime.take() {
                let _ = runtime.stop();
            }
        }
        let Some(factory) = self.local_runtime.as_ref() else {
            return Err(LlmError::InvalidRequest(
                "local runtime factory is not installed",
            ));
        };
        let catalog_id = asset
            .metadata
            .model
            .as_ref()
            .map(|model| model.catalog_id.as_str().to_owned())
            .unwrap_or_else(|| profile.id.as_str().to_owned());
        if self.local_circuit_open(&catalog_id) {
            return Err(LlmError::Local(
                transly_runtime::llm::LocalFailure::CircuitOpen,
            ));
        }
        match factory(profile, asset) {
            Ok(runtime) => {
                *slot = Some(LocalSession {
                    asset_id: asset.id.clone(),
                    profile_id: profile.id.clone(),
                    catalog_id,
                    runtime: Some(runtime),
                    busy: false,
                    last_used: Instant::now(),
                    started_at: Instant::now(),
                });
                Ok(())
            }
            Err(error) => {
                let class = match error.failure_class() {
                    transly_runtime::llm::FailureClass::Deterministic => {
                        FailureClass::Deterministic
                    }
                    _ => FailureClass::Ordinary,
                };
                let now = self.local_clock.now();
                let mut budget = self
                    .local_restarts
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                let decision = budget.record_failure(&catalog_id, now, class);
                Err(error).inspect(|_| {
                    if let transly_runtime::scheduler::RestartDecision::Exhausted { .. } = decision
                    {
                        crate::logging::log_event(crate::logging::LogEvent::new(
                            "error",
                            "local_runtime",
                            "circuit_open",
                        ));
                    }
                })
            }
        }
    }

    /// Stop and reap the loaded model. A Job holding it is a typed busy error,
    /// never a silent kill under a live request.
    pub(crate) fn unload_local_runtime(&self) -> Result<(), LlmError> {
        let mut slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = slot.as_ref() else {
            return Ok(());
        };
        if session.busy {
            return Err(LlmError::Local(transly_runtime::llm::LocalFailure::Busy));
        }
        let Some(mut session) = slot.take() else {
            return Ok(());
        };
        if let Some(mut runtime) = session.runtime.take() {
            runtime.stop()?;
        }
        Ok(())
    }

    fn local_circuit_open(&self, catalog_id: &str) -> bool {
        let now = self.local_clock.now();
        let mut budget = self
            .local_restarts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        budget.failures_in_window(catalog_id, now) > budget.policy().max_restarts
    }

    /// The §7 idle rule: a model that no Job has touched for 900 s stops and is
    /// reaped. Survival past the restart window clears old crash counts.
    fn local_idle_sweep(&self) {
        let mut slot = self
            .local_session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = slot.as_ref() else {
            return;
        };
        if session.busy || session.runtime.is_none() {
            return;
        }
        let key = session.catalog_id.clone();
        let started = session.started_at.elapsed();
        let idle = session.last_used.elapsed();
        {
            // §7 clears old crash counts after five minutes of stable uptime,
            // not after the 900 s idle stop. `record_survival` no-ops below the
            // policy window, so calling it every sweep is safe.
            let mut budget = self
                .local_restarts
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            budget.record_survival(&key, started);
        }
        if idle < IDLE_TTL {
            return;
        }
        let Some(mut session) = slot.take() else {
            return;
        };
        // Stop outside the lock: a bounded stop can take seconds, and the
        // model list must not block behind it.
        drop(slot);
        let catalog_id = session.catalog_id.clone();
        let Some(mut runtime) = session.runtime.take() else {
            return;
        };
        match runtime.stop() {
            Ok(()) => {
                let mut event =
                    crate::logging::LogEvent::new("info", "local_runtime", "idle_stopped");
                event.missing_component = Some(catalog_id.clone());
                crate::logging::log_event(event);
            }
            Err(error) => {
                let _ = error;
                // Never claim a release that did not happen: keep the process
                // in the session and try again on the next sweep.
                let mut event =
                    crate::logging::LogEvent::new("warn", "local_runtime", "idle_stop_failed");
                event.missing_component = Some(catalog_id.clone());
                crate::logging::log_event(event);
                session.runtime = Some(runtime);
                session.last_used = Instant::now();
                let mut slot = self
                    .local_session
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                *slot = Some(session);
            }
        }
    }

    /// The effective cloud gate: the launch-time switch or the stored
    /// `Settings.cloud_enabled`, whichever is on. Read at Job start so a window
    /// that flips the preference affects the next Job without a restart.
    pub(crate) fn cloud_enabled_effective(&self) -> bool {
        self.cloud_enabled
            || self
                .db
                .get_settings()
                .ok()
                .flatten()
                .map(|record| record.value.cloud_enabled)
                .unwrap_or(false)
    }
}

pub struct JobHost {
    inner: Arc<Host>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl JobHost {
    /// Open the canonical store, start the engine, apply startup recovery and
    /// start the single Job worker. Queued jobs (including a prior clean shutdown
    /// with queued work) run; every other non-terminal job is interrupted.
    pub fn open(config: JobHostConfig) -> Result<Self, ApiError> {
        let supervisor = match config.supervisor.clone() {
            Some(supervisor) => Some(supervisor),
            None => Some(Arc::new(
                EngineSupervisor::start(config.engine.clone(), EngineSettings::default())
                    .map_err(|_| {
                        api_error(ErrorCode::ModelUnavailable, "error.engine_unavailable", true)
                    })?,
            )),
        };
        Self::open_with_supervisor(config, supervisor)
    }

    /// Open a host over the store without an engine: the store, secrets and
    /// worker open, but no supervisor starts, so any dispatch fails with
    /// `MODEL_UNAVAILABLE`. This is the command-surface test seam; production
    /// always calls [`JobHost::open`].
    pub fn open_hermetic(config: JobHostConfig) -> Result<Self, ApiError> {
        Self::open_with_supervisor(config, None)
    }

    fn open_with_supervisor(
        config: JobHostConfig,
        supervisor: Option<Arc<EngineSupervisor>>,
    ) -> Result<Self, ApiError> {
        std::fs::create_dir_all(&config.data_root).map_err(|_| {
            api_error(ErrorCode::StorageError, "error.storage_error", false)
        })?;
        // Apply a user-requested stop-write restore before the database opens.
        // A failure keeps the old data intact (the restore rolls back) and
        // surfaces a classified error; the marker stays for a later retry.
        transly_store::apply_pending_restore(&config.data_root).map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
        let db = Arc::new(Database::open(&config.data_root).map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?);
        let assets = Assets::new(config.data_root.clone()).map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;

        if let Some(profile) = config.provider_profile.clone() {
            ensure_profile_present(db.as_ref(), &profile)?;
        }

        let dispatcher: Arc<dyn StageDispatch> = match config.dispatcher {
            Some(dispatcher) => dispatcher,
            None => Arc::new(crate::pipeline_dispatch::PipelineDispatcher::builtin()),
        };

        // The model service is best-effort: a missing catalog or an unwritable
        // models root leaves the slot empty and the `models_*` commands report
        // a classified unavailable instead of blocking the Job host. The start
        // is retried by the next command, so a transient failure at open is not
        // a permanent one.
        let models_root = config
            .models_root
            .clone()
            .unwrap_or_else(|| config.data_root.join("models"));
        let models_resources = config.resources.clone();
        let models = crate::model_operations::build(&models_root, models_resources.as_deref());

        let host = Arc::new(Host {
            data_root: config.data_root,
            db,
            assets,
            supervisor,
            dispatcher,
            profile: config.provider_profile,
            credential: config.provider_credential,
            cloud_enabled: config.cloud_enabled,
            local_runtime: config.local_runtime,
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            tokens: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(Vec::new()),
            observations: Mutex::new(Vec::new()),
            stopping: AtomicBool::new(false),
            secrets: config.secrets,
            capture: crate::commands::capture::CaptureState::new(config.capture),
            workspace: config.workspace,
            speech: crate::speech::SpeechState::default(),
            speech_window: crate::speech_window::BarState::default(),
            quick_result: Mutex::new(crate::quick_result::Session::default()),
            video_refs: Mutex::new(HashMap::new()),
            models: Mutex::new(models.map(Arc::new)),
            models_root,
            models_resources,
            model_installer: config.model_installer,
            local_session: Mutex::new(None),
            local_restarts: Mutex::new(RestartBudget::with_defaults()),
            local_clock: Arc::new(SystemClock::new()),
        });

        // §7 idle TTL. A weak handle stops the sweep when the host is dropped;
        // every pass only reads the loaded session's own timestamps.
        let idle_host = Arc::downgrade(&host);
        let _ = thread::Builder::new()
            .name("transly-local-idle".to_owned())
            .spawn(move || loop {
                thread::sleep(Duration::from_secs(5));
                let Some(host) = idle_host.upgrade() else {
                    break;
                };
                host.local_idle_sweep();
            });

        recover::interrupt_stale(&host)?;

        // Crash leftovers: an unsaved recording whose file or row survived a
        // previous process is swept before the worker accepts any Job. The sweep
        // never touches a referenced file, so an explicit save stays untouched.
        let _ = host.db.cleanup_orphans(&host.assets);

        let spawn_worker = config.worker;
        let worker_host = Arc::clone(&host);
        let handle = if spawn_worker {
            Some(
                thread::Builder::new()
                    .name("transly-job-worker".to_owned())
                    .spawn(move || worker::run(&worker_host))
                    .map_err(|_| api_error(ErrorCode::InternalError, "error.worker_spawn", true))?,
            )
        } else {
            None
        };

        if spawn_worker {
            // Queue anything the store already has in `queued` (a clean restart).
            for job_id in recover::queued_job_ids(host.db.as_ref())? {
                host.enqueue(job_id);
            }
        }

        Ok(Self {
            inner: host,
            worker: Mutex::new(handle),
        })
    }

    pub fn invoke(
        &self,
        command: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        crate::commands::invoke(&self.inner, command, arguments)
    }

    pub fn subscribe(&self) -> mpsc::Receiver<JobHostEvent> {
        self.inner.subscribe()
    }

    pub fn observations(&self) -> Vec<ModelCallObservation> {
        self.inner
            .observations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    pub fn engine_diagnostics(&self) -> EngineDiagnostics {
        match self.inner.supervisor.as_ref() {
            Some(supervisor) => {
                let phase = supervisor.phase();
                EngineDiagnostics {
                    ready: matches!(phase, EnginePhase::Ready),
                    pid: supervisor.pid(),
                    generation: supervisor.generation(),
                    protocol_version: PROTOCOL_VERSION,
                }
            }
            None => EngineDiagnostics {
                ready: false,
                pid: None,
                generation: 0,
                protocol_version: PROTOCOL_VERSION,
            },
        }
    }

    pub fn data_root(&self) -> &Path {
        &self.inner.data_root
    }

    pub(crate) fn host(&self) -> &Arc<Host> {
        &self.inner
    }

    /// Stop the worker, cancel in-flight provider calls, stop the engine and
    /// release the store (the last `Database` owner joins the writer thread).
    pub fn shutdown(self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.ready.notify_all();
        // Stop and discard an in-flight recording before tearing anything down:
        // its temp WAV lives outside the data root, so the job_temp sweep below
        // never reaches it.
        self.inner.speech.discard_active();
        // Closing the main window / floating ball never cancels queued Jobs,
        // but the app is exiting: an unsaved recording (its audio Asset is
        // still `job_temp`) must leave no Document, Job or audio behind, so the
        // ticket's "no recording content after an unsaved exit" holds. Deleting
        // the Document cascades the Job and Asset rows; the WAV file goes with
        // the job_temp sweep. `retain_recording` promotes the Asset first, so
        // an explicit save survives this sweep untouched.
        if let Ok(recordings) = store_ext::unsaved_recordings(self.inner.db.as_ref()) {
            for (job_id, document_id) in recordings {
                let _ = self.inner.delete_job_temp_assets(&job_id);
                let _ = self.inner.db.delete_document(document_id);
            }
        }
        {
            let tokens = self
                .inner
                .tokens
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for token in tokens.values() {
                token.cancel();
            }
        }
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        if let Some(supervisor) = self.inner.supervisor.as_ref() {
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
        }
        // Dropping `self.inner` releases the last `Arc<Database>`; `Database::drop`
        // stops and joins the writer thread so the caller may reopen the file.
    }
}

/// A `Label` for a missing catalog model's stable id. The catalog validates
/// ids, so a `TryFrom` failure here is a programming error and falls back to a
/// static label rather than panicking the worker.
fn component_label(catalog_id: &str) -> Label {
    Label::try_from(catalog_id.to_owned())
        .unwrap_or_else(|_| Label::try_from("model".to_owned()).expect("static label"))
}

fn ensure_profile_present(db: &Database, profile: &ProviderProfile) -> Result<(), ApiError> {
    let profile = profile.clone();
    db.write(move |tx| {
        if tx.provider_profile(&profile.id)?.is_none() {
            tx.insert_provider_profile(&profile)?;
        }
        Ok(())
    })
    .map_err(|error| {
        let failure: crate::jobs::JobFailure = error.into();
        failure.to_api()
    })
}

#[allow(dead_code)]
fn storage_failure(error: StoreError) -> ApiError {
    let failure: crate::jobs::JobFailure = error.into();
    failure.to_api()
}
