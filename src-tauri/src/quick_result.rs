//! The minimal quick-result surface (T32).
//!
//! One hotkey/capture trigger reads a selection, an explicitly consented
//! clipboard copy or a screenshot, turns the text into the canonical Job
//! pipeline and shows the reusable overlay. A selection is translated as text
//! directly; only an explicit screenshot runs the T13 OCR stages, and the
//! recognized blocks come from the engine's granted workspace artifact, never
//! from geometry invented here.
//!
//! The session lives in memory on [`Host`](crate::jobs::host::Host). It carries
//! the session generation and the cancel latch, so a result that lands after a
//! cancel can never be committed as a new success. Cancel and close are the two
//! terminal gestures: cancel ends the Job, close only destroys the window and
//! leaves the submitted Job running (design §4).
//!
//! The launcher opens the region picker first. Its screenshot trigger supplies
//! a display id and display-local physical pixels. Hide the picker and any
//! previous result before reading the frame, then show the result overlay.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use transly_capture::{OverlayId, OverlayWindow, Rect};
use transly_core::{
    ApiError, Asset, AssetKind, AssetMetadata, ErrorCode, Id, InputAssetRef, InputAssetTag,
    InputRef, JobOptions, Lang, OcrUnit, OutputFormat, Pipeline, Quality, Retention, Stage,
    UnitOutput, UnitPayload, UnitSpec,
};
use transly_store::Assets;

use crate::commands::capture::{capture_region_png, clipboard_text, selection_text};
use crate::jobs::dispatch::{ModelCallOutcome, StageCall, StageObserver};
use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::types::{CreateTextJobArgs, OptionsArgs};
use crate::jobs::util::{new_id, now, sha256_str};
use crate::jobs::StageFailure;

/// The overlay's Tauri window label; the WebView host mounts the feature only
/// for this label.
pub(crate) const WINDOW_LABEL: &str = "quick-result";

/// The stable overlay identity used when the frame must exclude this window.
const OVERLAY_ID: OverlayId = OverlayId(9001);

/// The explicit OCR workspace artifact written by the delivered registration.
const OCR_ARTIFACT_PREFIX: &str = "ocr-";

/// What started the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// AX/UIA focused selection.
    Selection,
    /// The user explicitly allowed one clipboard copy assist.
    Clipboard,
    /// Explicit screenshot region, then the T13 OCR stages.
    Screenshot,
    /// A literal text handed in by the smoke harness, never a product entry.
    Text,
}

/// The session phase, mirrored to the WebView as the closed `phase` field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    /// The selection could not be read; the overlay offers the explicit
    /// clipboard/OCR remedies instead of simulating a copy.
    NeedsInput,
    /// A capture/OCR call is in flight.
    Reading,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

/// One OCR observation carried to the overlay (low confidence, empty text).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickWarning {
    pub code: String,
    pub message: String,
}

/// The in-memory session. Only the overlay reads it; the Job stays canonical.
#[derive(Clone, Debug)]
pub struct Session {
    id: u64,
    phase: Phase,
    trigger: Option<Trigger>,
    text: Option<String>,
    asset_id: Option<Id>,
    job_id: Option<Id>,
    warnings: Vec<QuickWarning>,
    error: Option<ApiError>,
    cancelled: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            id: 0,
            phase: Phase::Idle,
            trigger: None,
            text: None,
            asset_id: None,
            job_id: None,
            warnings: Vec::new(),
            error: None,
            cancelled: false,
        }
    }
}

impl Session {
    /// Start a new generation. Any older result is discarded by session id.
    fn begin(&mut self, trigger: Trigger) -> u64 {
        self.id = self.id.saturating_add(1);
        self.phase = Phase::Reading;
        self.trigger = Some(trigger);
        self.text = None;
        self.asset_id = None;
        self.job_id = None;
        self.warnings.clear();
        self.error = None;
        self.cancelled = false;
        self.id
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            session_id: self.id,
            phase: self.phase,
            trigger: self.trigger,
            text: self.text.clone(),
            asset_id: self.asset_id.clone(),
            job_id: self.job_id.clone(),
            warnings: self.warnings.clone(),
            error: self.error.clone(),
            cancelled: self.cancelled,
        }
    }
}

