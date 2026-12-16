//! The single WebView -> Rust entry point.
//!
//! Every call is checked against the generated command table before the Job
//! host sees it. A name outside the table is `INVALID_ARGUMENT`; a host that is
//! not mounted reports the classified startup failure and remaining retry policy.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

use transly_core::{ApiError, ErrorCode, Id};

use crate::jobs::error::api_error;
use crate::jobs::host::{Host, JobHost};
use crate::ui_subscription::{Sink, SubscriptionHub};

/// What an in-app install reads from the host before it replaces the app.
pub(crate) struct UpdateGuard {
    pub data_root: std::path::PathBuf,
    pub data_schema_version: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostStatus {
    Starting,
    Ready,
    Unavailable { message_key: &'static str, retries_left: u32 },
    Stopped,
}

enum HostState {
    Starting { retries_left: u32 },
    Ready(JobHost),
    Unavailable { message_key: &'static str, retries_left: u32 },
    Stopping,
    Stopped,
}

impl HostState {
    fn as_ref(&self) -> Option<&JobHost> {
        match self {
            Self::Ready(host) => Some(host),
            _ => None,
        }
    }
}

pub(crate) enum ExitAction {
    Wait,
    Stop(JobHost),
    Exit,
}

pub struct UiHost {
    host: Mutex<HostState>,
    subscriptions: SubscriptionHub,
}

impl UiHost {
    pub fn new(host: Option<JobHost>) -> Self {
        Self::from_state(match host {
            Some(host) => HostState::Ready(host),
            None => HostState::Unavailable {
                message_key: "error.host_unavailable",
                retries_left: transly_runtime::engine::EngineSettings::default().max_restarts,
            },
        })
    }

    pub(crate) fn starting() -> Self {
        Self::from_state(HostState::Starting {
            retries_left: transly_runtime::engine::EngineSettings::default().max_restarts,
        })
    }

    fn from_state(host: HostState) -> Self {
        Self {
            host: Mutex::new(host),
            subscriptions: SubscriptionHub::new(),
        }
    }

    pub fn status(&self) -> HostStatus {
        match *self.host.lock().unwrap_or_else(|poison| poison.into_inner()) {
            HostState::Ready(_) => HostStatus::Ready,
            HostState::Starting { .. } => HostStatus::Starting,
            HostState::Unavailable { message_key, retries_left } => {
                HostStatus::Unavailable { message_key, retries_left }
            }
            HostState::Stopping | HostState::Stopped => HostStatus::Stopped,
        }
    }

    fn begin_retry(&self) -> bool {
        let mut guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let HostState::Unavailable { retries_left, .. } = *guard else {
            return false;
        };
        let Some(retries_left) = retries_left.checked_sub(1) else {
            return false;
        };
        *guard = HostState::Starting { retries_left };
        true
    }

    /// If quit won the race, the startup worker owns teardown of its late result.
    pub(crate) fn finish_start(&self, result: Result<JobHost, &'static str>) -> bool {
        let mut guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let HostState::Starting { retries_left } = *guard else {
            drop(guard);
            if let Ok(host) = result {
                host.shutdown();
            }
            return false;
        };
        *guard = match result {
            Ok(host) => HostState::Ready(host),
            Err(message_key) => HostState::Unavailable { message_key, retries_left },
        };
        true
    }

    /// Resolve one `transly://asset/` request to committed bytes.
    ///
    /// `original` is the Asset row's stored relative path; other variants are
    /// sibling files under `assets/<id>/`. The row lookup is the only way in, so
    /// an id the store never committed cannot be read even if the URL is forged.
    pub(crate) fn asset_file(&self, asset_id: &Id, variant: &str) -> Option<(Vec<u8>, &'static str)> {
        let (assets, relative) = {
            let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
            let host = guard.as_ref()?;
            let inner = host.host();
            let asset = inner.db.get_asset(asset_id).ok()?;
            let relative = if variant == "original" {
                asset.relative_path
            } else {
                let mut found = None;
                for extension in ["png", "jpg", "jpeg", "webp", "pdf"] {
                    let name = format!("{variant}.{extension}");
                    let Ok(relative) =
                        transly_store::Assets::asset_relative_path(asset_id, &name)
                    else {
                        continue;
                    };
                    if inner
                        .assets
                        .absolute(&relative)
                        .map(|path| path.is_file())
                        .unwrap_or(false)
                    {
                        found = Some(relative);
                        break;
                    }
                }
                found?
            };
            (inner.assets.clone(), relative)
        };
        let absolute = assets.absolute(&relative).ok()?;
        let bytes = std::fs::read(absolute).ok()?;
        Some((bytes, content_type(&relative)))
    }

    /// Resolve one `transly://media/` request to the document's playable picture.
    ///
    /// A link Job commits its downloaded picture as a `video/*` asset; a local
    /// video Job keeps the user's granted file and no copy. Both branches are
    /// addressed by document id, so an absolute path never crosses the IPC
    /// boundary. A link that never downloaded a picture, an audio-only media or
    /// a missing local file answers `None` (404), never another file.
    pub(crate) fn media_file(
        &self,
        document_id: &Id,
    ) -> Option<(std::path::PathBuf, String)> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let host = guard.as_ref()?;
        document_media_file(host.host(), document_id)
    }

    /// Read one already-written export of the document's current revision.
    ///
    /// The file is addressed by the canonical deterministic export identity, so
    /// the caller cannot ask for an arbitrary path. `None` means the export for
    /// this `(document, revision, format)` has not been produced yet; the
    /// WebView runs `export_document` first and asks again.
    pub(crate) fn export_file(
        &self,
        document_id: &Id,
        output_format: transly_core::OutputFormat,
    ) -> Option<(String, Vec<u8>)> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let host = guard.as_ref()?;
        let inner = host.host();
        let document = inner.db.get_document_entity(document_id).ok()?;
        let asset_id = crate::jobs::export::export_asset_id(
            document_id,
            document.revision,
            output_format,
            None,
        );
        let asset = inner.db.get_asset(&asset_id).ok()?;
        let absolute = inner.assets.absolute(&asset.relative_path).ok()?;
        let bytes = std::fs::read(absolute).ok()?;
        Some((
            crate::jobs::export::export_suggested_name(document.title.as_str(), output_format),
            bytes,
        ))
    }

    /// The OS secret store that holds the BYOK keys and the update token.
    /// `None` when no host is mounted, which the update commands report as
    /// `error.host_unavailable` instead of pretending there is no token.
    pub(crate) fn secret_store(&self) -> Option<std::sync::Arc<dyn transly_runtime::secrets::SecretStore>> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.as_ref().map(|host| host.host().secrets.clone())
    }

