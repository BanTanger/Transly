//! The subtitle-bar native window (T33).
//!
//! The bar is the second always-on-top window, distinct from a Job and a
//! Document. It holds one in-memory `bar_session`: a parsed cue table, an
//! optional calibration region and a monotonic clock. Plain playback never
//! asks for a screen or accessibility permission; only an explicit
//! `speech_bar_set_calibration` requests screen recording and a region, and a
//! calibration `sample` runs one low-frequency OCR against that region. The
//! bar's session is released on close so an OCR session and any staged frame
//! never outlive the window.
//!
//! The cue table, clock and matching live here so the bar WebView (a second
//! process) reads one state through `speech_bar_get_state`; the WebView only
//! renders it and forwards the gestures (play/pause, nudge, calibration,
//! exit).

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, Position, Runtime, Size, State, WebviewUrl,
    WebviewWindowBuilder,
};
use tauri_plugin_dialog::DialogExt;

use transly_capture::{Capability, Display, PermissionStatus, Rect};
use transly_core::{ApiError, BarPosition, ErrorCode, Id, Label};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::util::new_id;

/// The bar's Tauri window label; the WebView host mounts the bar surface only
/// for this label.
pub(crate) const WINDOW_LABEL: &str = "speech-bar";

/// The full-screen region-picker overlay (T33). It is a second always-on-top
/// window that spans the union of every display so the user can box a subtitle
/// region on any monitor; the chosen rect is mapped back to a display id plus
/// that display's physical pixels before it reaches calibration.
pub(crate) const REGION_WINDOW_LABEL: &str = "speech-bar-region";

/// The fixed window geometry the bar respects. Width is the canonical setting
/// (`desktop.speech_bar.width_px`); height is content-driven with the floor and
/// ceiling §22 names. These bounds are data so the builder and the tests read
/// the same values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechBarSpec {
    pub min_width: u32,
    pub max_width: u32,
    pub min_height: u32,
    pub max_height: u32,
    /// The initial height before any cue is shown.
    pub default_height: u32,
    /// Whether the OS blanks this window from screen capture. The bar is user
    /// content — a person reports what it looks like — so it stays capturable,
    /// unlike the floating ball, whose exclusion is deliberate.
    pub content_protected: bool,
}

pub fn speech_bar_spec() -> SpeechBarSpec {
    SpeechBarSpec {
        min_width: 360,
        max_width: 1200,
        min_height: 96,
        max_height: 320,
        default_height: 96,
        content_protected: false,
    }
}

/// One parsed cue. The text may carry a newline for a two-line cue; the bar
/// renders at most two lines at a time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BarCue {
    pub index: u32,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// The frozen calibration state: an enabled flag plus the confirmed region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calibration {
    pub enabled: bool,
    pub display_id: u32,
    pub rect: Rect,
}

/// The bar's alignment status, mirrored to the WebView.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BarStatus {
    /// Following the clock; a calibration hit was seen within the window.
    Aligned,
    /// No calibration hit for at least 10 seconds: display by time only.
    TimeOnly,
    /// Two consecutive OCR samples had text but matched no cue.
    Mismatch,
}

impl Default for BarStatus {
    fn default() -> Self {
        BarStatus::Aligned
    }
}

/// The monotonic clock. Its position is frozen while paused and advanced from
/// `resumed_at` while playing; a nudge shifts the frozen position and restarts
/// the playing base.
struct Clock {
    position_ms: i64,
    playing: bool,
    resumed_at: Option<Instant>,
}

impl Clock {
    fn new() -> Self {
        Self {
            position_ms: 0,
            playing: false,
            resumed_at: None,
        }
    }

    fn now_ms(&self) -> i64 {
        if self.playing {
            let elapsed = self
                .resumed_at
                .map(|t| t.elapsed().as_millis() as i64)
                .unwrap_or(0);
            self.position_ms + elapsed
        } else {
            self.position_ms
        }
    }

    fn play(&mut self) {
        if !self.playing {
            self.playing = true;
            self.resumed_at = Some(Instant::now());
        }
    }

    fn pause(&mut self) {
        if self.playing {
            self.position_ms = self.now_ms();
            self.playing = false;
            self.resumed_at = None;
        }
    }

    fn nudge(&mut self, delta_ms: i64) {
        self.position_ms = (self.now_ms() + delta_ms).max(0);
        if self.playing {
            self.resumed_at = Some(Instant::now());
        }
    }

    fn seek(&mut self, position_ms: i64) {
        self.position_ms = position_ms.max(0);
        if self.playing {
            self.resumed_at = Some(Instant::now());
        }
    }
}

/// The in-memory bar session. Only one may exist (the bar is a single window).
struct BarSession {
    cues: Vec<BarCue>,
    clock: Clock,
    calibration: Option<Calibration>,
    status: BarStatus,
    /// Timestamp of the last calibration hit, for the 10-second "time only"
    /// transition.
    last_hit_at: Option<Instant>,
    /// When calibration was enabled. It is the reference point for the
    /// 10-second rule until the first hit, so a fresh calibration never flips
    /// to "仅按时间" on its first miss.
    calibration_started_at: Option<Instant>,
    /// Consecutive OCR samples that had text but matched no cue.
    consecutive_mismatch: u32,
    /// The last sampled frame hash, and how long it has stayed unchanged, for
    /// the 2-second stillness pause. A hash of the captured pixels is used, not
    /// the OCR text, so a frame that moves but reads the same text still
    /// resumes the clock.
    last_frame_hash: Option<u64>,
    frame_unchanged_since: Option<Instant>,
    /// Whether the clock was paused by stillness (not by the user), so a
    /// frame that moves again can resume it (§22 §6 rule 3).
    stillness_paused: bool,
}

impl BarSession {
    fn new(cues: Vec<BarCue>) -> Self {
        Self {
            cues,
            clock: Clock::new(),
            calibration: None,
            status: BarStatus::Aligned,
            last_hit_at: None,
            calibration_started_at: None,
            consecutive_mismatch: 0,
            last_frame_hash: None,
            frame_unchanged_since: None,
            stillness_paused: false,
        }
    }

    /// The cue(s) to show at `clock_ms`: the active cue, or nothing in a gap.
    fn current_text(&self, clock_ms: i64) -> Option<String> {
        self.cues
            .iter()
            .find(|cue| clock_ms >= cue.start_ms && clock_ms < cue.end_ms)
            .map(|cue| cue.text.clone())
    }

    /// Pause the clock for a still frame, remembering that stillness did it so
    /// a frame that moves again can resume (§22 §6 rule 3).
    fn pause_for_stillness(&mut self) {
        if self.clock.playing {
            self.clock.pause();
            self.stillness_paused = true;
        }
    }

    /// Resume a clock stillness paused, once the sampled frame changes.
    fn resume_after_stillness(&mut self) {
        if self.stillness_paused && !self.clock.playing {
            self.clock.play();
            self.stillness_paused = false;
        }
    }
}

/// The in-memory bar state. Held on [`Host`] so the calibration path can reach
/// the capture platform and the OCR dispatcher through the same seams the other
/// surfaces use.
pub(crate) struct BarState {
    session: Mutex<Option<BarSession>>,
    /// The result document the launcher handed to the next bar mount. Taken
    /// once by the WebView, so a remount never mounts the same document twice.
    pending_mount: Mutex<Option<Id>>,
}

impl Default for BarState {
    fn default() -> Self {
        Self {
            session: Mutex::new(None),
            pending_mount: Mutex::new(None),
        }
    }
}

impl BarState {
    /// Reset the session, releasing the calibration region and any staged
    /// frame. Called when the bar window closes and at exit.
    pub(crate) fn clear(&self) {
        *self.session.lock().unwrap_or_else(|p| p.into_inner()) = None;
        // A pending mount belongs to the window that just closed: the next
        // open must start from the loader, not from a document the user
        // opened in a bar they already dismissed.
        *self.pending_mount.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Hand one document id to the next bar window mount.
    pub(crate) fn queue_mount(&self, document_id: Id) {
        *self.pending_mount.lock().unwrap_or_else(|p| p.into_inner()) = Some(document_id);
    }

    /// Take the queued document id, clearing it so it mounts at most once.
    pub(crate) fn take_mount(&self) -> Option<Id> {
        self.pending_mount
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }
}

/// One parsed-cue failure, carrying the 1-based entry index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SrtParseError {
    pub entry: usize,
    pub reason: String,
}