/// The frozen WebView projection. No path, no capture token, no hidden field.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub session_id: u64,
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Trigger>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<Id>,
    pub warnings: Vec<QuickWarning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub cancelled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartArgs {
    kind: Trigger,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    consent: bool,
    #[serde(default)]
    auto: bool,
    #[serde(default)]
    source_lang: Option<Lang>,
    #[serde(default)]
    display_id: Option<u32>,
    #[serde(default)]
    rect: Option<Rect>,
    /// The overlay bounds to exclude from the frame. The Tauri trigger passes
    /// its own window; a direct caller may omit it.
    #[serde(default)]
    overlay: Option<OverlayBounds>,
    #[serde(default)]
    options: OptionsArgs,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OverlayBounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl OverlayBounds {
    fn window(self) -> OverlayWindow {
        OverlayWindow {
            id: OVERLAY_ID,
            bounds: Rect::new(self.x, self.y, self.width, self.height),
        }
    }
}

/// Route one `desktop_quick_result_*` command.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "desktop_quick_result_status" => to_value(snapshot(host)),
        "desktop_quick_result_start" => {
            let args: StartArgs = decode(arguments)?;
            to_value(start(host, args)?)
        }
        "desktop_quick_result_cancel" => to_value(cancel(host)?),
        "desktop_quick_result_close" => to_value(close(host)),
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

fn snapshot(host: &Host) -> Snapshot {
    host.quick_result
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .snapshot()
}

fn lock<'a>(host: &'a Host) -> std::sync::MutexGuard<'a, Session> {
    host.quick_result
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Run one trigger. Every classified capture failure becomes a session state
/// the overlay can act on; it is never a fabricated success.
fn start(host: &Host, args: StartArgs) -> Result<Snapshot, ApiError> {
    // `text` exists only for the smoke harness; a product caller gets the three
    // real triggers or the existing `create_text_job` command.
    if args.kind == Trigger::Text
        && std::env::var_os("TRANSLY_SMOKE_QUICK_RESULT_TEXT").is_none()
    {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "quick_result.unknown_kind",
            false,
        ));
    }
    // Consent is the user's explicit decision; a forged call changes no state.
    if args.kind == Trigger::Clipboard && !args.consent {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "quick_result.consent_required",
            false,
        ));
    }
    let session_id = {
        let mut session = lock(host);
        session.begin(args.kind)
    };
    let source_lang = args.source_lang.clone().unwrap_or_else(auto_lang);
    let extra: Vec<OverlayWindow> = args.overlay.map(OverlayBounds::window).into_iter().collect();

    let captured: Result<CapturedText, CaptureFailure> = match args.kind {
        Trigger::Text => {
            match args.text.clone().filter(|text| !text.trim().is_empty()) {
                Some(text) => Ok(CapturedText {
                    text,
                    asset_id: None,
                    warnings: Vec::new(),
                }),
                None => Err(CaptureFailure::plain(api_error(
                    ErrorCode::InputRequired,
                    "quick_result.text_required",
                    false,
                ))),
            }
        }
        Trigger::Selection => {
            let auto_enabled = host
                .db
                .get_settings()
                .ok()
                .flatten()
                .map(|record| record.value.desktop.auto_selection_enabled)
                .unwrap_or(false);
            selection_text(&host.capture, args.auto, auto_enabled)
                .map(|text| CapturedText {
                    text,
                    asset_id: None,
                    warnings: Vec::new(),
                })
                .map_err(CaptureFailure::plain)
        }
        Trigger::Clipboard => clipboard_text(&host.capture, args.consent)
            .map(|text| CapturedText {
                text,
                asset_id: None,
                warnings: Vec::new(),
            })
            .map_err(CaptureFailure::plain),
        Trigger::Screenshot => screenshot(host, &args, &extra),
    };

    match captured {
        Ok(captured) => commit_result(host, session_id, args.kind, source_lang, args.options.clone(), captured),
        Err(failure) => {
            let mut session = lock(host);
            if session.id != session_id || session.cancelled {
                return Ok(session.snapshot());
            }
            session.asset_id = failure.asset_id.clone();
            session.error = Some(failure.error.clone());
            session.phase = if matches!(
                failure.error.code,
                ErrorCode::Cancelled | ErrorCode::InputRequired
            ) {
                Phase::NeedsInput
            } else {
                match args.kind {
                    Trigger::Selection | Trigger::Clipboard => Phase::NeedsInput,
                    Trigger::Screenshot | Trigger::Text => Phase::Failed,
                }
            };
            if failure.error.code == ErrorCode::Cancelled {
                session.error = None;
            }
            Ok(session.snapshot())
        }
    }
}

/// Commit a successful capture into the session and submit the text Job.
///
/// This is the one path a late result can turn into a success, so it owns the
/// latch: a result that lands after the user cancelled (or closed, which bumps
/// the session id) is discarded instead of committing an orphan Job. Extracted
/// so the latch is reachable without the real OCR supervisor.
fn commit_result(
    host: &Host,
    session_id: u64,
    kind: Trigger,
    source_lang: Lang,
    options: OptionsArgs,
    captured: CapturedText,
) -> Result<Snapshot, ApiError> {
    // The capture may have been cancelled while OCR ran. Discard the late
    // result instead of committing a success the user cancelled.
    if is_stale(host, session_id) {
        return Ok(snapshot(host));
    }
    {
        let mut session = lock(host);
        if session.id != session_id {
            return Ok(session.snapshot());
        }
        session.text = Some(captured.text.clone());
        session.asset_id = captured.asset_id.clone();
        session.warnings = captured.warnings.clone();
    }
    let options = if kind == Trigger::Text {
        options
    } else {
        OptionsArgs::default()
    };
    match crate::jobs::text::create_text_job(
        host,
        CreateTextJobArgs {
            client_request_id: new_id(),
            text: captured.text,
            source_lang,
            options,
        },
    ) {
        Ok(job) => {
            let mut session = lock(host);
            if session.id == session_id && !session.cancelled {
                session.job_id = Some(job.id);
                session.phase = Phase::Running;
                session.error = None;
                return Ok(session.snapshot());
            }
            Ok(session.snapshot())
        }
        Err(failure) => {
            let mut session = lock(host);
            if session.id == session_id && !session.cancelled {
                session.phase = Phase::Failed;
                session.error = Some(failure.to_api());
            }
            Ok(session.snapshot())
        }
    }
}