    pub(crate) fn grant_model_root(&self, path: &std::path::Path) -> Option<(transly_core::Id, String)> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.as_ref()?.host().model_operations()?.grant_model_root(path)
    }

    /// The data root and live schema an in-app install must be compatible with.
    /// `None` when no host is mounted or the database cannot report its schema.
    pub(crate) fn update_guard(&self) -> Option<UpdateGuard> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let inner = guard.as_ref()?.host();
        let schema = inner.db.schema_version().ok()?;
        Some(UpdateGuard {
            data_root: inner.data_root.clone(),
            data_schema_version: u32::try_from(schema).unwrap_or(0),
        })
    }

    /// A full local backup taken immediately before an install. It refuses a
    /// live Job, because a backup restores state, and a Job still committing
    /// would make the snapshot describe a moment that never finished.
    pub(crate) fn backup_before_install(
        &self,
    ) -> Result<transly_store::BackupReport, ApiError> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(host) = guard.as_ref() else {
            return Err(api_error(
                ErrorCode::InternalError,
                "error.host_unavailable",
                true,
            ));
        };
        let inner = host.host();
        let running = inner
            .db
            .read(|connection| {
                Ok(connection.query_row(
                    "SELECT COUNT(*) FROM job WHERE state NOT IN ('succeeded', 'failed', 'cancelled')",
                    [],
                    |row| row.get::<_, i64>(0),
                )?)
            })
            .map_err(|_| api_error(ErrorCode::StorageError, "update.backup_failed", true))?;
        if running > 0 {
            return Err(api_error(
                ErrorCode::InvalidArgument,
                "update.running_jobs",
                false,
            ));
        }
        inner
            .db
            .backup_to(&inner.assets, &inner.data_root.join("backups"), None)
            .map_err(|_| api_error(ErrorCode::StorageError, "update.backup_failed", true))
    }

    /// The canonical Settings row, or `None` when no host is mounted.
    pub fn settings_snapshot(&self) -> Option<transly_core::Settings> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let host = guard.as_ref()?;
        host.host()
            .db
            .get_settings()
            .ok()
            .flatten()
            .map(|record| record.value)
            .or_else(|| Some(transly_core::Settings::default()))
    }

    /// Hand one result document to the next bar window mount. Called by
    /// `speech_bar_open` before the window is built.
    pub(crate) fn queue_speech_bar_mount(&self, document_id: transly_core::Id) {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(host) = guard.as_ref() {
            host.host().speech_window.queue_mount(document_id);
        }
    }

    /// Take the queued bar mount, clearing it so one open mounts at most once.
    pub(crate) fn take_speech_bar_mount(&self) -> Option<transly_core::Id> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.as_ref()?.host().speech_window.take_mount()
    }

    /// Write one value through the single settings path. The tray uses this for
    /// the floating-ball toggle; the preferences surface writes through
    /// `ui_invoke`, which reaches the same function.
    pub fn replace_settings(
        &self,
        value: transly_core::Settings,
    ) -> Result<transly_core::Settings, ApiError> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(host) = guard.as_ref() else {
            return Err(api_error(
                ErrorCode::InternalError,
                "error.host_unavailable",
                true,
            ));
        };
        crate::commands::settings::write(host.host(), value)
    }

    /// Apply the saved global shortcuts at launch. A conflict leaves that
    /// action unbound (the registry keeps the previous binding) and is logged;
    /// it never blocks startup, and the preferences surface offers a rebind.
    pub fn apply_startup_shortcuts(&self) {
        let Some(settings) = self.settings_snapshot() else {
            return;
        };
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(host) = guard.as_ref() {
            let conflicts = host
                .host()
                .capture
                .apply_shortcuts_best_effort(&settings.desktop.shortcuts);
            if !conflicts.is_empty() {
                eprintln!(
                    "transly-app warn startup_hotkey_conflicts {:?}",
                    conflicts
                );
            }
        }
    }

    pub(crate) fn request_exit(&self) -> ExitAction {
        let mut guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        match std::mem::replace(&mut *guard, HostState::Stopping) {
            HostState::Ready(host) => ExitAction::Stop(host),
            HostState::Starting { .. } | HostState::Stopping => ExitAction::Wait,
            HostState::Unavailable { .. } | HostState::Stopped => {
                *guard = HostState::Stopped;
                ExitAction::Exit
            }
        }
    }

    pub(crate) fn finish_exit(&self, host: Option<JobHost>) {
        self.subscriptions.close_all();
        if let Some(host) = host {
            host.shutdown();
        }
        *self.host.lock().unwrap_or_else(|poison| poison.into_inner()) = HostState::Stopped;
    }

    pub fn shutdown(&self) {
        if let ExitAction::Stop(host) = self.request_exit() {
            self.finish_exit(Some(host));
        }
    }

    /// The capture platform's current display layout, for the region picker
    /// that must span the union of every display in global logical coordinates.
    /// Empty when no host is mounted (a headless run).
    pub(crate) fn display_layout(&self) -> Vec<transly_capture::Display> {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(host) = guard.as_ref() else {
            return Vec::new();
        };
        host.host()
            .capture
            .platform()
            .displays()
            .displays()
            .to_vec()
    }
}