/// Parse product SRT text into in-memory cues. Only UTF-8 SRT is accepted; the
/// timestamps accept a comma or a dot separator. The parser rejects a malformed
/// entry with its 1-based index so the surface can locate it instead of
/// silently dropping a cue.
pub fn parse_srt(text: &str) -> Result<Vec<BarCue>, SrtParseError> {
    // Strip a UTF-8 BOM; the surface rejects non-UTF-8 at the boundary.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let blocks = split_blocks(text);
    if blocks.is_empty() {
        return Err(SrtParseError {
            entry: 0,
            reason: "no cues".to_owned(),
        });
    }
    let mut cues = Vec::with_capacity(blocks.len());
    for (offset, block) in blocks.iter().enumerate() {
        let entry = offset + 1;
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        // The index line is optional in the wild; accept a block of
        // "timestamp + text" when the first line is not a number.
        let mut cursor = 0;
        if lines.is_empty() {
            return Err(SrtParseError {
                entry,
                reason: "empty entry".to_owned(),
            });
        }
        if lines[cursor].chars().all(|c| c.is_ascii_digit()) {
            cursor += 1;
        }
        if cursor >= lines.len() {
            return Err(SrtParseError {
                entry,
                reason: "missing timestamp".to_owned(),
            });
        }
        let (start_ms, end_ms) = parse_timestamp_line(lines[cursor]).ok_or_else(|| SrtParseError {
            entry,
            reason: "bad timestamp".to_owned(),
        })?;
        if end_ms <= start_ms {
            return Err(SrtParseError {
                entry,
                reason: "non-monotonic timestamp".to_owned(),
            });
        }
        let text_lines = &lines[cursor + 1..];
        if text_lines.is_empty() {
            return Err(SrtParseError {
                entry,
                reason: "missing text".to_owned(),
            });
        }
        // A cue holds at most two display lines; further lines are folded into
        // the second (the bar shows at most two).
        let text = fold_text_lines(text_lines);
        cues.push(BarCue {
            index: entry as u32,
            start_ms,
            end_ms,
            text,
        });
    }
    cues.sort_by_key(|cue| cue.start_ms);
    Ok(cues)
}

fn split_blocks(text: &str) -> Vec<String> {
    text.split("\n\n")
        .map(str::trim)
        .filter(|block| !block.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Fold an arbitrary number of text lines into at most two display lines.
fn fold_text_lines(lines: &[&str]) -> String {
    if lines.len() <= 2 {
        return lines.join("\n");
    }
    let first = lines[0];
    let rest = lines[1..].join(" ");
    format!("{first}\n{rest}")
}

/// Parse an SRT timestamp line `HH:MM:SS,mmm --> HH:MM:SS,mmm`.
fn parse_timestamp_line(line: &str) -> Option<(i64, i64)> {
    let mut parts = line.split("-->");
    let start = parts.next()?.trim();
    let end = parts.next()?.trim();
    Some((parse_timestamp(start)?, parse_timestamp(end)?))
}

fn parse_timestamp(value: &str) -> Option<i64> {
    let value = value.replace(',', ".");
    let mut split = value.split('.');
    let clock = split.next()?;
    let millis = split.next().unwrap_or("0");
    let mut clock_parts = clock.split(':');
    let hours: i64 = clock_parts.next()?.parse().ok()?;
    let minutes: i64 = clock_parts.next()?.parse().ok()?;
    let seconds: i64 = clock_parts.next()?.parse().ok()?;
    let millis: i64 = millis.parse().ok()?;
    Some(((hours * 3600 + minutes * 60 + seconds) * 1000) + millis)
}

/// Normalize text for fuzzy matching: NFKC (which unifies full-width and
/// half-width forms and composes), then keep only alphanumerics — Han, kana and
/// latin letters — and drop whitespace and punctuation.
fn normalize_match(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.nfkc()
        .filter(|ch| ch.is_alphanumeric())
        .collect()
}

fn char_bigrams(text: &str) -> Vec<(char, char)> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 2 {
        return Vec::new();
    }
    chars.windows(2).map(|w| (w[0], w[1])).collect()
}

/// Character-bigram Jaccard similarity.
fn bigram_similarity(left: &str, right: &str) -> f64 {
    let a = char_bigrams(left);
    let b = char_bigrams(right);
    if a.is_empty() && b.is_empty() {
        return if left == right { 1.0 } else { 0.0 };
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let union = (a.len() + b.len()) as f64;
    let mut intersection = 0usize;
    let mut remaining = b.clone();
    for bigram in &a {
        if let Some(pos) = remaining.iter().position(|candidate| candidate == bigram) {
            intersection += 1;
            remaining.remove(pos);
        }
    }
    intersection as f64 / (union - intersection as f64)
}

/// Normalized edit-distance similarity in `[0, 1]`.
fn edit_similarity(left: &str, right: &str) -> f64 {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (curr[j] + 1)
                .min(prev[j + 1] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    let distance = prev[b.len()];
    1.0 - (distance as f64 / a.len().max(b.len()) as f64)
}

/// Similarity between one cue and the OCR text. Short texts use containment,
/// longer texts take the larger of bigram Jaccard and normalized edit distance.
fn similarity(cue_text: &str, ocr_text: &str) -> f64 {
    let cue = normalize_match(cue_text);
    let ocr = normalize_match(ocr_text);
    if cue.is_empty() || ocr.is_empty() {
        return 0.0;
    }
    if cue.chars().count() < 6 || ocr.chars().count() < 6 {
        if cue.contains(&ocr) || ocr.contains(&cue) {
            return 1.0;
        }
        return 0.0;
    }
    bigram_similarity(&cue, &ocr).max(edit_similarity(&cue, &ocr))
}

/// The outcome of one calibration OCR sample.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchOutcome {
    /// The matched cue index, or `None` when ambiguous/no match.
    pub hit: Option<usize>,
    pub status: BarStatus,
    /// Whether the clock should jump to the hit cue's start.
    pub seek_to_ms: Option<i64>,
}

const ENTER_THRESHOLD: f64 = 0.82;
const AMBIGUITY_MARGIN: f64 = 0.1;
const MAX_BACKWARD_MS: i64 = 120_000;
const CONSECUTIVE_MISMATCH_LIMIT: u32 = 2;
const TIME_ONLY_MS: i64 = 10_000;

/// Match OCR text against the cues near the clock. The search window is the six
/// cues around the current pointer (`cues[ptr-1 .. ptr+4]`). A hit requires the
/// best candidate to beat the next by `AMBIGUITY_MARGIN`, and a backward jump of
/// more than 120 seconds is refused.
fn match_cues(cues: &[BarCue], clock_ms: i64, ocr_text: &str, status: BarStatus) -> MatchOutcome {
    let normalized = normalize_match(ocr_text);
    if normalized.is_empty() {
        return MatchOutcome {
            hit: None,
            status,
            seek_to_ms: None,
        };
    }
    let active = cues
        .iter()
        .position(|cue| clock_ms >= cue.start_ms && clock_ms < cue.end_ms)
        .unwrap_or_else(|| {
            cues
                .iter()
                .position(|cue| cue.start_ms > clock_ms)
                .unwrap_or(cues.len().saturating_sub(1))
        });
    let start = active.saturating_sub(1);
    let end = (active + 4).min(cues.len());
    let window = &cues[start..end];

    let enter = ENTER_THRESHOLD;

    let mut scored: Vec<(f64, usize)> = window
        .iter()
        .enumerate()
        .map(|(offset, cue)| {
            let cue_index = start + offset;
            let sim = similarity(&cue.text, &ocr_text);
            // Time-distance penalty: |cue_start - clock| / 30s * 0.2, capped 0.3.
            let distance = (cue.start_ms - clock_ms).abs() as f64 / 1000.0;
            let penalty = (distance / 30.0 * 0.2).min(0.3);
            (sim - penalty, cue_index)
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let best = scored.first().copied();
    let second = scored.get(1).map(|s| s.0).unwrap_or(0.0);
    let Some((score, cue_index)) = best else {
        return MatchOutcome {
            hit: None,
            status,
            seek_to_ms: None,
        };
    };
    if score < enter {
        return MatchOutcome {
            hit: None,
            status,
            seek_to_ms: None,
        };
    }
    if score - second < AMBIGUITY_MARGIN {
        return MatchOutcome {
            hit: None,
            status,
            seek_to_ms: None,
        };
    }
    // A backward jump beyond the limit must be confirmed twice; the bar
    // remembers the previous pointer, so a single backward leap is refused.
    let cue = &cues[cue_index];
    if cue.start_ms < clock_ms - MAX_BACKWARD_MS {
        return MatchOutcome {
            hit: None,
            status,
            seek_to_ms: None,
        };
    }
    MatchOutcome {
        hit: Some(cue_index),
        status: BarStatus::Aligned,
        seek_to_ms: Some(cue.start_ms),
    }
}

/// Advance the status after one calibration sample. `millis_since_reference`
/// is the elapsed time since the last hit, or since calibration started before
/// the first hit (`None` when neither has happened — never in practice, but the
/// caller must not fabricate a "time only" from it).
fn next_status(
    status: BarStatus,
    hit: bool,
    has_text: bool,
    millis_since_reference: Option<i64>,
    consecutive_mismatch: u32,
) -> (BarStatus, u32) {
    let mut mismatch = consecutive_mismatch;
    if hit {
        return (BarStatus::Aligned, 0);
    }
    let mut next = status;
    // No text on screen: no mismatch judgment, but a long silence still falls
    // back to time-only.
    if has_text {
        mismatch += 1;
        if mismatch >= CONSECUTIVE_MISMATCH_LIMIT {
            next = BarStatus::Mismatch;
        }
    }
    // "仅按时间" only after a real 10-second gap with no hit. A fresh
    // calibration has a reference (its start time), so it never flips on the
    // first miss; only a genuine ten seconds of no hit does.
    if let Some(millis) = millis_since_reference {
        if millis >= TIME_ONLY_MS {
            next = BarStatus::TimeOnly;
        }
    }
    (next, mismatch)
}

/// Open (or focus) the bar window. Width and height come from the canonical
/// `desktop.speech_bar` setting; a manual resize persists there. A fresh window
/// queues `document_id` (the result document the launcher has open) for its
/// first mount; an already-open bar keeps its live session untouched.
pub fn open<R: Runtime>(app: &AppHandle<R>, document_id: Option<Id>) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.show();
        return Ok(());
    }
    // Queued before the build: the WebView mounts asynchronously once the
    // window exists, and the mount reads it back with `speech_bar_take_mount`.
    if let Some(document_id) = document_id {
        if let Some(ui) = app.try_state::<crate::ui_dispatch::UiHost>() {
            ui.queue_speech_bar_mount(document_id);
        }
    }
    let spec = speech_bar_spec();
    let settings = app
        .try_state::<crate::ui_dispatch::UiHost>()
        .and_then(|ui| ui.settings_snapshot());
    let width = settings
        .as_ref()
        .map(|settings| settings.desktop.speech_bar.width_px as f64)
        .unwrap_or(720.0);
    let width = width.clamp(spec.min_width as f64, spec.max_width as f64);
    let height = settings
        .as_ref()
        .map(|settings| settings.desktop.speech_bar.height_px as f64)
        .unwrap_or(spec.default_height as f64);
    let height = height.clamp(spec.min_height as f64, spec.max_height as f64);
    let position = settings
        .as_ref()
        .and_then(|settings| settings.desktop.speech_bar.position);
    let (x, y) = bar_position(app, position, width, height);
    WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::App("index.html".into()))
        .title("Transly 字幕条")
        .inner_size(width, height)
        .min_inner_size(spec.min_width as f64, spec.min_height as f64)
        .max_inner_size(spec.max_width as f64, spec.max_height as f64)
        .resizable(true)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .content_protected(spec.content_protected)
        .focused(false)
        .position(x, y)
        .build()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The bar's restored logical top-left from a normalized workspace position
/// (the `desktop.speech_bar.position` `[0, 1]` pair). `None` places the bar at
/// the bottom-center of the primary display, matching the floating ball's
/// fallback. The origin is included so a display at a negative origin still
/// restores onto its visible area.
fn bar_position<R: Runtime>(
    app: &AppHandle<R>,
    position: Option<BarPosition>,
    width: f64,
    height: f64,
) -> (f64, f64) {
    let (origin, display) = bar_primary_frame(app);
    bar_position_from_frame(position, origin, display, width, height)
}

/// The pure restore rule, separated so the unit tests assert it without an
/// `AppHandle`. `position` is the normalized `[0, 1]` workspace pair; `None`
/// places the bar bottom-center of the display, matching the floating ball.
fn bar_position_from_frame(
    position: Option<BarPosition>,
    origin: (f64, f64),
    display: (f64, f64),
    width: f64,
    height: f64,
) -> (f64, f64) {
    let (origin_x, origin_y) = origin;
    let (display_w, display_h) = display;
    let max_x = origin_x + (display_w - width).max(0.0);
    let max_y = origin_y + (display_h - height).max(0.0);
    match position {
        Some(p) if p.x.is_finite() && p.y.is_finite() => (
            (origin_x + p.x * (display_w - width)).clamp(origin_x, max_x),
            (origin_y + p.y * (display_h - height)).clamp(origin_y, max_y),
        ),
        _ => (
            (origin_x + (display_w - width) / 2.0).clamp(origin_x, max_x),
            (origin_y + display_h - height).max(origin_y),
        ),
    }
}

/// The primary monitor's logical origin and size, or a fixed fallback for a
/// headless run (the same fallback the desktop-windows tests assert against).
fn bar_primary_frame<R: Runtime>(app: &AppHandle<R>) -> ((f64, f64), (f64, f64)) {
    let Some(monitor) = app.primary_monitor().ok().flatten() else {
        return ((0.0, 0.0), (1440.0, 900.0));
    };
    let scale = monitor.scale_factor().max(0.0);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let size = monitor.size().to_logical::<f64>(scale);
    let origin = monitor.position().to_logical::<f64>(scale);
    ((origin.x, origin.y), (size.width, size.height))
}

/// Destroy the bar window and release its session. The recognition subscription
/// and any staged frame are dropped with the session, so closing the bar never
/// depends on the tray to stop the calibration.
pub fn close<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if let Some(ui) = app.try_state::<crate::ui_dispatch::UiHost>() {
        let _ = crate::ui_dispatch::invoke_checked(&ui, "speech_bar_close_session", None);
    }
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.destroy();
    }
    Ok(())
}