struct CapturedText {
    text: String,
    asset_id: Option<Id>,
    warnings: Vec<QuickWarning>,
}

struct CaptureFailure {
    error: ApiError,
    asset_id: Option<Id>,
}

impl CaptureFailure {
    fn plain(error: ApiError) -> Self {
        Self {
            error,
            asset_id: None,
        }
    }
}

/// Explicit screenshot: capture PNG, keep the image, run the delivered OCR
/// stages, read the engine's block artifact and only then create the text Job.
fn screenshot(
    host: &Host,
    args: &StartArgs,
    extra: &[OverlayWindow],
) -> Result<CapturedText, CaptureFailure> {
    let display_id = args.display_id.ok_or_else(|| {
        CaptureFailure::plain(api_error(
            ErrorCode::InputRequired,
            "quick_result.region_required",
            false,
        ))
    })?;
    let rect = args.rect.ok_or_else(|| {
        CaptureFailure::plain(api_error(
            ErrorCode::InputRequired,
            "quick_result.region_required",
            false,
        ))
    })?;
    let frame = capture_region_png(&host.capture, display_id, rect, extra)
        .map_err(CaptureFailure::plain)?;
    let (asset_id, path) = persist_capture(host, &frame).map_err(CaptureFailure::plain)?;
    match run_ocr(host, &asset_id, &path) {
        Ok((text, warnings)) => Ok(CapturedText {
            text,
            asset_id: Some(asset_id),
            warnings,
        }),
        // The image stays for comparison; the failure carries its id so the
        // overlay can still show the frame.
        Err(error) => Err(CaptureFailure {
            error,
            asset_id: Some(asset_id),
        }),
    }
}

/// Store the captured frame as a persistent source Asset. Called only after a
/// successful capture, so a cancelled or degenerate region leaves no Asset.
fn persist_capture(
    host: &Host,
    frame: &transly_capture::CapturedFrame,
) -> Result<(Id, std::path::PathBuf), ApiError> {
    let asset_id = new_id();
    let relative = Assets::asset_relative_path(&asset_id, "frame.png").map_err(store_error)?;
    let staged = host
        .assets
        .prepare_bytes(&relative, &frame.png)
        .map_err(store_error)?;
    let sha256 = staged.sha256().clone();
    let byte_size = staged.byte_size();
    let published = staged.rename().map_err(store_error)?;
    let path = published.absolute().to_path_buf();
    let at = now();
    let asset = Asset {
        id: asset_id.clone(),
        document_id: None,
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Source,
        retention: Retention::Persistent,
        relative_path: relative,
        sha256: Some(sha256),
        mime_type: "image/png".to_owned(),
        byte_size,
        page_index: None,
        width_px: Some(frame.width),
        height_px: Some(frame.height),
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: at,
    };
    host.db
        .write(move |tx| tx.insert_asset(&asset))
        .map_err(store_error)?;
    Ok((asset_id, path))
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _stage: Stage, _segment_ids: &[Id], _profile_id: &Id) {}
    fn model_request_finished(
        &mut self,
        _stage: Stage,
        _outcome: ModelCallOutcome,
        _model_label: Option<&str>,
    ) {
    }
}

/// Run the delivered `ocr` route through the fixed dispatcher. Missing model or
/// engine is the handler's classified failure, not a Rust fallback. Shared with
/// the subtitle bar's calibration sample (T33), which passes a temp frame and a
/// fresh, uncommitted asset id.
pub(crate) fn run_ocr(
    host: &Host,
    asset_id: &Id,
    image: &std::path::Path,
) -> Result<(String, Vec<QuickWarning>), ApiError> {
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        api_error(
            ErrorCode::ModelUnavailable,
            "error.engine_unavailable",
            false,
        )
    })?;
    let job_id = new_id();
    let unit = UnitSpec {
        stage: Stage::Ocr,
        unit_key: sha256_str(&format!("quick.ocr.v1:{}", job_id)),
        input_fingerprint: sha256_str(&image.to_string_lossy()),
        execution_fingerprint: sha256_str("quick.ocr.v1"),
        payload: UnitPayload::Ocr(OcrUnit {
            image_path: image.to_string_lossy().into_owned(),
        }),
    };
    let options = ocr_options(host);
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::Capture,
        input_subtype: crate::jobs::InputSubtype::Page,
        stage: Stage::Ocr,
        job_id: &job_id,
        generation: 1,
        unit: &unit,
        options: &options,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: None,
    };
    let warnings = match host.dispatcher.dispatch(call) {
        Ok(UnitOutput::Ocr(output)) => output
            .warnings
            .into_iter()
            .map(|warning| QuickWarning {
                code: warning.code.as_str().to_owned(),
                message: warning.message,
            })
            .collect::<Vec<_>>(),
        Ok(_) => {
            return Err(api_error(
                ErrorCode::InternalError,
                "quick_result.ocr_invalid_output",
                false,
            ))
        }
        Err(failure) => return Err(stage_error(failure)),
    };
    let text = read_ocr_text(host, &job_id)?;
    Ok((text, warnings))
}