/// Transport-free command entry. The Tauri command wrapper and the integration
/// test call the same function.
pub fn invoke_checked(host: &UiHost, command: &str, args: Option<Value>) -> Result<Value, ApiError> {
    with_command_host(host, command, |inner| {
        crate::commands::invoke(inner, command, args.unwrap_or_else(|| json!({})))
    })
}

fn with_command_host(
    host: &UiHost,
    command: &str,
    invoke: impl FnOnce(&Host) -> Result<Value, ApiError>,
) -> Result<Value, ApiError> {
    if !crate::ui_registry::is_registered(command) {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        ));
    }
    let guard = host.host.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(host) = guard.as_ref() else {
        let (message_key, retryable) = match *guard {
            HostState::Unavailable { message_key, retries_left } => (message_key, retries_left > 0),
            _ => ("error.host_unavailable", true),
        };
        return Err(api_error(ErrorCode::InternalError, message_key, retryable));
    };
    if matches!(command, "resolve_link_preview" | "create_image_job") {
        let inner = Arc::clone(host.host());
        drop(guard);
        return invoke(&inner);
    }
    invoke(host.host())
}

/// The WebView command entry: every reply is the §2.9 `Result<T>` envelope, and
/// a failure is data (`ok:false`) rather than a rejected promise, so the
/// adapter keeps one code path.
pub fn invoke_envelope(host: &UiHost, command: &str, args: Option<Value>) -> Value {
    result_envelope(invoke_checked(host, command, args))
}