/// Tauri command: create or focus the subtitle-bar window.
///
/// `document_id` is the result document the caller has open; a fresh bar mounts
/// its cues on first paint instead of stopping at the idle loader. An id that
/// is not a canonical UUIDv7 is refused here, so the bar never mounts a
/// document that cannot exist.
///
/// `async` because it builds a window: a window built on the event-loop thread
/// deadlocks WebView2 on Windows (`WebviewWindowBuilder::new` docs, wry#583).
///
/// `rename_all` keeps the frozen snake_case argument names the rest of the IPC
/// surface uses (`document_id`), not Tauri's camelCase default.
#[tauri::command(rename_all = "snake_case")]
pub async fn speech_bar_open(app: AppHandle, document_id: Option<String>) -> Value {
    let document_id = match mount_document_id(document_id) {
        Ok(value) => value,
        Err(error) => return error_envelope(&error),
    };
    match open(&app, document_id) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(error) => json!({
            "schema_version": 1,
            "ok": false,
            "error": { "code": "INTERNAL_ERROR", "message_key": "speech_bar.open_failed", "retryable": true, "detail": error }
        }),
    }
}

/// Tauri command: take the document a fresh bar window should mount, once.
///
/// The bar WebView calls this after mount. A caller outside the bar window gets
/// the same classification as the geometry command instead of mounting a
/// document the window cannot show; an empty queue leaves the idle loader.
#[tauri::command]
pub fn speech_bar_take_mount(
    app: AppHandle,
    state: State<'_, crate::ui_dispatch::UiHost>,
) -> Value {
    if let Some(refusal) = window_presence_fail(app.get_webview_window(WINDOW_LABEL).is_some()) {
        return refusal;
    }
    json!({
        "schema_version": 1,
        "ok": true,
        "data": { "document_id": state.take_speech_bar_mount() }
    })
}

/// The handoff reply when the bar window a command targets is gone. A caller
/// that lost its window is told so instead of acting on state nothing renders.
fn window_presence_fail(window_present: bool) -> Option<Value> {
    (!window_present).then(|| geometry_fail("speech_bar.window_missing"))
}

/// Parse the optional document id `speech_bar_open` carries. `Id` only accepts
/// a canonical lowercase UUIDv7, so any other string is an argument error.
fn mount_document_id(raw: Option<String>) -> Result<Option<Id>, ApiError> {
    raw.map(|value| {
        Id::try_from(value)
            .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false))
    })
    .transpose()
}

/// One `Result<T>` envelope for a failure the command hit before it could call
/// a handler (argument validation).
fn error_envelope(error: &ApiError) -> Value {
    json!({
        "schema_version": 1,
        "ok": false,
        "error": {
            "code": error.code,
            "message_key": error.message_key,
            "retryable": error.retryable,
        },
    })
}

/// Tauri command: destroy the bar window and release its session.
#[tauri::command]
pub fn speech_bar_close(app: AppHandle) -> Value {
    match close(&app) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(error) => json!({
            "schema_version": 1,
            "ok": false,
            "error": { "code": "INTERNAL_ERROR", "message_key": "speech_bar.close_failed", "retryable": true, "detail": error }
        }),
    }
}

/// The union frame of every display in global logical coordinates, so the
/// region picker can box a region on any monitor: `(width, height, origin_x,
/// origin_y)`. A headless run falls back to a fixed 1440×900 frame.
fn region_picker_frame(displays: &[Display]) -> (f64, f64, f64, f64) {
    if displays.is_empty() {
        return (1440.0, 900.0, 0.0, 0.0);
    }
    let min_x = displays.iter().map(|d| d.bounds.x).min().unwrap_or(0);
    let min_y = displays.iter().map(|d| d.bounds.y).min().unwrap_or(0);
    let max_x = displays.iter().map(|d| d.bounds.right()).max().unwrap_or(0);
    let max_y = displays.iter().map(|d| d.bounds.bottom()).max().unwrap_or(0);
    (
        (max_x - min_x).max(0) as f64,
        (max_y - min_y).max(0) as f64,
        min_x as f64,
        min_y as f64,
    )
}

fn region_picker_url(displays: &[Display], screenshot: bool) -> Result<&'static str, ApiError> {
    if !screenshot {
        return Ok("index.html");
    }
    if displays.is_empty() {
        return Err(crate::commands::capture::capture_error(
            transly_capture::CaptureError::Unsupported,
        ));
    }
    Ok("index.html?capture=screenshot")
}