/// The classified dispatch failure as the overlay receives it. The missing
/// component rides the envelope's `detail` so the remedy can name the exact
/// binary, runtime or model instead of only the generic key.
fn stage_error(failure: StageFailure) -> ApiError {
    let mut error = api_error(failure.code, failure.message_key, failure.retryable);
    error.detail = failure.component.map(|label| label.as_str().to_owned());
    error
}

/// The stage needs a `JobOptions` snapshot but owns no Job; resolve the product
/// defaults without requiring an installed translation model.
fn ocr_options(host: &Host) -> JobOptions {
    let settings = host
        .db
        .get_settings()
        .ok()
        .flatten()
        .map(|record| record.value)
        .unwrap_or_default();
    JobOptions {
        quality: Quality::Standard,
        target_lang: settings.target_lang,
        provider_profile_id: None,
        source_lang: None,
        output_format: OutputFormat::None,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: crate::jobs::keyword_rules_version(),
        pipeline_schema_version: 1,
    }
}

/// Read the OCR blocks the delivered registration wrote for this call. The
/// file name and shape are the engine contract; no block is invented here.
fn read_ocr_text(host: &Host, job_id: &Id) -> Result<String, ApiError> {
    let workspace = host.workspace.as_ref().ok_or_else(|| {
        api_error(
            ErrorCode::InternalError,
            "quick_result.workspace_missing",
            false,
        )
    })?;
    let path = workspace.join(format!("{OCR_ARTIFACT_PREFIX}{job_id}.json"));
    let bytes = std::fs::read(&path).map_err(|_| {
        api_error(
            ErrorCode::SourceUnavailable,
            "quick_result.ocr_result_missing",
            false,
        )
    })?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        api_error(
            ErrorCode::InternalError,
            "quick_result.ocr_result_invalid",
            false,
        )
    })?;
    let blocks = value
        .get("blocks")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            api_error(
                ErrorCode::InternalError,
                "quick_result.ocr_result_invalid",
                false,
            )
        })?;
    let lines: Vec<&str> = blocks
        .iter()
        .filter_map(|block| block.get("source_text").and_then(Value::as_str))
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return Err(api_error(
            ErrorCode::SourceUnavailable,
            "quick_result.ocr_empty",
            false,
        ));
    }
    Ok(lines.join("\n"))
}

/// Cancel ends the Job. The session latches `cancelled`, so a unit that lands
/// afterwards is discarded instead of becoming a late success.
fn cancel(host: &Host) -> Result<Snapshot, ApiError> {
    let job_id = {
        let mut session = lock(host);
        if session.phase == Phase::Idle {
            return Ok(session.snapshot());
        }
        session.cancelled = true;
        session.phase = Phase::Cancelled;
        session.error = None;
        session.job_id.clone()
    };
    if let Some(job_id) = job_id {
        let _ = crate::commands::invoke(host, "cancel_job", json!({ "job_id": job_id }));
    }
    Ok(snapshot(host))
}

/// Close clears the surface without cancelling the submitted Job (design §4:
/// Esc does not cancel a Job). The Tauri layer then destroys the window.
///
/// The session id is bumped so a capture/OCR unit that was still in flight when
/// the window closed lands against a stale generation and can never commit an
/// orphan Job into a surface that no longer exists.
fn close(host: &Host) -> Snapshot {
    let mut session = lock(host);
    session.id = session.id.saturating_add(1);
    session.phase = Phase::Idle;
    session.trigger = None;
    session.text = None;
    session.asset_id = None;
    session.job_id = None;
    session.warnings.clear();
    session.error = None;
    session.cancelled = false;
    session.snapshot()
}

fn is_stale(host: &Host, session_id: u64) -> bool {
    let session = lock(host);
    session.id != session_id || session.cancelled
}

fn auto_lang() -> Lang {
    Lang::try_from("auto").expect("frozen language tag")
}

fn decode<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments).map_err(|_| {
        api_error(
            ErrorCode::InvalidArgument,
            "command.invalid_arguments",
            false,
        )
    })
}

fn to_value<T: Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|_| {
        api_error(
            ErrorCode::InternalError,
            "command.serialize",
            false,
        )
    })
}

fn store_error(error: transly_store::StoreError) -> ApiError {
    let failure: crate::jobs::JobFailure = error.into();
    failure.to_api()
}

// ---------------------------------------------------------------------------
// Tauri window surface
// ---------------------------------------------------------------------------

/// Open (or show) the quick-result window. The window is a real WebviewWindow,
/// not an in-page overlay; reopening focuses the existing one.
pub fn open<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.show();
        return Ok(());
    }
    WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::App("index.html".into()))
        .title("Transly Quick Result")
        .inner_size(420.0, 300.0)
        .min_inner_size(360.0, 220.0)
        .resizable(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .build()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Hide the overlay before a capture/read. Returns whether a window was up, so
/// the trigger only waits when hiding can actually return focus to the source
/// app (the selection/clipboard read must not run against our own WebView).
fn hide<R: Runtime>(app: &AppHandle<R>) -> bool {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.hide();
        return true;
    }
    false
}