fn result_envelope(result: Result<Value, ApiError>) -> Value {
    match result {
        Ok(data) => json!({ "schema_version": 1, "ok": true, "data": data }),
        Err(error) => {
            let mut body = json!({
                "code": error.code,
                "message_key": error.message_key,
                "retryable": error.retryable,
            });
            if let Some(detail) = &error.detail {
                body["detail"] = json!(detail);
            }
            json!({
                "schema_version": 1,
                "ok": false,
                "error": body,
            })
        }
    }
}

#[tauri::command]
pub async fn ui_invoke(app: AppHandle, command: String, args: Option<Value>) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let envelope = invoke_envelope(&app.state::<UiHost>(), &command, args);
        if matches!(command.as_str(), "settings_set" | "settings_reset") && envelope["ok"] == true {
            if let Some(theme) = envelope.pointer("/data/theme") {
                let _ = app.emit("transly:settings-changed", json!({ "theme": theme }));
            }
        }
        envelope
    })
    .await
    .unwrap_or_else(|_| {
        result_envelope(Err(api_error(ErrorCode::InternalError, "error.internal", false)))
    })
}

#[tauri::command]
pub fn ui_commands() -> Vec<&'static str> {
    crate::ui_registry::names()
}

#[tauri::command]
pub fn ui_mounts() -> Vec<&'static str> {
    crate::ui_registry::mounts()
}

#[tauri::command]
pub fn ui_status(state: State<'_, UiHost>) -> HostStatus {
    state.status()
}

#[tauri::command]
pub fn engine_retry(app: AppHandle, state: State<'_, UiHost>) -> HostStatus {
    if state.begin_retry() {
        crate::start_job_host(app, false);
    }
    state.status()
}

/// Establish a job event subscription and return the snapshot it starts from.
///
/// The snapshot is read from the canonical store under the same lock that opens
/// the receiver, so no event between the two is lost. `after_event_seq` is
/// accepted for protocol compatibility but never rewinds the snapshot: the
/// snapshot is authoritative and the WebView drops events it already covers.
///
/// `rename_all` keeps the frozen snake_case argument names from
/// `docs/design/20-desktop-integration.md` §2: Tauri would otherwise demand
/// camelCase and silently reject the established subscription.
#[tauri::command(rename_all = "snake_case")]
pub fn desktop_subscribe(
    state: State<'_, UiHost>,
    channel: Channel<Value>,
    job_id: String,
    after_event_seq: Option<u64>,
) -> Result<Value, ApiError> {
    let job_id = Id::try_from(job_id).map_err(|_| {
        api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false)
    })?;
    let _ = after_event_seq;

    let (receiver, snapshot) = {
        let guard = state
            .host
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(host) = guard.as_ref() else {
            return Err(api_error(
                ErrorCode::InternalError,
                "error.host_unavailable",
                true,
            ));
        };
        let receiver = host.subscribe();
        let snapshot = host.invoke("get_job", json!({ "job_id": job_id.as_str() }))?;
        (receiver, snapshot)
    };
    let snapshot_seq = snapshot
        .get("event_seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            api_error(ErrorCode::InternalError, "command.serialize", false)
        })?;

    let sink: Sink = Arc::new(move |value| {
        let _ = channel.send(value);
    });
    let subscription_id = state
        .subscriptions
        .open(job_id, snapshot_seq, receiver, sink);
    Ok(json!({
        "schema_version": 1,
        "ok": true,
        "data": {
            "subscription_id": subscription_id,
            "snapshot": snapshot,
            "event_seq": snapshot_seq,
        },
    }))
}

/// Ack the highest applied `event_seq`. A stale or closed subscription is a
/// no-op; the WebView may ack after it already resubscribed.
#[tauri::command(rename_all = "snake_case")]
pub fn desktop_ack(
    state: State<'_, UiHost>,
    subscription_id: String,
    event_seq: u64,
) -> Result<Value, ApiError> {
    state.subscriptions.ack(&subscription_id, event_seq);
    Ok(json!({ "schema_version": 1, "ok": true, "data": null }))
}

/// Content type from the asset file extension. Only the formats §5 names are
/// served; anything else is an opaque download.
fn content_type(relative_path: &str) -> &'static str {
    match relative_path.rsplit('.').next().unwrap_or_default() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