fn open_region_picker<R: Runtime>(
    app: &AppHandle<R>,
    displays: &[Display],
    url: &str,
) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(REGION_WINDOW_LABEL) {
        let current = window.url().map_err(|error| error.to_string())?;
        let target = current.join(url).map_err(|error| error.to_string())?;
        if current.query() != target.query() {
            window.navigate(target).map_err(|error| error.to_string())?;
        }
        return window.show().map_err(|error| error.to_string());
    }
    let (width, height, x, y) = region_picker_frame(displays);
    WebviewWindowBuilder::new(app, REGION_WINDOW_LABEL, WebviewUrl::App(url.into()))
        .title("Transly 画面校准")
        .inner_size(width, height)
        .position(x, y)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(true)
        .build()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Tauri command: create or focus the full-screen region picker.
///
/// `async` because it builds a window: a window built on the event-loop thread
/// deadlocks WebView2 on Windows (`WebviewWindowBuilder::new` docs, wry#583).
#[tauri::command]
pub async fn speech_bar_open_region(app: AppHandle, screenshot: Option<bool>) -> Value {
    let displays = app
        .try_state::<crate::ui_dispatch::UiHost>()
        .map(|ui| ui.display_layout())
        .unwrap_or_default();
    let url = match region_picker_url(&displays, screenshot.unwrap_or(false)) {
        Ok(url) => url,
        Err(error) => return error_envelope(&error),
    };
    match open_region_picker(&app, &displays, url) {
        Ok(()) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(error) => json!({
            "schema_version": 1,
            "ok": false,
            "error": { "code": "INTERNAL_ERROR", "message_key": "speech_bar.region_open_failed", "retryable": true, "detail": error }
        }),
    }
}

/// Tauri command: destroy the region picker overlay (after a confirm or a
/// cancel).
#[tauri::command]
pub fn speech_bar_close_region(app: AppHandle) -> Value {
    if let Some(window) = app.get_webview_window(REGION_WINDOW_LABEL) {
        let _ = window.destroy();
    }
    json!({ "schema_version": 1, "ok": true, "data": null })
}

/// Normalize a moved bar's logical top-left back to the stored `[0, 1]`
/// workspace coordinates, against the primary display's logical origin and
/// size. `None` when the display cannot host the bar.
fn normalize_bar_position(
    position: (f64, f64),
    origin: (f64, f64),
    display: (f64, f64),
    bar: (f64, f64),
) -> Option<(f64, f64)> {
    let width = display.0 - bar.0;
    let height = display.1 - bar.1;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((
        ((position.0 - origin.0) / width).clamp(0.0, 1.0),
        ((position.1 - origin.1) / height).clamp(0.0, 1.0),
    ))
}

fn geometry_fail(message_key: &'static str) -> Value {
    json!({
        "schema_version": 1,
        "ok": false,
        "error": { "code": "INTERNAL_ERROR", "message_key": message_key, "retryable": true }
    })
}

/// The window's current logical size, or a fixed fallback.
fn current_logical_size<R: Runtime>(window: &tauri::WebviewWindow<R>) -> (f64, f64) {
    let scale = window.scale_factor().unwrap_or(1.0).max(0.0);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    window
        .inner_size()
        .map(|size| {
            let logical = size.to_logical::<f64>(scale);
            (logical.width, logical.height)
        })
        .unwrap_or((720.0, 96.0))
}

/// The window's current logical frame `(x, y, width, height)`, or a fixed
/// fallback. The top-left is the outer position; the size is the inner size,
/// matching `speech_bar_save_position` and `current_logical_size`.
fn current_logical_frame<R: Runtime>(window: &tauri::WebviewWindow<R>) -> (f64, f64, f64, f64) {
    let (width, height) = current_logical_size(window);
    let scale = window.scale_factor().unwrap_or(1.0).max(0.0);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let (x, y) = window
        .outer_position()
        .map(|position| {
            let logical = position.to_logical::<f64>(scale);
            (logical.x, logical.y)
        })
        .unwrap_or((0.0, 0.0));
    (x, y, width, height)
}

/// Tauri command: apply bar geometry without a reopen. `width`/`height` are
/// logical pixels (clamped to the §22 bounds); `position` is the normalized
/// `[0, 1]` workspace pair from `desktop.speech_bar.position`. The WebView
/// calls this for content-driven height, a width change and a position change.
///
/// The parameters are flat because `tauriTransport` invokes this command
/// directly (`DIRECT_COMMANDS`), not through `ui_invoke`; a nested `args`
/// parameter would make every resize fail deserialization while the view kept
/// its 96 px idle height and clipped the SRT import.
#[tauri::command]
pub fn speech_bar_resize(
    app: AppHandle,
    width: Option<f64>,
    height: Option<f64>,
    position: Option<BarPosition>,
) -> Value {
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        return geometry_fail("speech_bar.window_missing");
    };
    let spec = speech_bar_spec();
    let (mut current_width, mut current_height) = current_logical_size(&window);
    if let Some(next) = width {
        current_width = next.clamp(spec.min_width as f64, spec.max_width as f64);
    }
    if let Some(next) = height {
        current_height = next.clamp(spec.min_height as f64, spec.max_height as f64);
    }
    if window
        .set_size(Size::Logical(LogicalSize::new(current_width, current_height)))
        .is_err()
    {
        return geometry_fail("speech_bar.resize_failed");
    }
    if let Some(position) = position {
        let (x, y) = bar_position(&app, Some(position), current_width, current_height);
        if window
            .set_position(Position::Logical(LogicalPosition::new(x, y)))
            .is_err()
        {
            return geometry_fail("speech_bar.resize_failed");
        }
    }
    json!({ "schema_version": 1, "ok": true, "data": null })
}

/// Compute the new window frame after an incremental resize delta on one of
/// the eight edges/corners. `frame` is the current logical `(x, y, width,
/// height)`; `dx`/`dy` are the pointer deltas since the last sample (positive
/// = right/down). The edge opposite the grip stays anchored: resizing the
/// left or top edge also moves the top-left so the far edge does not drift.
/// The size clamps to the §22 bounds. An unknown edge is a no-op.
fn resized_frame(
    edge: &str,
    frame: (f64, f64, f64, f64),
    dx: f64,
    dy: f64,
) -> (f64, f64, f64, f64) {
    let (x0, y0, w0, h0) = frame;
    let spec = speech_bar_spec();
    let (w_delta, h_delta) = match edge {
        "e" => (dx, 0.0),
        "w" => (-dx, 0.0),
        "s" => (0.0, dy),
        "n" => (0.0, -dy),
        "se" => (dx, dy),
        "sw" => (-dx, dy),
        "ne" => (dx, -dy),
        "nw" => (-dx, -dy),
        _ => (0.0, 0.0),
    };
    let width = (w0 + w_delta).clamp(spec.min_width as f64, spec.max_width as f64);
    let height = (h0 + h_delta).clamp(spec.min_height as f64, spec.max_height as f64);
    // A grip on the left edge moves that edge (the right edge stays put); a
    // grip on the top edge moves it (the bottom edge stays put).
    let moves_left = matches!(edge, "w" | "sw" | "nw");
    let moves_top = matches!(edge, "n" | "nw" | "ne");
    let x = if moves_left { x0 + w0 - width } else { x0 };
    let y = if moves_top { y0 + h0 - height } else { y0 };
    (x, y, width, height)
}

/// Tauri command: resize the bar from one of the eight edges/corners by an
/// incremental logical delta. macOS tao returns `NotSupported` for
/// `startResizeDragging`, so the WebView drives the resize itself with pointer
/// capture and sends deltas here; this command reads the current frame, applies
/// the delta and sets both size and position (a left/top grip also moves the
/// window). The resting geometry is persisted by `speech_bar_save_position`.
#[tauri::command]
pub fn speech_bar_resize_drag(app: AppHandle, edge: String, dx: f64, dy: f64) -> Value {
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        return geometry_fail("speech_bar.window_missing");
    };
    let frame = current_logical_frame(&window);
    let (x, y, width, height) = resized_frame(&edge, frame, dx, dy);
    if window
        .set_size(Size::Logical(LogicalSize::new(width, height)))
        .is_err()
    {
        return geometry_fail("speech_bar.resize_failed");
    }
    if window
        .set_position(Position::Logical(LogicalPosition::new(x, y)))
        .is_err()
    {
        return geometry_fail("speech_bar.resize_failed");
    }
    json!({ "schema_version": 1, "ok": true, "data": null })
}

/// The geometry a save persists. `position` (the normalized `[0, 1]` pair) and
/// `width_px` are always written from the live window; `height_px` is written
/// only when the save carries a vertical-resize marker — an edge with a
/// north/south component — clamped to the §22 bounds. A marker-free save (a
/// window drag or a width-only resize) returns `None` for the height so the
/// stored height survives and the bar keeps hugging its content.
fn persisted_geometry(
    edge: Option<&str>,
    position: (f64, f64),
    size: (f64, f64),
) -> (BarPosition, u16, Option<u16>) {
    let spec = speech_bar_spec();
    let (x, y) = position;
    let (width, height) = size;
    let width_px = width.round().clamp(spec.min_width as f64, spec.max_width as f64) as u16;
    let height_px = match edge {
        Some(edge) if edge.contains('n') || edge.contains('s') => {
            Some(height.round().clamp(spec.min_height as f64, spec.max_height as f64) as u16)
        }
        _ => None,
    };
    (BarPosition { x, y }, width_px, height_px)
}