/// The overlay's bounds in global logical coordinates, for the capture plan
/// that excludes this application's own chrome from the frame.
fn overlay_bounds<R: Runtime>(window: &WebviewWindow<R>) -> Option<OverlayBounds> {
    let scale = window.scale_factor().ok()?;
    if scale <= 0.0 {
        return None;
    }
    let position = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    Some(OverlayBounds {
        x: (position.x as f64 / scale).round() as i32,
        y: (position.y as f64 / scale).round() as i32,
        width: (size.width as f64 / scale).round() as u32,
        height: (size.height as f64 / scale).round() as u32,
    })
}

/// Run one trigger and show the overlay. This is the single entry the future
/// hotkey handler calls; the WebView never builds the window itself.
pub fn trigger<R: Runtime>(app: &AppHandle<R>, kind: &str, options: Option<Value>) -> Value {
    let mut args = options.unwrap_or_else(|| json!({}));
    if let Value::Object(map) = &mut args {
        map.insert("kind".to_owned(), Value::String(kind.to_owned()));
        if !map.contains_key("overlay") {
            if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
                if let Some(bounds) = overlay_bounds(&window) {
                    if let Ok(value) = serde_json::to_value(bounds) {
                        map.insert("overlay".to_owned(), value);
                    }
                }
            }
        }
    }
    // The frame must not contain this window and the AX/clipboard read must run
    // against the source app: hide first, then let the OS return focus before
    // the command reads anything.
    let picker = (kind == "screenshot")
        .then(|| app.get_webview_window(crate::speech_window::REGION_WINDOW_LABEL))
        .flatten();
    if let Some(window) = &picker {
        if window.hide().is_err() {
            return json!({
                "schema_version": 1,
                "ok": false,
                "error": crate::commands::capture::capture_error(transly_capture::CaptureError::Internal)
            });
        }
    }
    if hide(app) || picker.is_some() {
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    let envelope = match app.try_state::<crate::ui_dispatch::UiHost>() {
        Some(ui) => crate::ui_dispatch::invoke_envelope(&ui, "desktop_quick_result_start", Some(args)),
        None => json!({
            "schema_version": 1,
            "ok": false,
            "error": { "code": "INTERNAL_ERROR", "message_key": "error.host_unavailable", "retryable": true }
        }),
    };
    if envelope["ok"] == false {
        if let Some(window) = picker {
            let _ = window.show();
            return envelope;
        }
    }
    let _ = open(app);
    envelope
}

/// Tauri command: trigger a quick result. `kind` is
/// `selection | clipboard | screenshot | text`; `options` carries the explicit
/// consent, region, literal text or option overrides.
///
/// `async` because it opens the overlay window: a window built on the
/// event-loop thread deadlocks WebView2 on Windows (`WebviewWindowBuilder::new`
/// docs, wry#583). Tauri runs an async command on its own runtime thread.
#[tauri::command]
pub async fn quick_result_trigger(app: AppHandle, kind: String, options: Option<Value>) -> Value {
    trigger(&app, &kind, options)
}