pub(crate) fn document_media_file(
    inner: &crate::jobs::host::Host,
    document_id: &Id,
) -> Option<(std::path::PathBuf, String)> {
    let document = inner.db.get_document_entity(document_id).ok()?;
    if document.kind != transly_core::DocumentKind::Video {
        return None;
    }
    if let Ok(Some(asset)) = inner.db.video_asset_for_document(document_id) {
        let absolute = inner.assets.absolute(&asset.relative_path).ok()?;
        if absolute.is_file() {
            return Some((absolute, asset.mime_type));
        }
    }
    let source = match &document.source_ref {
        transly_core::SourceRef::Video(source) => source,
        _ => return None,
    };
    let path = std::path::PathBuf::from(source.origin.as_str());
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = media_mime(&extension)?;
    Some((path, mime.to_owned()))
}

/// Closed picture types the result player can serve. A local grant with any
/// other extension is refused instead of being guessed into `video/mp4`.
fn media_mime(extension: &str) -> Option<&'static str> {
    match extension {
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "mkv" => Some("video/x-matroska"),
        _ => None,
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use crate::jobs::JobHostConfig;
    use transly_runtime::engine::EngineLaunch;

    #[test]
    fn recovery_mounts_one_host_and_preserves_it_on_late_retries() {
        let ui = UiHost::starting();
        assert!(!ui.begin_retry());
        assert!(ui.finish_start(Err("startup.engine_timeout")));
        let reply = invoke_envelope(&ui, "settings_get", None);
        assert_eq!(reply["error"]["message_key"], "startup.engine_timeout");
        assert_eq!(reply["error"]["retryable"], true);
        assert!(ui.begin_retry());
        assert!(!ui.begin_retry());
        let root = tempfile::tempdir().unwrap();
        let config = JobHostConfig::new(root.path().to_owned(), EngineLaunch::new("unused"));
        assert!(ui.finish_start(Ok(JobHost::open_hermetic(config).unwrap())));
        assert_eq!(ui.status(), HostStatus::Ready);
        assert!(!ui.begin_retry());
        assert_eq!(invoke_envelope(&ui, "settings_get", None)["ok"], true);
        ui.shutdown();
        ui.shutdown();
        assert_eq!(ui.status(), HostStatus::Stopped);
        assert!(!ui.begin_retry());
    }

    #[test]
    fn racing_retries_consume_one_slot_and_cannot_exceed_the_budget() {
        let ui = UiHost::starting();
        for remaining in (0..=2).rev() {
            assert!(ui.finish_start(Err("startup.engine_spawn")));
            assert_eq!(json!(ui.status()), json!({
                "kind": "unavailable", "message_key": "startup.engine_spawn", "retries_left": remaining
            }));
            std::thread::scope(|scope| {
                let a = scope.spawn(|| ui.begin_retry());
                let b = scope.spawn(|| ui.begin_retry());
                let starts = usize::from(a.join().unwrap()) + usize::from(b.join().unwrap());
                assert_eq!(starts, usize::from(remaining > 0));
            });
        }
        assert_eq!(invoke_envelope(&ui, "settings_get", None)["error"]["retryable"], false);
    }

    #[test]
    fn quit_during_boot_never_publishes_a_late_host() {
        let ui = UiHost::starting();
        assert!(matches!(ui.request_exit(), ExitAction::Wait));
        assert!(!ui.begin_retry());
        let root = tempfile::tempdir().unwrap();
        let config = JobHostConfig::new(root.path().to_owned(), EngineLaunch::new("unused"));
        assert!(!ui.finish_start(Ok(JobHost::open_hermetic(config).unwrap())));
        ui.finish_exit(None);
        assert_eq!(ui.status(), HostStatus::Stopped);
        assert!(matches!(ui.request_exit(), ExitAction::Exit));
        assert!(!ui.begin_retry());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobHostConfig;
    use std::sync::mpsc;
    use std::time::Duration;
    use transly_runtime::engine::EngineLaunch;

    #[test]
    fn link_io_does_not_block_other_ui_commands() {
        let root = tempfile::tempdir().unwrap();
        let config = JobHostConfig::new(root.path().to_owned(), EngineLaunch::new("python3"));
        let ui = UiHost::new(Some(JobHost::open_hermetic(config).unwrap()));
        for command in ["resolve_link_preview", "create_image_job"] {
            std::thread::scope(|scope| {
                let (send, receive) = mpsc::channel();
                let host = &ui;
                with_command_host(host, command, |_| {
                    scope.spawn(move || {
                        let settings = invoke_checked(host, "settings_get", None);
                        let _ = send.send(settings);
                    });
                    receive.recv_timeout(Duration::from_secs(5)).expect(command)
                })
                .unwrap();
            });
        }
        ui.shutdown();
    }
}