/// Tauri command: persist the bar's current position as the normalized
/// `[0, 1]` workspace pair. Called after a drag ends; the next open restores
/// the same spot. `edge` is the resize grip that ended (if any): only a
/// vertical edge persists the live height as the user's chosen height, so a
/// drag or a width-only resize never freezes the bar's content-hugging.
#[tauri::command]
pub fn speech_bar_save_position(
    app: AppHandle,
    state: State<'_, crate::ui_dispatch::UiHost>,
    edge: Option<String>,
) -> Value {
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        return geometry_fail("speech_bar.window_missing");
    };
    let scale = window.scale_factor().unwrap_or(1.0).max(0.0);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let Ok(position) = window.outer_position() else {
        return geometry_fail("speech_bar.position_failed");
    };
    let logical = position.to_logical::<f64>(scale);
    let (width, height) = current_logical_size(&window);
    let (origin, display) = bar_primary_frame(&app);
    let Some((x, y)) = normalize_bar_position(
        (logical.x, logical.y),
        origin,
        display,
        (width, height),
    ) else {
        return geometry_fail("speech_bar.position_failed");
    };
    let Some(mut settings) = state.settings_snapshot() else {
        return geometry_fail("error.host_unavailable");
    };
    let (position, width_px, height_px) = persisted_geometry(edge.as_deref(), (x, y), (width, height));
    settings.desktop.speech_bar.position = Some(position);
    settings.desktop.speech_bar.width_px = width_px;
    if let Some(height) = height_px {
        settings.desktop.speech_bar.height_px = height;
    }
    match state.replace_settings(settings) {
        Ok(_) => json!({ "schema_version": 1, "ok": true, "data": null }),
        Err(_) => geometry_fail("settings.write_failed"),
    }
}

/// Tauri command: open the native `.srt` picker and install the chosen file in
/// one step. The path never crosses back into the WebView; cancel is a normal
/// `data: null` reply rather than an error.
#[tauri::command]
pub async fn speech_bar_pick_srt(
    app: AppHandle,
    state: State<'_, crate::ui_dispatch::UiHost>,
) -> Result<Value, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("字幕文件", &["srt"])
            .blocking_pick_file()
            .and_then(|path| path.into_path().ok())
    })
    .await
    .ok()
    .flatten();
    let Some(path) = picked else {
        return Ok(json!({ "schema_version": 1, "ok": true, "data": null }));
    };
    Ok(crate::ui_dispatch::invoke_envelope(
        &state,
        "speech_bar_import_srt_file",
        Some(json!({ "path": path.to_string_lossy() })),
    ))
}

/// Handle one `speech_bar_*` command for the bar surface.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "speech_bar_import_srt" => import_srt(host, arguments),
        "speech_bar_import_srt_file" => import_srt_file(host, arguments),
        "speech_bar_mount_document" => mount_document(host, arguments),
        "speech_bar_play" => play(host),
        "speech_bar_pause" => pause(host),
        "speech_bar_toggle" => toggle(host),
        "speech_bar_nudge" => nudge(host, arguments),
        "speech_bar_seek" => seek(host, arguments),
        "speech_bar_set_calibration" => set_calibration(host, arguments),
        "speech_bar_sample" => sample(host),
        "speech_bar_get_state" => Ok(state(host)),
        "speech_bar_close_session" => {
            host.speech_window.clear();
            Ok(json!({ "session_active": false }))
        }
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportArgs {
    srt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportFileArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentArgs {
    document_id: transly_core::Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NudgeArgs {
    delta_ms: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeekArgs {
    position_ms: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CalibrationArgs {
    enabled: bool,
    #[serde(default)]
    display_id: Option<u32>,
    #[serde(default)]
    rect: Option<Rect>,
}

/// The largest SRT this build reads into memory. A 4-hour film is far under
/// this; the cap stops a mis-picked binary from stalling the bar.
const SRT_MAX_BYTES: u64 = 8 * 1024 * 1024;

fn import_srt(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: ImportArgs = decode(arguments)?;
    install_srt(host, &args.srt)
}

/// Read one user-picked SRT and install it. The path never leaves Rust, the
/// bytes are not copied, and no row records the file.
fn import_srt_file(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: ImportFileArgs = decode(arguments)?;
    let srt = read_srt_file(&args.path)?;
    install_srt(host, &srt)
}

fn read_srt_file(path: &str) -> Result<String, ApiError> {
    let path = Path::new(path);
    let is_srt = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.eq_ignore_ascii_case("srt"))
        .unwrap_or(false);
    if !is_srt {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "error.srt_file_type",
            false,
        ));
    }
    let metadata = fs::metadata(path).map_err(|_| {
        api_error(ErrorCode::SourceUnavailable, "error.srt_file_unreadable", false)
    })?;
    if !metadata.is_file() {
        return Err(api_error(
            ErrorCode::SourceUnavailable,
            "error.srt_file_unreadable",
            false,
        ));
    }
    if metadata.len() > SRT_MAX_BYTES {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "error.srt_file_too_large",
            false,
        ));
    }
    let bytes = fs::read(path).map_err(|_| {
        api_error(ErrorCode::SourceUnavailable, "error.srt_file_unreadable", false)
    })?;
    String::from_utf8(bytes).map_err(|_| {
        api_error(ErrorCode::InvalidArgument, "error.srt_file_encoding", false)
    })
}

fn install_srt(host: &Host, srt: &str) -> Result<Value, ApiError> {
    let cues = parse_srt(srt).map_err(srt_parse_api_error)?;
    let session = BarSession::new(cues);
    *host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(session);
    Ok(state(host))
}

/// Map a parse failure to a classified error that keeps the 1-based entry
/// index on a stable, suffixed message key the surface can display and locate.
fn srt_parse_api_error(error: SrtParseError) -> ApiError {
    ApiError {
        code: ErrorCode::InvalidArgument,
        message_key: Label::try_from(format!("speech_bar.srt_parse_failed.{}", error.entry))
            .unwrap_or_else(|_| {
                Label::try_from("speech_bar.srt_parse_failed".to_owned()).expect("static label")
            }),
        retryable: false,
        detail: None,
    }
}

/// Mount the cues an app-generated Document already owns (T21 integration) in
/// addition to a pasted SRT. The Document's ordered SubtitleCues are read into
/// memory only: no file copy, no DB write, no stored path.
fn mount_document(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: DocumentArgs = decode(arguments)?;
    let cues = host
        .db
        .get_document_subtitle_cues(&args.document_id)
        .map_err(|_| {
            api_error(
                ErrorCode::NotFound,
                "speech_bar.no_cues",
                false,
            )
        })?;
    if cues.is_empty() {
        return Err(api_error(
            ErrorCode::NotFound,
            "speech_bar.no_cues",
            false,
        ));
    }
    let bar_cues: Vec<BarCue> = cues
        .into_iter()
        .map(|cue| BarCue {
            index: cue.ordinal,
            start_ms: cue.start_ms as i64,
            end_ms: cue.end_ms as i64,
            text: cue.lines.join("\n"),
        })
        .collect();
    let session = BarSession::new(bar_cues);
    *host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(session);
    Ok(state(host))
}

fn play(host: &Host) -> Result<Value, ApiError> {
    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    session.clock.play();
    session.stillness_paused = false;
    drop(guard);
    Ok(state(host))
}

fn pause(host: &Host) -> Result<Value, ApiError> {
    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    session.clock.pause();
    session.stillness_paused = false;
    drop(guard);
    Ok(state(host))
}

fn toggle(host: &Host) -> Result<Value, ApiError> {
    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    if session.clock.playing {
        session.clock.pause();
    } else {
        session.clock.play();
    }
    session.stillness_paused = false;
    drop(guard);
    Ok(state(host))
}

fn nudge(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: NudgeArgs = decode(arguments)?;
    if args.delta_ms != 500 && args.delta_ms != -500 {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.bad_nudge",
            false,
        ));
    }
    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    session.clock.nudge(args.delta_ms);
    session.stillness_paused = false;
    drop(guard);
    Ok(state(host))
}

fn seek(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: SeekArgs = decode(arguments)?;
    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    session.clock.seek(args.position_ms);
    session.stillness_paused = false;
    drop(guard);
    Ok(state(host))
}