/// Tauri command: destroy the overlay window. The submitted Job is untouched.
#[tauri::command]
pub fn quick_result_close_window(
    app: AppHandle,
    ui: tauri::State<'_, crate::ui_dispatch::UiHost>,
) -> Value {
    let _ = crate::ui_dispatch::invoke_checked(&ui, "desktop_quick_result_close", None);
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.destroy();
    }
    json!({ "schema_version": 1, "ok": true, "data": null })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use serde_json::json;
    use transly_capture::{
        Capability, ControlInfo, ControlKind, Display, DisplayId, DisplayLayout, FakePlatform,
        PermissionStatus, Rect,
    };
    use transly_core::{ApiError, ErrorCode, Label, ProviderProfile};
    use transly_runtime::engine::EngineLaunch;
    use transly_runtime::llm::ProviderCredential;

    use crate::jobs::{JobHost, JobHostConfig};
    use crate::jobs::{StageCall, StageDispatch, StageFailure};
    use transly_core::UnitOutput;

    /// The hermetic host must never reach a provider or the engine. Every stage
    /// is a classified `MODEL_UNAVAILABLE`, so a test observes the creation and
    /// overlay states without a network call.
    struct NoEngineStages;

    impl StageDispatch for NoEngineStages {
        fn dispatch(&self, _call: StageCall<'_>) -> Result<UnitOutput, StageFailure> {
            Err(StageFailure::new(
                ErrorCode::ModelUnavailable,
                "test.no_engine",
            ))
        }
    }

    fn display() -> Display {
        Display {
            id: DisplayId(0),
            bounds: Rect::new(0, 0, 1200, 800),
            scale: 1.0,
            primary: true,
        }
    }

    /// The fixture cloud profile from `contracts/fixtures.json`. It keeps the
    /// Job resolvable without a local model; the hermetic host still has no
    /// engine, so the worker fails the translate stage instead of reaching out.
    fn cloud_profile() -> ProviderProfile {
        serde_json::from_value(json!({
            "id": "019ba100-0000-7000-8000-000000000011",
            "name": "OpenAI",
            "kind": "cloud",
            "revision": 1,
            "enabled": true,
            "protocol": "anthropic-messages",
            "base_url": "https://api.example.com/v1",
            "api_key_ref": "keychain:transly/openai",
            "auth_style": "x-api-key",
            "model_ref": null,
            "models": { "fast": null, "structured": null, "translate": "gpt", "vision": null },
            "capabilities": {
                "effort_levels": ["none", "low"],
                "json_object": true,
                "json_schema": true,
                "max_context": 128000,
                "stream": true,
                "thinking_toggle": false,
                "vision": false
            },
            "pricing": { "currency": "USD", "input": 1.0, "output": 2.0, "cache_read": null },
            "limits": { "concurrency": 2, "rpd": null, "rpm": 60, "tpm": null },
            "defaults": {
                "temperature": 0.2,
                "max_tokens": 4096,
                "thinking": false,
                "effort": "none",
                "response_format": "none"
            },
            "transport": { "timeout_ms": 60000, "max_retries": 2, "proxy_ref": null },
            "headers": {},
            "runtime": null,
            "created_at": "2026-12-04T00:00:00.000Z",
            "updated_at": "2026-12-04T00:00:01.000Z"
        }))
        .expect("fixture profile")
    }

    fn host(platform: FakePlatform) -> (JobHost, Arc<FakePlatform>, tempfile::TempDir) {
        let platform = Arc::new(platform);
        let root = tempfile::tempdir().expect("data root");
        let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
            .with_capture(platform.clone())
            .with_provider_profile(cloud_profile())
            .with_provider_credential(ProviderCredential::new("test-token"))
            .with_cloud_enabled(true)
            .with_dispatcher(Arc::new(NoEngineStages));
        let host = JobHost::open_hermetic(config).expect("hermetic host");
        (host, platform, root)
    }

    fn call(host: &JobHost, command: &str, args: Value) -> Result<Value, ApiError> {
        host.invoke(command, args)
    }

    fn selection_platform(text: &str) -> FakePlatform {
        FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display()]))
            .with_control(ControlInfo::new(ControlKind::TextField, Some(text.to_owned())))
    }

    /// Build a host whose workspace is a real directory, so the OCR handoff
    /// (`read_ocr_text`) can be exercised against the same `ocr-<job_id>.json`
    /// path the engine's registration handler writes.
    fn host_with_workspace(
        platform: FakePlatform,
    ) -> (JobHost, Arc<FakePlatform>, tempfile::TempDir) {
        let platform = Arc::new(platform);
        let root = tempfile::tempdir().expect("data root");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace dir");
        let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
            .with_capture(platform.clone())
            .with_provider_profile(cloud_profile())
            .with_provider_credential(ProviderCredential::new("test-token"))
            .with_cloud_enabled(true)
            .with_dispatcher(Arc::new(NoEngineStages))
            .with_workspace(workspace);
        let host = JobHost::open_hermetic(config).expect("hermetic host");
        (host, platform, root)
    }

    #[test]
    fn selection_creates_a_text_job_and_reports_the_original_text() {
        let (host, _platform, _root) = host(selection_platform("hello world"));
        let out = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "selection", "source_lang": "en" }),
        )
        .expect("start selection");
        assert_eq!(out["phase"], "running", "{out}");
        assert_eq!(out["text"], "hello world");
        assert!(out["job_id"].is_string(), "{out}");
        assert_eq!(out["trigger"], "selection");
        assert_eq!(out["cancelled"], false);

        let job_id = out["job_id"].as_str().expect("job id");
        let job = call(&host, "get_job", json!({ "job_id": job_id })).expect("get_job");
        assert_eq!(job["pipeline"], "capture");
        assert!(job["document_id"].is_string());
    }

    #[test]
    fn unreadable_selection_offers_a_remedy_and_never_copies() {
        let (host, platform, _root) = host(
            FakePlatform::new()
                .with_displays(DisplayLayout::new(vec![display()]))
                .with_control(ControlInfo::new(
                    ControlKind::Password,
                    Some("secret".to_owned()),
                )),
        );
        let out = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "selection" }),
        )
        .expect("start selection");
        assert_eq!(out["phase"], "needs_input");
        assert_eq!(out["error"]["message_key"], "capture.protected_content");
        assert!(out["job_id"].is_null(), "{out}");
        assert_eq!(*platform.copies.lock().unwrap(), 0, "no simulated copy");
    }

    #[test]
    fn clipboard_assist_requires_explicit_consent_and_restores_the_clipboard() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display()]))
            .with_clipboard(0, "original", true)
            .with_copy_result(1, "copied text");
        let (host, platform, _root) = host(platform);

        let refused = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "clipboard" }),
        )
        .expect_err("consent required");
        assert_eq!(refused.message_key.as_str(), "quick_result.consent_required");
        assert_eq!(*platform.copies.lock().unwrap(), 0, "no copy without consent");
        assert_eq!(platform.restores.lock().unwrap().len(), 0);

        let out = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "clipboard", "consent": true, "source_lang": "en" }),
        )
        .expect("consented clipboard");
        assert_eq!(out["text"], "copied text");
        assert_eq!(out["phase"], "running", "{out}");
        assert_eq!(*platform.copies.lock().unwrap(), 1);
        assert_eq!(platform.restores.lock().unwrap().len(), 1);
    }

    #[test]
    fn screenshot_capture_excludes_the_overlay_and_cancel_leaves_no_asset() {
        let monitor = Display {
            id: DisplayId(27),
            bounds: Rect::new(-1200, 0, 1200, 800),
            scale: 2.0,
            primary: false,
        };
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display(), monitor]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Granted);
        let (host, platform, _root) = host(platform);

        // A cancelled/degenerate region fails before any asset is written.
        let error = call(
            &host,
            "desktop_quick_result_start",
            json!({
                "kind": "screenshot",
                "display_id": 0,
                "rect": { "x": 0, "y": 0, "width": 0, "height": 0 }
            }),
        )
        .expect("degenerate start returns a state");
        assert_eq!(error["phase"], "needs_input", "{error}");
        assert!(error["error"].is_null(), "Esc shows no error banner: {error}");
        assert!(error["asset_id"].is_null(), "{error}");
        assert_eq!(platform.captured.lock().unwrap().len(), 0);

        // A real region captures with the overlay hidden from the frame.
        let out = call(
            &host,
            "desktop_quick_result_start",
            json!({
                "kind": "screenshot",
                "display_id": 27,
                "rect": { "x": 10, "y": 20, "width": 100, "height": 50 },
                "overlay": { "x": -1195, "y": 10, "width": 50, "height": 25 }
            }),
        )
        .expect("start screenshot");
        // No engine in the hermetic host: OCR is a classified model failure,
        // and the image stays available for comparison.
        assert_eq!(out["phase"], "failed", "{out}");
        assert_eq!(out["error"]["code"], "MODEL_UNAVAILABLE", "{out}");
        assert_eq!(
            platform.captured.lock().unwrap().as_slice(),
            &[transly_capture::Region {
                display_id: DisplayId(27),
                rect: Rect::new(10, 20, 100, 50),
            }]
        );
        let asset_id: Id = serde_json::from_value(out["asset_id"].clone()).expect("asset id");
        let asset = host.host().db.get_asset(&asset_id).expect("capture asset");
        assert_eq!(asset.mime_type, "image/png");
        assert_eq!((asset.width_px, asset.height_px), (Some(100), Some(50)));
        let path = host.host().assets.absolute(&asset.relative_path).expect("asset path");
        let bytes = std::fs::read(path).expect("capture bytes");
        assert!(
            bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "the frame reached the asset as a real PNG"
        );
        let hides = platform.captured_hide.lock().unwrap().clone();
        assert_eq!(hides.len(), 1);
        assert_eq!(hides[0], vec![OVERLAY_ID], "overlay excluded from the frame");
    }

    #[test]
    fn screenshot_without_a_region_is_refused_before_capture() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Granted);
        let (host, platform, _root) = host(platform);
        let out = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "screenshot" }),
        )
        .expect("missing region");
        assert_eq!(out["phase"], "needs_input", "{out}");
        assert_eq!(out["error"]["message_key"], "quick_result.region_required");
        assert_eq!(platform.captured.lock().unwrap().len(), 0);
    }

    #[test]
    fn permission_denied_is_a_remedy_not_a_fabricated_frame() {
        let platform = FakePlatform::new()
            .with_displays(DisplayLayout::new(vec![display()]))
            .with_permission(Capability::ScreenCapture, PermissionStatus::Denied);
        let (host, platform, _root) = host(platform);
        let out = call(
            &host,
            "desktop_quick_result_start",
            json!({
                "kind": "screenshot",
                "display_id": 0,
                "rect": { "x": 0, "y": 0, "width": 40, "height": 40 }
            }),
        )
        .expect("denied capture");
        assert_eq!(out["phase"], "failed", "{out}");
        assert_eq!(out["error"]["code"], "PERMISSION_DENIED");
        assert!(out["asset_id"].is_null(), "{out}");
        assert_eq!(platform.captured.lock().unwrap().len(), 0);
    }

    #[test]
    fn read_ocr_text_reads_the_engine_artifact_and_classifies_failures() {
        let (host, _platform, _root) = host_with_workspace(FakePlatform::new());
        let workspace = host.host().workspace.clone().expect("workspace");

        // The artifact matches OcrResult.as_dict(): blocks carry source_text.
        let job_id = new_id();
        std::fs::write(
            workspace.join(format!("ocr-{job_id}.json")),
            serde_json::json!({
                "page_index": 0,
                "width": 100,
                "height": 50,
                "reading_direction": "ltr",
                "needs_review": false,
                "blocks": [
                    { "source_text": "一行目", "confidence": 0.9 },
                    { "source_text": "二行目", "confidence": 0.8 }
                ],
                "warnings": []
            })
            .to_string(),
        )
        .expect("write artifact");
        assert_eq!(
            read_ocr_text(host.host(), &job_id).expect("read back"),
            "一行目\n二行目"
        );

        // A malformed artifact is a classified failure, never a fallback.
        let malformed = new_id();
        std::fs::write(workspace.join(format!("ocr-{malformed}.json")), "{ not json")
            .expect("write malformed");
        let error = read_ocr_text(host.host(), &malformed).expect_err("malformed");
        assert_eq!(error.message_key.as_str(), "quick_result.ocr_result_invalid");

        // A missing artifact is a classified failure, never an empty success.
        let missing = new_id();
        let error = read_ocr_text(host.host(), &missing).expect_err("missing");
        assert_eq!(error.message_key.as_str(), "quick_result.ocr_result_missing");
    }

    #[test]
    fn a_dispatched_ocr_failure_keeps_its_missing_component() {
        // The direct OCR path is not a Job, so the component has to ride the
        // ApiError; without it the overlay could only show the generic key.
        let error = stage_error(
            StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                .missing_component(Label::try_from("onnxruntime").expect("component")),
        );
        assert_eq!(error.code, ErrorCode::DependencyMissing);
        assert_eq!(error.message_key.as_str(), "stage.dependency_missing");
        assert_eq!(error.detail.as_deref(), Some("onnxruntime"));
    }

    #[test]
    fn the_failed_snapshot_exposes_the_missing_component_on_the_wire() {
        let mut session = Session::default();
        session.error = Some(stage_error(
            StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                .missing_component(Label::try_from("faster-whisper").expect("component")),
        ));
        let value = serde_json::to_value(session.snapshot()).expect("snapshot");
        assert_eq!(value["error"]["code"], "DEPENDENCY_MISSING");
        assert_eq!(value["error"]["message_key"], "stage.dependency_missing");
        assert_eq!(value["error"]["detail"], "faster-whisper");
    }

    #[test]
    fn cancel_then_restart_starts_a_fresh_generation() {
        let (host, _platform, _root) = host(selection_platform("hello"));
        let started = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "selection", "source_lang": "en" }),
        )
        .expect("start");
        assert_eq!(started["phase"], "running");

        let cancelled = call(&host, "desktop_quick_result_cancel", json!({})).expect("cancel");
        assert_eq!(cancelled["phase"], "cancelled");
        assert_eq!(cancelled["cancelled"], true);

        // A second start still works: a new generation is not stale.
        let restarted = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "selection", "source_lang": "en" }),
        )
        .expect("restart");
        assert_eq!(restarted["phase"], "running");
        assert_eq!(restarted["cancelled"], false);
        assert_ne!(restarted["session_id"], started["session_id"]);
    }

    #[test]
    fn cancel_during_ocr_discards_the_late_succeeded_result() {
        let (host, _platform, _root) = host(FakePlatform::new());
        // A screenshot generation begins, then the user cancels while the OCR
        // unit is still in flight.
        let session_id = { lock(host.host()).begin(Trigger::Screenshot) };
        cancel(host.host()).expect("cancel");

        // The late capture lands as a success. The latch discards it instead of
        // committing a Job the user already cancelled.
        let captured = CapturedText {
            text: "認識したテキスト".to_owned(),
            asset_id: None,
            warnings: Vec::new(),
        };
        let out = commit_result(
            host.host(),
            session_id,
            Trigger::Screenshot,
            auto_lang(),
            OptionsArgs::default(),
            captured,
        )
        .expect("late commit");
        assert_eq!(out.phase, Phase::Cancelled, "{out:?}");
        assert_eq!(out.cancelled, true, "{out:?}");
        assert!(out.job_id.is_none(), "{out:?}");
        assert!(out.text.is_none(), "late text never surfaces: {out:?}");
    }

    #[test]
    fn close_clears_the_surface_without_cancelling_the_job() {
        let (host, _platform, _root) = host(selection_platform("hello"));
        let started = call(
            &host,
            "desktop_quick_result_start",
            json!({ "kind": "selection", "source_lang": "en" }),
        )
        .expect("start");
        let job_id = started["job_id"].as_str().expect("job id").to_owned();
        let closed = call(&host, "desktop_quick_result_close", json!({})).expect("close");
        assert_eq!(closed["phase"], "idle");
        assert!(closed["job_id"].is_null());
        let job = call(&host, "get_job", json!({ "job_id": job_id })).expect("job survives");
        assert_ne!(job["state"], "cancelled");
    }

    #[test]
    fn close_bumps_the_session_so_a_late_result_is_stale() {
        let (host, _platform, _root) = host(FakePlatform::new());
        // A screenshot generation begins, then the window closes while the OCR
        // unit is still in flight.
        let session_id = { lock(host.host()).begin(Trigger::Screenshot) };
        close(host.host());

        // The late success lands on the stale generation and is discarded.
        let captured = CapturedText {
            text: "認識したテキスト".to_owned(),
            asset_id: None,
            warnings: Vec::new(),
        };
        let out = commit_result(
            host.host(),
            session_id,
            Trigger::Screenshot,
            auto_lang(),
            OptionsArgs::default(),
            captured,
        )
        .expect("late commit");
        assert_eq!(out.phase, Phase::Idle, "{out:?}");
        assert!(out.job_id.is_none(), "{out:?}");
        assert!(out.text.is_none(), "{out:?}");
    }

    #[test]
    fn unknown_quick_result_command_is_refused() {
        let (host, _platform, _root) = host(selection_platform("x"));
        let error = call(&host, "desktop_quick_result_nope", json!({}))
            .expect_err("unknown command");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message_key.as_str(), "command.unknown");
    }
}
