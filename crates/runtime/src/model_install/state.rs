//! The install state machine and its projection into the six UI states
//! (`design/16` §9 and §10).
//!
//! The UI does not keep six independent booleans. A snapshot carries the raw
//! phase, the projected `UiState`, the bounded progress sequence and the last
//! error; the front end re-reads the snapshot before subscribing and then drops
//! any event whose `seq` is not greater than the last one it saw.
//!
//! Progress is rate-limited to ten events per second inside the registry;
//! state changes and terminal events are always emitted. A download that is
//! paused or cancelled keeps its partial and its resume state, and no timer or
//! settings close can cancel it.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::error::ModelError;
use super::receipt::CompletedInstall;

/// At most ten progress events per second; state changes are immediate.
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// `design/16` §10. Priority: blocking failure, active download/verify, active
/// runtime, ready, not downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiState {
    NotDownloaded,
    Downloading,
    Verifying,
    Ready,
    Running,
    Failed,
}

impl UiState {
    pub fn as_str(self) -> &'static str {
        match self {
            UiState::NotDownloaded => "not_downloaded",
            UiState::Downloading => "downloading",
            UiState::Verifying => "verifying",
            UiState::Ready => "ready",
            UiState::Running => "running",
            UiState::Failed => "failed",
        }
    }
}

/// Technical operation kind. Import shares the download state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Download,
    Import,
    Verify,
}

/// Raw phase of the install operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationPhase {
    Queued,
    Downloading,
    Paused,
    Verifying,
    Installed,
    Failed,
    Cancelled,
}