/// Enable or disable calibration. Only enabling requests screen recording; a
/// plain playback never touches `Capability::ScreenCapture`. A denial leaves
/// calibration off and returns the classification for the settings remedy.
fn set_calibration(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: CalibrationArgs = decode(arguments)?;
    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    if !args.enabled {
        session.calibration = None;
        session.calibration_started_at = None;
        drop(guard);
        return Ok(state(host));
    }
    let display_id = args.display_id.ok_or_else(|| {
        api_error(ErrorCode::InputRequired, "speech_bar.region_required", false)
    })?;
    let rect = args.rect.ok_or_else(|| {
        api_error(ErrorCode::InputRequired, "speech_bar.region_required", false)
    })?;
    if rect.is_empty() {
        return Err(api_error(
            ErrorCode::InputRequired,
            "speech_bar.region_required",
            false,
        ));
    }
    // Ask the OS once for screen recording. A denial is sticky and does not
    // silently fall back to playback: calibration stays off.
    let status = host.capture.permissions().request(
        &**host.capture.platform(),
        Capability::ScreenCapture,
    );
    match status {
        PermissionStatus::Granted | PermissionStatus::NotRequired => {}
        PermissionStatus::Unsupported => {
            session.calibration = None;
            drop(guard);
            return Err(api_error(
                ErrorCode::SourceUnavailable,
                "speech_bar.calibration_unsupported",
                false,
            ));
        }
        _ => {
            session.calibration = None;
            drop(guard);
            return Err(api_error(
                ErrorCode::PermissionDenied,
                "speech_bar.calibration_denied",
                false,
            ));
        }
    }
    session.calibration = Some(Calibration {
        enabled: true,
        display_id,
        rect,
    });
    session.calibration_started_at = Some(Instant::now());
    drop(guard);
    Ok(state(host))
}

/// A deterministic 64-bit FNV-1a hash of the captured frame bytes. Stillness
/// compares two consecutive hashes, so only within-process stability matters,
/// and FNV-1a is cheap enough for a low-frequency sample.
fn hash_frame(frame: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in frame {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// One calibration sample: capture the region, run a low-frequency OCR and
/// match against the cues. The frame is written to a temp file and removed
/// immediately, so no Asset, Document or DB row is created; the region and any
/// frame buffer are released when the session closes.
fn sample(host: &Host) -> Result<Value, ApiError> {
    let (display_id, rect) = {
        let guard = host
            .speech_window
            .session
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(session) = guard.as_ref() else {
            return Err(api_error(
                ErrorCode::InvalidArgument,
                "speech_bar.no_session",
                false,
            ));
        };
        let Some(calibration) = session.calibration else {
            return Err(api_error(
                ErrorCode::InvalidArgument,
                "speech_bar.calibration_off",
                false,
            ));
        };
        (calibration.display_id, calibration.rect)
    };

    let frame = crate::commands::capture::capture_region_png(&host.capture, display_id, rect, &[])?;
    let frame_hash = hash_frame(&frame.png);
    let temp_path = std::env::temp_dir().join(format!("transly-bar-frame-{}.png", new_id()));
    std::fs::write(&temp_path, &frame.png).map_err(|_| {
        api_error(ErrorCode::StorageError, "speech_bar.capture_failed", true)
    })?;
    let ocr_text = crate::quick_result::run_ocr(host, &new_id(), &temp_path).map(|(text, _)| text);
    let _ = std::fs::remove_file(&temp_path);

    let ocr_text = match ocr_text {
        Ok(text) => text,
        Err(error) => {
            // An OCR failure (no model, no engine) leaves the clock and status
            // untouched; the surface shows the classified remedy.
            return Err(error);
        }
    };

    let mut guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_mut() else {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech_bar.no_session",
            false,
        ));
    };
    let clock_ms = session.clock.now_ms();
    let outcome = match_cues(&session.cues, clock_ms, &ocr_text, session.status);
    if let Some(seek_to) = outcome.seek_to_ms {
        session.clock.seek(seek_to);
        session.last_hit_at = Some(Instant::now());
    }
    let has_text = !ocr_text.trim().is_empty();

    // Stillness: pause once the sampled frame has stayed pixel-identical for
    // two seconds, measured from when it last changed — not from the previous
    // sample, which would never reach two seconds under a faster poll. A frame
    // that changes again resumes a stillness-paused clock (§22 §6 rule 3).
    let now = Instant::now();
    if session.last_frame_hash != Some(frame_hash) {
        session.frame_unchanged_since = Some(now);
        session.resume_after_stillness();
    }
    let unchanged_for = session
        .frame_unchanged_since
        .map(|since| now.duration_since(since))
        .unwrap_or_default();
    if unchanged_for.as_millis() >= 2000 {
        session.pause_for_stillness();
    }
    session.last_frame_hash = Some(frame_hash);

    // The 10-second reference is the last hit, or the calibration start before
    // the first hit, so "仅按时间" only appears after a real gap.
    let reference = session.last_hit_at.or(session.calibration_started_at);
    let millis_since_reference = reference.map(|at| now.duration_since(at).as_millis() as i64);
    let (status, mismatch) = next_status(
        session.status,
        outcome.hit.is_some(),
        has_text,
        millis_since_reference,
        session.consecutive_mismatch,
    );
    session.status = status;
    session.consecutive_mismatch = mismatch;

    drop(guard);
    Ok(state(host))
}

/// The full bar state the WebView renders.
fn state(host: &Host) -> Value {
    let guard = host
        .speech_window
        .session
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_ref() else {
        return json!({
            "session_active": false,
            "cues": [],
            "cue_count": 0,
            "clock_ms": 0,
            "playing": false,
            "current": null,
            "calibration": null,
            "status": "aligned",
        });
    };
    let clock_ms = session.clock.now_ms();
    json!({
        "session_active": true,
        "cue_count": session.cues.len(),
        "clock_ms": clock_ms,
        "playing": session.clock.playing,
        "current": session.current_text(clock_ms),
        "calibration": session.calibration.map(|c| json!({
            "enabled": c.enabled,
            "display_id": c.display_id,
            "rect": c.rect,
        })),
        "status": session.status,
    })
}

