//! The single WebView -> Rust entry point.
//!
//! Every call is checked against the generated command table before the Job
//! host sees it. A name outside the table is `INVALID_ARGUMENT`; a host that is
//! not mounted is a retryable `INTERNAL_ERROR`, never a silent success.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

use transly_core::{ApiError, ErrorCode, Id};

use crate::jobs::error::api_error;
use crate::jobs::host::JobHost;
use crate::ui_subscription::{Sink, SubscriptionHub};

/// What an in-app install reads from the host before it replaces the app.
pub(crate) struct UpdateGuard {
    pub data_root: std::path::PathBuf,
    pub data_schema_version: u32,
}

/// Owns the one `JobHost` and the live event subscriptions. `None` means this
/// build mounted the window without a usable engine/store; commands answer
/// `error.host_unavailable` instead of pretending the feature exists.
pub struct UiHost {
    host: Mutex<Option<JobHost>>,
    subscriptions: SubscriptionHub,
}

impl UiHost {
    pub fn new(host: Option<JobHost>) -> Self {
        Self {
            host: Mutex::new(host),
            subscriptions: SubscriptionHub::new(),
        }
    }

    pub fn status(&self) -> &'static str {
        let guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
        if guard.is_some() {
            "ready"
        } else {
            "unavailable"
        }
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

    pub fn shutdown(&self) {
        self.subscriptions.close_all();
        let taken = {
            let mut guard = self.host.lock().unwrap_or_else(|poison| poison.into_inner());
            guard.take()
        };
        if let Some(host) = taken {
            host.shutdown();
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
    if !crate::ui_registry::is_registered(command) {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        ));
    }
    let guard = host.host.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(host) = guard.as_ref() else {
        return Err(api_error(
            ErrorCode::InternalError,
            "error.host_unavailable",
            true,
        ));
    };
    host.invoke(command, args.unwrap_or(Value::Object(serde_json::Map::new())))
}

/// The WebView command entry: every reply is the §2.9 `Result<T>` envelope, and
/// a failure is data (`ok:false`) rather than a rejected promise, so the
/// adapter keeps one code path.
pub fn invoke_envelope(host: &UiHost, command: &str, args: Option<Value>) -> Value {
    match invoke_checked(host, command, args) {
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
pub fn ui_invoke(
    app: AppHandle,
    state: State<'_, UiHost>,
    command: String,
    args: Option<Value>,
) -> Value {
    let envelope = invoke_envelope(&state, &command, args);
    // Settings are written by the preferences window but every open window
    // paints from them. Broadcast the canonical theme after a successful write
    // so the launcher repaints immediately instead of waiting for focus.
    if (command == "settings_set" || command == "settings_reset") && envelope["ok"] == true {
        if let Some(theme) = envelope.pointer("/data/theme").cloned() {
            let _ = app.emit("transly:settings-changed", json!({ "theme": theme }));
        }
    }
    envelope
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
pub fn ui_status(state: State<'_, UiHost>) -> &'static str {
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