impl OperationPhase {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            OperationPhase::Queued | OperationPhase::Downloading | OperationPhase::Verifying
        )
    }

    pub fn is_resumable(self) -> bool {
        matches!(
            self,
            OperationPhase::Paused | OperationPhase::Cancelled | OperationPhase::Failed
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OperationPhase::Queued => "queued",
            OperationPhase::Downloading => "downloading",
            OperationPhase::Paused => "paused",
            OperationPhase::Verifying => "verifying",
            OperationPhase::Installed => "installed",
            OperationPhase::Failed => "failed",
            OperationPhase::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FilePosition {
    pub path: String,
    pub index: u32,
    pub count: u32,
}

/// The serialisable error carried by a snapshot and a progress event. It never
/// contains input text, source paths, credentials or keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelErrorView {
    pub code: String,
    pub retryable: bool,
    pub message_key: String,
    pub action_ids: Vec<String>,
    pub diagnostic_id: String,
    /// The prerequisite catalog id that blocked this operation, when the
    /// failure is about another model rather than this one.
    pub dependency: Option<String>,
}

impl ModelErrorView {
    pub fn new(error: &ModelError, operation_id: Uuid) -> Self {
        Self {
            code: error.code().to_string(),
            retryable: error.retryable(),
            message_key: error.message_key(),
            action_ids: error.action_ids().into_iter().map(str::to_string).collect(),
            diagnostic_id: operation_id.to_string(),
            dependency: error.dependency_catalog_id().map(str::to_string),
        }
    }
}

/// One operation as the UI and the app see it.
#[derive(Debug, Clone, Serialize)]
pub struct OperationSnapshot {
    pub operation_id: Uuid,
    pub kind: OperationKind,
    pub catalog_id: Option<String>,
    pub manifest_id: Option<String>,
    pub model_asset_id: Option<Uuid>,
    pub intent_key: Option<String>,
    pub phase: OperationPhase,
    pub ui_state: UiState,
    pub seq: u64,
    pub file: Option<FilePosition>,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub transfer_bytes_per_second: Option<f64>,
    pub eta_seconds: Option<u64>,
    pub queue_position: Option<u32>,
    pub error: Option<ModelErrorView>,
    pub completed: Option<CompletedInstall>,
    pub partial_retained: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `models://progress` payload (`design/16` §9).
#[derive(Debug, Clone, Serialize)]
pub struct ProgressEvent {
    pub schema_version: u32,
    pub operation_id: Uuid,
    pub catalog_id: String,
    pub model_asset_id: Option<Uuid>,
    pub seq: u64,
    pub state: String,
    pub detail: Option<String>,
    pub file: Option<FilePosition>,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub transfer_bytes_per_second: Option<f64>,
    pub eta_seconds: Option<u64>,
    pub queue_position: Option<u32>,
    pub runtime_state: String,
    pub effective_profile: Option<String>,
    pub error: Option<ModelErrorView>,
    pub at: DateTime<Utc>,
}

/// The app bridges this to the Tauri channel. Called outside the registry lock.
pub trait ProgressSink: Send + Sync {
    fn publish(&self, event: &ProgressEvent);
}

impl<F> ProgressSink for F
where
    F: Fn(&ProgressEvent) + Send + Sync,
{
    fn publish(&self, event: &ProgressEvent) {
        self(event)
    }
}

#[derive(Debug, Default)]
pub struct NoopSink;

impl ProgressSink for NoopSink {
    fn publish(&self, _event: &ProgressEvent) {}
}

/// Pause/cancel flags polled by the downloader between chunks.
#[derive(Debug, Default)]
pub struct OperationControl {
    pause: AtomicBool,
    cancel: AtomicBool,
}

impl OperationControl {
    pub fn pause(&self) {
        self.pause.store(true, Ordering::SeqCst);
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.pause.store(false, Ordering::SeqCst);
        self.cancel.store(false, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.pause.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// Projects the install state onto `design/16` §10. Runtime activity is owned
/// by T09; until then the runtime flag is false and `Running` is unreachable.
pub fn project_ui(
    installed_complete: bool,
    operation: Option<&OperationSnapshot>,
    runtime_running: bool,
) -> UiState {
    if let Some(operation) = operation {
        match operation.phase {
            OperationPhase::Failed => {
                let recoverable = operation
                    .error
                    .as_ref()
                    .map(|error| error.retryable)
                    .unwrap_or(false);
                if !(installed_complete && recoverable) {
                    return UiState::Failed;
                }
            }
            OperationPhase::Queued | OperationPhase::Downloading => {
                return UiState::Downloading;
            }
            OperationPhase::Verifying => return UiState::Verifying,
            OperationPhase::Installed => {
                return if runtime_running {
                    UiState::Running
                } else {
                    UiState::Ready
                };
            }
            OperationPhase::Paused | OperationPhase::Cancelled => {}
        }
    }
    if installed_complete {
        if runtime_running {
            UiState::Running
        } else {
            UiState::Ready
        }
    } else {
        UiState::NotDownloaded
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProgressUpdate {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub file: Option<FilePosition>,
    pub queue_position: Option<u32>,
    pub transfer_bytes_per_second: Option<f64>,
    pub eta_seconds: Option<u64>,
    pub force: bool,
}

pub(crate) struct OpEntry {
    pub snapshot: OperationSnapshot,
    pub control: Arc<OperationControl>,
    pub installed: bool,
    pub last_progress: Option<Instant>,
}

/// Shared operation registry. `seq` is assigned under the lock, so it is
/// strictly increasing per operation even when two workers report at once.
pub(crate) struct Registry {
    sink: Arc<dyn ProgressSink>,
    inner: Mutex<RegistryInner>,
}

struct RegistryInner {
    operations: BTreeMap<Uuid, OpEntry>,
    intents: HashMap<String, Uuid>,
}

impl Registry {
    pub fn new(sink: Arc<dyn ProgressSink>) -> Self {
        Self {
            sink,
            inner: Mutex::new(RegistryInner {
                operations: BTreeMap::new(),
                intents: HashMap::new(),
            }),
        }
    }

    pub fn register(&self, mut snapshot: OperationSnapshot, control: Arc<OperationControl>) {
        snapshot.ui_state = project_ui(
            false,
            Some(&snapshot),
            false,
        );
        snapshot.updated_at = Utc::now();
        let mut inner = self.inner.lock().expect("operation registry poisoned");
        if let Some(intent_key) = snapshot.intent_key.clone() {
            inner.intents.insert(intent_key, snapshot.operation_id);
        }
        inner.operations.insert(
            snapshot.operation_id,
            OpEntry {
                snapshot,
                control,
                installed: false,
                last_progress: None,
            },
        );
    }

    pub fn snapshot(&self, operation_id: Uuid) -> Option<OperationSnapshot> {
        self.inner
            .lock()
            .ok()?
            .operations
            .get(&operation_id)
            .map(|entry| entry.snapshot.clone())
    }

    pub fn list(&self) -> Vec<OperationSnapshot> {
        let mut snapshots: Vec<OperationSnapshot> = self
            .inner
            .lock()
            .map(|inner| {
                inner
                    .operations
                    .values()
                    .map(|entry| entry.snapshot.clone())
                    .collect()
            })
            .unwrap_or_default();
        snapshots.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        snapshots
    }

    pub fn find_active_intent(&self, intent_key: &str) -> Option<OperationSnapshot> {
        let inner = self.inner.lock().ok()?;
        let operation_id = inner.intents.get(intent_key)?;
        inner
            .operations
            .get(operation_id)
            .filter(|entry| entry.snapshot.phase.is_active())
            .map(|entry| entry.snapshot.clone())
    }

    pub fn control(&self, operation_id: Uuid) -> Option<Arc<OperationControl>> {
        self.inner
            .lock()
            .ok()?
            .operations
            .get(&operation_id)
            .map(|entry| entry.control.clone())
    }

    pub fn set_phase(
        &self,
        operation_id: Uuid,
        phase: OperationPhase,
        installed: bool,
        detail: Option<&str>,
    ) {
        let event = {
            let mut inner = match self.inner.lock() {
                Ok(inner) => inner,
                Err(_) => return,
            };
            let Some(entry) = inner.operations.get_mut(&operation_id) else {
                return;
            };
            entry.snapshot.phase = phase;
            entry.installed = installed;
            if matches!(phase, OperationPhase::Paused | OperationPhase::Cancelled) {
                entry.snapshot.partial_retained = true;
            }
            if phase == OperationPhase::Installed {
                entry.snapshot.partial_retained = false;
            }
            entry.snapshot.ui_state = project_ui(installed, Some(&entry.snapshot), false);
            entry.snapshot.updated_at = Utc::now();
            entry.snapshot.queue_position = None;
            self.emit_locked(entry, true, detail)
        };
        if let Some(event) = event {
            self.sink.publish(&event);
        }
    }

    pub fn progress(&self, operation_id: Uuid, update: ProgressUpdate) {
        let event = {
            let mut inner = match self.inner.lock() {
                Ok(inner) => inner,
                Err(_) => return,
            };
            let Some(entry) = inner.operations.get_mut(&operation_id) else {
                return;
            };
            entry.snapshot.bytes_done = update.bytes_done;
            entry.snapshot.bytes_total = update.bytes_total;
            if let Some(file) = update.file {
                entry.snapshot.file = Some(file);
            }
            entry.snapshot.queue_position = update.queue_position;
            entry.snapshot.transfer_bytes_per_second = update.transfer_bytes_per_second;
            entry.snapshot.eta_seconds = update.eta_seconds;
            entry.snapshot.updated_at = Utc::now();
            self.emit_locked(entry, update.force, None)
        };
        if let Some(event) = event {
            self.sink.publish(&event);
        }
    }

    pub fn set_file(&self, operation_id: Uuid, file: FilePosition) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(entry) = inner.operations.get_mut(&operation_id) {
                entry.snapshot.file = Some(file);
            }
        }
    }

    pub fn fail(&self, operation_id: Uuid, installed: bool, error: &ModelError) {
        self.fail_with_phase(operation_id, installed, error, OperationPhase::Failed);
    }

    /// `DISK_FULL` pauses the download instead of failing it; other failures
    /// take the `failed` phase.
    pub fn fail_with_phase(
        &self,
        operation_id: Uuid,
        installed: bool,
        error: &ModelError,
        phase: OperationPhase,
    ) {
        let event = {
            let mut inner = match self.inner.lock() {
                Ok(inner) => inner,
                Err(_) => return,
            };
            let Some(entry) = inner.operations.get_mut(&operation_id) else {
                return;
            };
            entry.snapshot.phase = phase;
            entry.snapshot.error = Some(ModelErrorView::new(error, operation_id));
            entry.snapshot.partial_retained = true;
            entry.snapshot.ui_state = project_ui(installed, Some(&entry.snapshot), false);
            entry.snapshot.updated_at = Utc::now();
            self.emit_locked(entry, true, None)
        };
        if let Some(event) = event {
            self.sink.publish(&event);
        }
    }

    pub fn complete(&self, operation_id: Uuid, completed: CompletedInstall) {
        let (event, intent_key) = {
            let mut inner = match self.inner.lock() {
                Ok(inner) => inner,
                Err(_) => return,
            };
            let Some(entry) = inner.operations.get_mut(&operation_id) else {
                return;
            };
            entry.snapshot.phase = OperationPhase::Installed;
            entry.installed = true;
            entry.snapshot.error = None;
            entry.snapshot.model_asset_id = Some(completed.asset_id);
            entry.snapshot.bytes_done = entry.snapshot.bytes_total;
            entry.snapshot.queue_position = None;
            entry.snapshot.completed = Some(completed);
            entry.snapshot.ui_state = project_ui(true, Some(&entry.snapshot), false);
            entry.snapshot.updated_at = Utc::now();
            let event = self.emit_locked(entry, true, Some("installed"));
            let intent_key = entry.snapshot.intent_key.clone();
            (event, intent_key)
        };
        if let Some(intent_key) = intent_key {
            if let Ok(mut inner) = self.inner.lock() {
                inner.intents.remove(&intent_key);
            }
        }
        if let Some(event) = event {
            self.sink.publish(&event);
        }
    }

    pub fn clear(&self, operation_id: Uuid) -> Option<Arc<OperationControl>> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.operations.remove(&operation_id)?;
        if let Some(intent_key) = &entry.snapshot.intent_key {
            if inner.intents.get(intent_key) == Some(&operation_id) {
                inner.intents.remove(intent_key);
            }
        }
        Some(entry.control)
    }

    pub fn phase(&self, operation_id: Uuid) -> Option<OperationPhase> {
        self.inner
            .lock()
            .ok()?
            .operations
            .get(&operation_id)
            .map(|entry| entry.snapshot.phase)
    }

    fn emit_locked(
        &self,
        entry: &mut OpEntry,
        force: bool,
        detail: Option<&str>,
    ) -> Option<ProgressEvent> {
        let now = Instant::now();
        if !force {
            if let Some(last) = entry.last_progress {
                if now.duration_since(last) < PROGRESS_INTERVAL {
                    return None;
                }
            }
        }
        entry.last_progress = Some(now);
        entry.snapshot.seq = entry.snapshot.seq.saturating_add(1);
        let snapshot = &entry.snapshot;
        Some(ProgressEvent {
            schema_version: 1,
            operation_id: snapshot.operation_id,
            catalog_id: snapshot.catalog_id.clone().unwrap_or_default(),
            model_asset_id: snapshot.model_asset_id,
            seq: snapshot.seq,
            state: snapshot.ui_state.as_str().to_string(),
            detail: detail.map(str::to_string),
            file: snapshot.file.clone(),
            bytes_done: snapshot.bytes_done,
            bytes_total: snapshot.bytes_total,
            transfer_bytes_per_second: snapshot.transfer_bytes_per_second,
            eta_seconds: snapshot.eta_seconds,
            queue_position: snapshot.queue_position,
            runtime_state: "stopped".to_string(),
            effective_profile: None,
            error: snapshot.error.clone(),
            at: snapshot.updated_at,
        })
    }
}