/// The ApiError carries no detail field, so a parse failure surfaces as a
/// classified error; the entry index remains available on [`SrtParseError`] for
/// the surface to locate the malformed entry when a detail channel exists.
fn decode<T: for<'de> serde::Deserialize<'de>>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.arguments", false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(index: u32, start_ms: i64, end_ms: i64, text: &str) -> BarCue {
        BarCue {
            index,
            start_ms,
            end_ms,
            text: text.to_owned(),
        }
    }

    const SRT: &str = "1\n00:00:00,000 --> 00:00:02,000\n你好世界\n\n2\n00:00:02,000 --> 00:00:05,000\n第二句\n第三行\n\n3\n00:00:05,000 --> 00:00:09,000\nGood morning\n";

    #[test]
    fn parses_a_valid_srt() {
        let cues = parse_srt(SRT).expect("parse");
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0].start_ms, 0);
        assert_eq!(cues[0].end_ms, 2000);
        assert_eq!(cues[0].text, "你好世界");
        // A third line folds into the second.
        assert_eq!(cues[1].text, "第二句\n第三行");
        assert_eq!(cues[2].text, "Good morning");
    }

    #[test]
    fn rejects_a_malformed_entry_with_its_index() {
        let bad = "1\n00:00:00,000 --> 00:00:02,000\nok\n\n2\nnot-a-time --> 00:00:05,000\nbroken\n";
        let error = parse_srt(bad).expect_err("reject");
        assert_eq!(error.entry, 2);
    }

    #[test]
    fn accepts_dot_separators_and_a_bom() {
        let srt = "\u{feff}1\n00:00:01.500 --> 00:00:02.000\nhi\n";
        let cues = parse_srt(srt).expect("parse");
        assert_eq!(cues[0].start_ms, 1500);
    }

    #[test]
    fn rejects_a_non_monotonic_timestamp() {
        let bad = "1\n00:00:05,000 --> 00:00:02,000\nbroken\n";
        assert!(parse_srt(bad).is_err());
    }

    #[test]
    fn clock_pauses_plays_and_nudges() {
        let mut clock = Clock::new();
        assert_eq!(clock.now_ms(), 0);
        clock.play();
        clock.nudge(500);
        assert!(clock.now_ms() >= 500);
        clock.pause();
        let frozen = clock.now_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(clock.now_ms(), frozen, "a paused clock must not advance");
        clock.nudge(-500);
        assert_eq!(clock.now_ms(), frozen - 500);
    }

    #[test]
    fn matching_pulls_the_clock_to_the_cue_start() {
        let cues = vec![
            cue(1, 0, 2000, "你好世界"),
            cue(2, 2000, 5000, "第二句"),
            cue(3, 5000, 9000, "Good morning"),
        ];
        let outcome = match_cues(&cues, 2050, "第二句", BarStatus::Aligned);
        assert_eq!(outcome.hit, Some(1));
        assert_eq!(outcome.seek_to_ms, Some(2000));
    }

    #[test]
    fn no_text_is_never_a_match() {
        let cues = vec![cue(1, 0, 2000, "你好世界")];
        let outcome = match_cues(&cues, 100, "", BarStatus::Aligned);
        assert_eq!(outcome.hit, None);
        assert_eq!(outcome.seek_to_ms, None);
    }

    #[test]
    fn two_mismatches_raise_the_mismatch_status() {
        let (status, mismatch) = next_status(BarStatus::Aligned, false, true, Some(0), 0);
        assert_eq!(mismatch, 1);
        assert_eq!(status, BarStatus::Aligned);
        let (status, mismatch) = next_status(status, false, true, Some(0), mismatch);
        assert_eq!(mismatch, 2);
        assert_eq!(status, BarStatus::Mismatch);
    }

    #[test]
    fn ten_seconds_without_a_hit_goes_time_only() {
        let (status, _) = next_status(BarStatus::Aligned, false, false, Some(10_500), 0);
        assert_eq!(status, BarStatus::TimeOnly);
    }

    #[test]
    fn a_fresh_calibration_does_not_flip_time_only_on_the_first_miss() {
        // Before the first hit the reference is the calibration start: a miss
        // less than 10 seconds later must stay aligned (or mismatch), never
        // jump straight to "仅按时间".
        let (status, _) = next_status(BarStatus::Aligned, false, true, Some(500), 0);
        assert_ne!(status, BarStatus::TimeOnly);
        let (status, _) = next_status(status, false, true, Some(9_900), 0);
        assert_ne!(status, BarStatus::TimeOnly);
        let (status, _) = next_status(status, false, true, Some(10_100), 0);
        assert_eq!(status, BarStatus::TimeOnly);
    }

    #[test]
    fn normalization_folds_full_width_and_strips_punctuation() {
        assert_eq!(normalize_match("Ｈｅｌｌｏ，world!"), "Helloworld");
        assert_eq!(normalize_match("你好，世界。"), "你好世界");
    }

    #[test]
    fn plain_playback_requests_no_screen_permission_but_calibration_does() {
        use std::sync::Arc;
        use transly_capture::FakePlatform;
        use transly_runtime::engine::EngineLaunch;

        let platform = Arc::new(FakePlatform::new());
        let root = tempfile::tempdir().expect("data root");
        let config = crate::jobs::JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("python3"),
        )
        .with_capture(platform.clone())
        .without_worker();
        let host = crate::jobs::JobHost::open_hermetic(config).expect("hermetic host");

        host.invoke(
            "speech_bar_import_srt",
            json!({ "srt": "1\n00:00:00,000 --> 00:00:02,000\nhi\n" }),
        )
        .expect("import");
        host.invoke("speech_bar_play", json!({})).expect("play");
        host.invoke("speech_bar_get_state", json!({})).expect("state");

        assert!(
            !platform
                .requested
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&Capability::ScreenCapture),
            "plain playback must not request screen recording"
        );

        let out = host
            .invoke(
                "speech_bar_set_calibration",
                json!({ "enabled": true, "display_id": 0, "rect": { "x": 0, "y": 0, "width": 100, "height": 100 } }),
            )
            .expect("calibrate");
        assert_eq!(out["calibration"]["enabled"], true);
        assert!(
            platform
                .requested
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&Capability::ScreenCapture),
            "enabling calibration must request screen recording"
        );

        // Disabling releases the region; closing the session clears it.
        host.invoke(
            "speech_bar_set_calibration",
            json!({ "enabled": false }),
        )
        .expect("disable");
        let state = host
            .invoke("speech_bar_get_state", json!({}))
            .expect("state");
        assert_eq!(state["calibration"], json!(null));
    }

    #[test]
    fn a_parse_failure_keeps_the_entry_index_in_the_error() {
        let bad = "1\n00:00:00,000 --> 00:00:02,000\nok\n\n2\nnot-a-time --> 00:00:05,000\nbroken\n";
        let error = parse_srt(bad).expect_err("reject");
        let api = srt_parse_api_error(error);
        assert_eq!(api.message_key.as_str(), "speech_bar.srt_parse_failed.2");
    }

    #[test]
    fn import_srt_reports_the_entry_index_through_invoke() {
        use std::sync::Arc;
        use transly_capture::FakePlatform;
        use transly_runtime::engine::EngineLaunch;

        let platform = Arc::new(FakePlatform::new());
        let root = tempfile::tempdir().expect("data root");
        let config = crate::jobs::JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("python3"),
        )
        .with_capture(platform)
        .without_worker();
        let host = crate::jobs::JobHost::open_hermetic(config).expect("hermetic host");

        let bad = "1\n00:00:00,000 --> 00:00:02,000\nok\n\n2\nnot-a-time --> 00:00:05,000\nbroken\n";
        let error = host
            .invoke("speech_bar_import_srt", json!({ "srt": bad }))
            .expect_err("reject");
        assert_eq!(error.message_key.as_str(), "speech_bar.srt_parse_failed.2");
    }

    #[test]
    fn import_srt_file_reads_the_picked_path_and_installs_it() {
        use std::sync::Arc;
        use transly_capture::FakePlatform;
        use transly_runtime::engine::EngineLaunch;

        let root = tempfile::tempdir().expect("data root");
        let path = root.path().join("movie.srt");
        std::fs::write(&path, "1\n00:00:00,000 --> 00:00:02,000\nhello\n").expect("write srt");
        let platform = Arc::new(FakePlatform::new());
        let config = crate::jobs::JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("python3"),
        )
        .with_capture(platform)
        .without_worker();
        let host = crate::jobs::JobHost::open_hermetic(config).expect("hermetic host");

        let state = host
            .invoke(
                "speech_bar_import_srt_file",
                json!({ "path": path.to_string_lossy() }),
            )
            .expect("import file");
        assert_eq!(state["session_active"], true);
        assert_eq!(state["cue_count"], 1);
        assert_eq!(state["current"], "hello");
    }

    #[test]
    fn the_open_document_id_must_be_a_uuid_v7() {
        // No document is a valid handoff.
        assert_eq!(mount_document_id(None).expect("no id"), None);
        let id = new_id();
        assert_eq!(
            mount_document_id(Some(id.to_string())).expect("v7 id"),
            Some(id)
        );
        // A hand-written id, an uppercase id and a v4 id are all refused
        // before the window is built.
        for bad in [
            "doc-123".to_owned(),
            new_id().to_string().to_uppercase(),
            "01890000-0000-4000-8000-000000000000".to_owned(),
        ] {
            let error = mount_document_id(Some(bad.clone())).expect_err(&format!("reject {bad}"));
            assert_eq!(error.code, ErrorCode::InvalidArgument);
            assert_eq!(error.message_key.as_str(), "command.invalid_arguments");
        }
    }

    #[test]
    fn a_bar_command_without_a_window_is_refused() {
        let refused = window_presence_fail(false).expect("refuse");
        assert_eq!(refused["ok"], false);
        assert_eq!(refused["error"]["message_key"], "speech_bar.window_missing");
        assert!(window_presence_fail(true).is_none());
    }

    #[test]
    fn the_mount_handoff_is_taken_once_and_cleared_on_close() {
        let state = BarState::default();
        assert_eq!(state.take_mount(), None);
        let id = new_id();
        state.queue_mount(id.clone());
        assert_eq!(state.take_mount(), Some(id.clone()));
        assert_eq!(state.take_mount(), None, "a mount is handed over once");

        // Closing the window drops an unconsumed handoff with the session, so
        // the next open starts from the loader.
        state.queue_mount(id);
        state.clear();
        assert_eq!(state.take_mount(), None);
    }

    #[test]
    fn read_srt_file_rejects_wrong_type_encoding_and_oversize() {
        let root = tempfile::tempdir().expect("data root");
        let text = root.path().join("movie.vtt");
        std::fs::write(&text, "WEBVTT").expect("write");
        assert_eq!(
            read_srt_file(&text.to_string_lossy())
                .expect_err("reject wrong type")
                .message_key
                .as_str(),
            "error.srt_file_type"
        );

        let bad = root.path().join("bad.srt");
        std::fs::write(&bad, [0xff, 0xfe, 0x00]).expect("write");
        assert_eq!(
            read_srt_file(&bad.to_string_lossy())
                .expect_err("reject encoding")
                .message_key
                .as_str(),
            "error.srt_file_encoding"
        );

        let huge = root.path().join("huge.srt");
        let file = std::fs::File::create(&huge).expect("create");
        file.set_len(SRT_MAX_BYTES + 1).expect("extend");
        assert_eq!(
            read_srt_file(&huge.to_string_lossy())
                .expect_err("reject oversize")
                .message_key
                .as_str(),
            "error.srt_file_too_large"
        );
    }

    #[test]
    fn restores_a_persisted_position_and_defaults_to_bottom_center() {
        let origin = (0.0, 0.0);
        let display = (1440.0, 900.0);
        let width = 720.0;
        let height = 96.0;

        // A normalized top-left maps back to the display's top-left.
        let (x, y) = bar_position_from_frame(Some(BarPosition { x: 0.0, y: 0.0 }), origin, display, width, height);
        assert_eq!((x, y), (0.0, 0.0));
        // A normalized bottom-right maps to the bottom-right of the slack.
        let (x, y) = bar_position_from_frame(Some(BarPosition { x: 1.0, y: 1.0 }), origin, display, width, height);
        assert_eq!((x, y), (720.0, 804.0));
        // No position falls back to bottom-center.
        let (x, y) = bar_position_from_frame(None, origin, display, width, height);
        assert_eq!((x, y), (360.0, 804.0));
        // A display at a negative origin still restores onto the visible area.
        let (x, y) = bar_position_from_frame(Some(BarPosition { x: 0.0, y: 0.0 }), (-1920.0, 0.0), display, width, height);
        assert_eq!((x, y), (-1920.0, 0.0));
    }

    #[test]
    fn normalizes_a_moved_bar_back_to_workspace_coordinates() {
        let origin = (0.0, 0.0);
        let display = (1440.0, 900.0);
        let bar = (720.0, 96.0);
        let got = normalize_bar_position((0.0, 0.0), origin, display, bar).expect("maps");
        assert_eq!(got, (0.0, 0.0));
        let got = normalize_bar_position((720.0, 804.0), origin, display, bar).expect("maps");
        assert_eq!(got, (1.0, 1.0));
        // A bar larger than the display cannot be normalized.
        assert!(normalize_bar_position((0.0, 0.0), origin, (700.0, 80.0), bar).is_none());
    }

    #[test]
    fn region_picker_frame_spans_the_display_union() {
        fn display(x: i32, y: i32, width: u32, height: u32) -> Display {
            Display {
                id: transly_capture::DisplayId(0),
                bounds: Rect::new(x, y, width, height),
                scale: 1.0,
                primary: false,
            }
        }
        // A monitor left of the primary and one right of it.
        let displays = vec![
            display(-1920, 0, 1920, 1080),
            display(0, 0, 1920, 1080),
        ];
        assert_eq!(region_picker_url(&displays, true).unwrap(), "index.html?capture=screenshot");
        assert_eq!(region_picker_url(&displays, false).unwrap(), "index.html");
        let (width, height, x, y) = region_picker_frame(&displays);
        assert_eq!((width, height, x, y), (3840.0, 1080.0, -1920.0, 0.0));
        // No displays falls back to a fixed frame.
        let (width, height, x, y) = region_picker_frame(&[]);
        assert_eq!((width, height, x, y), (1440.0, 900.0, 0.0, 0.0));
    }

    #[test]
    fn screenshot_without_a_display_is_unavailable_before_opening_the_picker() {
        let error = region_picker_url(&[], true).expect_err("no screenshot provider");
        assert_eq!(error.message_key.as_str(), "capture.unsupported");
        assert_eq!(region_picker_url(&[], false).unwrap(), "index.html");
    }

    #[test]
    fn a_stillness_pause_resumes_when_the_frame_moves() {
        let mut session = BarSession::new(vec![cue(1, 0, 2000, "你好世界")]);
        session.clock.play();
        assert!(session.clock.playing);
        session.pause_for_stillness();
        assert!(!session.clock.playing);
        assert!(session.stillness_paused);
        session.resume_after_stillness();
        assert!(session.clock.playing);
        assert!(!session.stillness_paused);
    }

    #[test]
    fn frame_hash_is_deterministic_and_content_sensitive() {
        assert_eq!(hash_frame(b"same frame"), hash_frame(b"same frame"));
        assert_ne!(hash_frame(b"frame a"), hash_frame(b"frame b"));
        assert_ne!(hash_frame(b""), hash_frame(b"\0"));
    }

    #[test]
    fn speech_bar_capability_grants_exactly_drag_and_listen() {
        // The bar drags its own window (`data-tauri-drag-region`) and listens
        // for the `moved` event to persist its resting position. Resize is
        // driven by the WebView through the app's own `speech_bar_resize_drag`
        // command, which needs no core permission, so the native
        // `start-resize-dragging` grant (NotSupported on macOS) is gone.
        // Without a matching capability those two IPC calls are denied at
        // runtime, so a test pins the exact permission set and rejects an
        // over-grant.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let text =
            std::fs::read_to_string(dir.join("speech-bar.json")).expect("speech-bar capability");
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid capability json");
        assert_eq!(value["windows"], json!(["speech-bar"]));
        let permissions: Vec<&str> = value["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .map(|permission| permission.as_str().expect("string permission"))
            .collect();
        assert!(
            permissions.contains(&"core:window:allow-start-dragging"),
            "missing drag permission: {permissions:?}"
        );
        assert!(
            permissions.contains(&"core:event:allow-listen"),
            "missing moved-listener permission: {permissions:?}"
        );
        assert!(
            !permissions.contains(&"core:window:allow-start-resize-dragging"),
            "start-resize-dragging is NotSupported on macOS and must not be granted: {permissions:?}"
        );
        assert_eq!(permissions.len(), 2, "unexpected over-grant: {permissions:?}");
    }

    #[test]
    fn the_bar_window_stays_capturable() {
        // #78: the bar shows the user's subtitles, so a desktop screenshot or
        // `PrintWindow` must include it. Content protection made both platforms
        // paint a black rectangle instead, which is why a person could not
        // report what the bar looked like. The floating ball keeps its own
        // exclusion (`desktop_windows::floating_ball_spec`).
        assert!(!speech_bar_spec().content_protected);
    }

    #[test]
    fn the_bar_spec_keeps_the_section_22_bounds() {
        // The builder and `speech_bar_resize` clamp against these, so a drift
        // here would let one path size the window outside the documented range.
        let spec = speech_bar_spec();
        assert_eq!(spec.min_width, 360);
        assert_eq!(spec.max_width, 1200);
        assert_eq!(spec.min_height, 96);
        assert_eq!(spec.max_height, 320);
        assert_eq!(spec.default_height, 96);
    }

    #[test]
    fn resize_drag_grows_from_the_gripped_edge_and_keeps_the_far_edge_anchored() {
        let frame = (100.0, 200.0, 720.0, 96.0);

        // Right and bottom edges grow away from the anchored left/top.
        assert_eq!(resized_frame("e", frame, 30.0, 0.0), (100.0, 200.0, 750.0, 96.0));
        assert_eq!(resized_frame("s", frame, 0.0, 40.0), (100.0, 200.0, 720.0, 136.0));
        assert_eq!(resized_frame("se", frame, 50.0, 60.0), (100.0, 200.0, 770.0, 156.0));

        // Left and top edges move the top-left so the right/bottom edge stays put.
        assert_eq!(resized_frame("w", frame, -30.0, 0.0), (70.0, 200.0, 750.0, 96.0));
        assert_eq!(resized_frame("n", frame, 0.0, -40.0), (100.0, 160.0, 720.0, 136.0));
        assert_eq!(resized_frame("nw", frame, -50.0, -60.0), (50.0, 140.0, 770.0, 156.0));

        // Corners combine both axes.
        assert_eq!(resized_frame("ne", frame, 30.0, -40.0), (100.0, 160.0, 750.0, 136.0));
        assert_eq!(resized_frame("sw", frame, -30.0, 40.0), (70.0, 200.0, 750.0, 136.0));

        // An unknown edge is a no-op.
        assert_eq!(resized_frame("?", frame, 5.0, 5.0), frame);
    }

    #[test]
    fn resize_drag_clamps_to_the_section_22_bounds_with_the_far_edge_anchored() {
        let spec = speech_bar_spec();
        let frame = (100.0, 200.0, 720.0, 96.0);

        // Right edge beyond 1200 clamps with the left edge anchored.
        let (x, _y, w, h) = resized_frame("e", frame, 10_000.0, 0.0);
        assert_eq!((w, x, h), (spec.max_width as f64, 100.0, 96.0));

        // Left edge below 360 clamps with the right edge anchored.
        let (x, _y, w, _h) = resized_frame("w", frame, 10_000.0, 0.0);
        assert_eq!((w, x), (spec.min_width as f64, 100.0 + 720.0 - 360.0));

        // Top edge above 320 clamps with the bottom edge anchored.
        let (_x, y, _w, h) = resized_frame("n", frame, 0.0, -10_000.0);
        assert_eq!((h, y), (spec.max_height as f64, 200.0 + 96.0 - 320.0));

        // Bottom edge dragged above 96 clamps with the top edge anchored.
        let (_x, y, _w, h) = resized_frame("s", frame, 0.0, -10_000.0);
        assert_eq!((h, y), (spec.min_height as f64, 200.0));
    }

    #[test]
    fn save_position_writes_height_only_for_a_vertical_resize() {
        // A window drag (no marker) leaves the stored height alone while the
        // normalized position and the live width still persist.
        let (position, width, height) = persisted_geometry(None, (0.3, 0.4), (720.0, 210.0));
        assert_eq!(position, BarPosition { x: 0.3, y: 0.4 });
        assert_eq!(width, 720);
        assert_eq!(height, None);

        // A width-only resize carries a side edge: same contract, no height.
        let (position, width, height) = persisted_geometry(Some("e"), (0.3, 0.4), (900.0, 210.0));
        assert_eq!(position, BarPosition { x: 0.3, y: 0.4 });
        assert_eq!(width, 900);
        assert_eq!(height, None);
        assert_eq!(persisted_geometry(Some("w"), (0.0, 0.0), (720.0, 210.0)).2, None);

        // Every vertical edge (a north/south component) persists the live
        // height, rounded, with the position and width still written.
        for edge in ["n", "s", "ne", "nw", "se", "sw"] {
            let (position, width, height) = persisted_geometry(Some(edge), (0.5, 0.5), (720.0, 210.6));
            assert_eq!(position, BarPosition { x: 0.5, y: 0.5 });
            assert_eq!(width, 720);
            assert_eq!(height, Some(211), "edge {edge} must persist the height");
        }

        // Both size axes clamp to the §22 band.
        assert_eq!(persisted_geometry(Some("s"), (0.5, 0.5), (5000.0, 40.0)).1, 1200);
        assert_eq!(persisted_geometry(Some("s"), (0.5, 0.5), (720.0, 40.0)).2, Some(96));
        assert_eq!(persisted_geometry(Some("s"), (0.5, 0.5), (720.0, 400.0)).2, Some(320));
    }
}
