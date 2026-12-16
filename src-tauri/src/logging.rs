//! §6 on-disk diagnostics: structured log rotation and stack-only crash
//! retention (`docs/design/20-desktop-integration.md` §6).
//!
//! The packaged app writes whitelisted metadata to `<data_root>/logs/` and
//! `<data_root>/crashes/`, rotating logs at 2 MiB with at most 5 files kept for
//! 7 days, and retaining at most 10 stack-only crash records for 30 days. The
//! allow-listed log fields are `timestamp, level, component, code, build_id,
//! session_id, job_id, generation, duration_ms, byte_count, exit_code, stage,
//! missing_component, activity_id, action, command, outcome, window,
//! target_kind, target_id, error_code, message_key, http_status`; no title, body, selection, OCR/ASR
//! intermediate text, prompt, cookie, Authorization, URL, path or raw
//! third-party exception text is ever written.
//!
//! The activity fields record the user-action chain: one click and every command
//! it ran share `activity_id`, `action` names the control, `command` names the
//! WebView command, `outcome` is the closed result, and `target_kind` plus
//! `target_id` name the canonical object a command read or changed. The values
//! are identifiers and closed enums, never user text.
//!
//! stderr (`eprintln!`) stays the developer/`tauri dev` surface. The file sink
//! is additive: it never duplicates raw stderr text, and it is inert when the
//! app data root is unavailable (the global sink simply stays unset).
//!
//! All limits are injectable so tests exercise rotation and retention with small
//! synthetic bounds without writing 2 MiB of data.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// §6 rotation/retention bounds. Production uses [`LogLimits::default`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLimits {
    /// Per-file cap for the rolling log (2 MiB).
    pub max_file_bytes: u64,
    /// Maximum log files kept before the oldest is deleted (5).
    pub max_files: usize,
    /// Log age after which a file is deleted (7 days).
    pub retention_days: u64,
    /// Maximum crash records kept before the oldest is deleted (10).
    pub crash_max_files: usize,
    /// Crash-record age after which a file is deleted (30 days).
    pub crash_retention_days: u64,
}

impl Default for LogLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 2 * 1024 * 1024,
            max_files: 5,
            retention_days: 7,
            crash_max_files: 10,
            crash_retention_days: 30,
        }
    }
}

/// One structured diagnostic entry. Only the §6 allow-listed fields exist here,
/// so nothing sensitive can reach the log by construction.
///
/// The activity fields form the user-action chain: `activity_id` correlates one
/// click with the commands it ran, `action` names the control, `command` names
/// the WebView command, `outcome` is the closed result, and `target_kind` plus
/// `target_id` name the canonical object a command read or changed. Every value
/// is a stable identifier or a closed enum; none is user text.
#[derive(Clone, Debug, Default)]
pub struct LogEvent {
    pub level: &'static str,
    pub component: &'static str,
    pub code: &'static str,
    pub job_id: Option<String>,
    pub generation: Option<u32>,
    pub duration_ms: Option<u64>,
    pub byte_count: Option<u64>,
    pub exit_code: Option<i32>,
    /// The closed `Stage` the entry is about, when it has one.
    pub stage: Option<&'static str>,
    /// The absent dependency's stable name (a module, a binary or a model id).
    /// A path, a URL or an exception sentence is never a component name, so the
    /// sink drops anything wider than an identifier.
    pub missing_component: Option<String>,
    /// One user action: a click and every command it ran share this UUID.
    pub activity_id: Option<String>,
    /// The stable control name, for example `launcher.job_error`.
    pub action: Option<String>,
    /// The registered WebView command, for example `create_text_job`.
    pub command: Option<String>,
    /// `ok`, `failed` or `cancelled`.
    pub outcome: Option<String>,
    /// The WebView window label, for example `launcher`.
    pub window: Option<String>,
    /// The canonical object a command read or changed.
    pub target_kind: Option<String>,
    /// The canonical object id. Only an id, never a path or a title.
    pub target_id: Option<String>,
    /// The classified business failure, for example `DEPENDENCY_MISSING`.
    pub error_code: Option<String>,
    pub message_key: Option<&'static str>,
    pub http_status: Option<u16>,
}

impl LogEvent {
    pub fn new(level: &'static str, component: &'static str, code: &'static str) -> Self {
        Self {
            level,
            component,
            code,
            ..Self::default()
        }
    }
}

/// The process-wide sink. Set once at startup by [`install`]; `log_event` and
/// [`record_crash`] are no-ops before install or when the data root is absent.
static DIAGNOSTICS: OnceLock<Mutex<Diagnostics>> = OnceLock::new();

/// Initialize on-disk logging and crash retention under `data_root`, then
/// install a panic hook that writes a stack-only crash record. Called once, at
/// the top of the Tauri setup hook, before any other logging or bootstrap work.
///
/// A missing `data_root` (path-resolution failure) leaves the sink unset and
/// the process keeps its stderr-only diagnostics. When the data root resolves,
/// stderr (`eprintln!`) stays the developer surface and the file sink is
/// additive, so packaged and dev runs both keep working the same way.
pub fn install(data_root: Option<&Path>, build_id: &str) {
    let Some(root) = data_root else { return };
    match Diagnostics::open(root, build_id) {
        Ok(diagnostics) => {
            let _ = DIAGNOSTICS.set(Mutex::new(diagnostics));
            install_panic_hook();
            log_event(LogEvent::new("info", "bootstrap", "diagnostics_ready"));
        }
        Err(error) => eprintln!("transly-app warn diagnostics_init_failed {error}"),
    }
}

/// Write one structured entry if the sink is installed. Never panics and never
/// blocks on a poisoned/held lock beyond a short window; logging is best-effort.
pub fn log_event(event: LogEvent) {
    if let Some(sink) = DIAGNOSTICS.get() {
        if let Ok(mut diagnostics) = sink.lock() {
            let _ = diagnostics.log(event);
        }
    }
}

/// Record a stack-only crash entry if the sink is installed. Used by the panic
/// hook and by explicit crash classification points.
pub fn record_crash(component: &str, code: &str, addresses: &[usize]) {
    if let Some(sink) = DIAGNOSTICS.get() {
        if let Ok(mut diagnostics) = sink.lock() {
            let _ = diagnostics.record_crash(component, code, addresses);
        }
    }
}

/// Owns the two §6 sinks and the identity fields every log line carries.
pub struct Diagnostics {
    logs: RollingLog,
    crashes: CrashSink,
    build_id: String,
    session_id: String,
}

impl Diagnostics {
    pub fn open(data_root: &Path, build_id: &str) -> io::Result<Self> {
        Self::open_with_limits(data_root, build_id, LogLimits::default())
    }

    /// Open with injectable bounds (tests shrink them). Creates `logs/` and
    /// `crashes/` under `data_root` and runs an initial age/count cleanup.
    pub fn open_with_limits(
        data_root: &Path,
        build_id: &str,
        limits: LogLimits,
    ) -> io::Result<Self> {
        let logs = RollingLog::open(data_root.join("logs"), limits.clone())?;
        let crashes = CrashSink::open(data_root.join("crashes"), limits)?;
        Ok(Self {
            logs,
            crashes,
            build_id: build_id.to_owned(),
            session_id: uuid::Uuid::now_v7().to_string(),
        })
    }

    pub fn log(&mut self, event: LogEvent) -> io::Result<()> {
        let mut entry = serde_json::Map::new();
        entry.insert("timestamp".to_owned(), now_secs().into());
        entry.insert("level".to_owned(), event.level.into());
        entry.insert("component".to_owned(), event.component.into());
        entry.insert("code".to_owned(), event.code.into());
        entry.insert("build_id".to_owned(), self.build_id.clone().into());
        entry.insert("session_id".to_owned(), self.session_id.clone().into());
        if let Some(job_id) = event.job_id {
            entry.insert("job_id".to_owned(), job_id.into());
        }
        if let Some(generation) = event.generation {
            entry.insert("generation".to_owned(), generation.into());
        }
        if let Some(duration_ms) = event.duration_ms {
            entry.insert("duration_ms".to_owned(), duration_ms.into());
        }
        if let Some(byte_count) = event.byte_count {
            entry.insert("byte_count".to_owned(), byte_count.into());
        }
        if let Some(exit_code) = event.exit_code {
            entry.insert("exit_code".to_owned(), exit_code.into());
        }
        if let Some(stage) = event.stage {
            entry.insert("stage".to_owned(), stage.into());
        }
        if let Some(component) = event.missing_component {
            // A component is a module, a binary or a model id. Anything wider
            // is not one, so it never reaches the file.
            if is_component_name(&component) {
                entry.insert("missing_component".to_owned(), component.into());
            }
        }
        // The activity fields are the only ones a WebView can supply. Each is a
        // closed shape or a canonical id, so a stale or hostile caller cannot
        // widen the record with user text.
        insert_identifier(&mut entry, "action", event.action.as_deref());
        insert_identifier(&mut entry, "command", event.command.as_deref());
        insert_uuid(&mut entry, "activity_id", event.activity_id.as_deref());
        insert_uuid(&mut entry, "target_id", event.target_id.as_deref());
        insert_closed(&mut entry, "outcome", event.outcome.as_deref(), &OUTCOMES);
        insert_closed(&mut entry, "window", event.window.as_deref(), &WINDOWS);
        insert_closed(
            &mut entry,
            "target_kind",
            event.target_kind.as_deref(),
            &TARGET_KINDS,
        );
        insert_error_code(&mut entry, "error_code", event.error_code.as_deref());
        insert_identifier(&mut entry, "message_key", event.message_key);
        if let Some(status @ 100..=599) = event.http_status {
            entry.insert("http_status".to_owned(), status.into());
        }
        let line = serde_json::Value::Object(entry).to_string();
        self.logs.write_line(&line)
    }

    /// Read the newest matching entries from the rotated log files.
    ///
    /// Files are scanned newest first and each line is parsed into [`LogEntry`],
    /// so an unknown or malformed field never reaches the WebView. The scan
    /// stops after `filter.limit + 1` matches or [`MAX_READ_BYTES`] read bytes,
    /// whichever comes first; `truncated` reports that a match was left behind.
    fn read_entries(&self, filter: &LogFilter) -> io::Result<LogPage> {
        let dir = &self.logs.dir;
        let limit = filter.limit.clamp(1, MAX_LIMIT);
        let mut matched: Vec<LogEntry> = Vec::new();
        let mut read_bytes = 0u64;
        let mut truncated = false;
        'files: for path in log_files(dir)? {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            read_bytes = read_bytes.saturating_add(text.len() as u64);
            // Files are chronological; read backwards so the newest matches win.
            for line in text.lines().rev() {
                let Ok(entry) = serde_json::from_str::<LogEntry>(line) else {
                    continue;
                };
                if !filter.matches(&entry) {
                    continue;
                }
                matched.push(entry);
                if matched.len() > limit {
                    // The newest `limit` entries are the ones we already pushed.
                    matched.truncate(limit);
                    truncated = true;
                    break 'files;
                }
            }
            if read_bytes >= MAX_READ_BYTES {
                truncated = true;
                break;
            }
        }
        matched.reverse();
        Ok(LogPage {
            entries: matched,
            truncated,
            log_dir: dir.display().to_string(),
        })
    }

    pub fn record_crash(&mut self, component: &str, code: &str, addresses: &[usize]) -> io::Result<()> {
        self.crashes.record(component, code, addresses, &self.build_id)
    }
}

/// Upper bound on one read. The viewer shows a bounded tail; the full files stay
/// on disk for the log-directory action.
const MAX_READ_BYTES: u64 = 512 * 1024;
const MAX_LIMIT: usize = 1000;
const OUTCOMES: [&str; 3] = ["ok", "failed", "cancelled"];
const WINDOWS: [&str; 6] = [
    "launcher",
    "preferences",
    "quick-result",
    "speech-bar",
    "speech-bar-region",
    "floating-ball",
];
const TARGET_KINDS: [&str; 7] = [
    "job", "document", "asset", "settings", "model", "profile", "update",
];

/// One whitelisted log line. Every field is optional so a line written by an
/// older build still parses; unknown fields are rejected, so a hand-edited or
/// future line cannot smuggle user text into the viewer.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

/// One read request. Both ids are optional; when both are set a line matches if
/// either id matches, so a viewer can show one Job and the action that created
/// it in one query.
#[derive(Clone, Debug)]
pub struct LogFilter {
    pub job_id: Option<String>,
    pub activity_id: Option<String>,
    pub limit: usize,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            job_id: None,
            activity_id: None,
            limit: 200,
        }
    }
}

impl LogFilter {
    fn matches(&self, entry: &LogEntry) -> bool {
        let job = self
            .job_id
            .as_ref()
            .is_some_and(|id| entry.job_id.as_ref() == Some(id));
        let activity = self
            .activity_id
            .as_ref()
            .is_some_and(|id| entry.activity_id.as_ref() == Some(id));
        match (self.job_id.is_some(), self.activity_id.is_some()) {
            (false, false) => true,
            _ => job || activity,
        }
    }
}

/// One read reply: ascending entries, whether an older match was left behind,
/// and the directory the log-directory action opens.
#[derive(Clone, Debug, serde::Serialize)]
pub struct LogPage {
    pub entries: Vec<LogEntry>,
    pub truncated: bool,
    pub log_dir: String,
}

/// The rotated log directory, or `None` before [`install`] ran.
pub fn log_dir() -> Option<std::path::PathBuf> {
    DIAGNOSTICS
        .get()
        .and_then(|sink| sink.lock().ok().map(|diagnostics| diagnostics.logs.dir.clone()))
}

/// Read the newest matching entries. An uninstalled sink returns an empty page
/// with an empty `log_dir` instead of failing the command.
pub fn read_entries(filter: &LogFilter) -> io::Result<LogPage> {
    let Some(sink) = DIAGNOSTICS.get() else {
        return Ok(LogPage {
            entries: Vec::new(),
            truncated: false,
            log_dir: String::new(),
        });
    };
    let diagnostics = sink
        .lock()
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "diagnostics lock poisoned"))?;
    diagnostics.read_entries(filter)
}

/// Rotated log files, newest first. The name is `app.<nanos>.<seq>.log`, so the
/// parsed tuple orders files even when the nanosecond widths differ.
fn log_files(dir: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let mut files: Vec<(std::path::PathBuf, u128, u64)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("log") {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let mut parts = name.split('.');
        let _prefix = parts.next();
        let nanos = parts.next().and_then(|value| value.parse().ok()).unwrap_or(0);
        let seq = parts.next().and_then(|value| value.parse().ok()).unwrap_or(0);
        files.push((path, nanos, seq));
    }
    files.sort_by(|a, b| (b.1, b.2).cmp(&(a.1, a.2)));
    Ok(files.into_iter().map(|(path, _, _)| path).collect())
}

fn insert_identifier(entry: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        if is_identifier(value) {
            entry.insert(key.to_owned(), value.into());
        }
    }
}

fn insert_uuid(entry: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        if is_uuid(value) {
            entry.insert(key.to_owned(), value.into());
        }
    }
}

fn insert_closed(
    entry: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: Option<&str>,
    allowed: &[&str],
) {
    if let Some(value) = value {
        if allowed.contains(&value) {
            entry.insert(key.to_owned(), value.into());
        }
    }
}

fn insert_error_code(entry: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        if is_error_code(value) {
            entry.insert(key.to_owned(), value.into());
        }
    }
}

/// A stable action or command name: lower case, digits, `_` and `.`.
fn is_identifier(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
}

/// A canonical UUID in hyphenated form. Activity ids are version 4 and Job,
/// Document and Asset ids are version 7; the reader only needs the shape.
pub(crate) fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A classified business code: upper case, digits and `_`.
fn is_error_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

struct ActiveFile {
    file: File,
    size: u64,
}

/// Rolling log writer. Files are named `app.<nanos>.<seq>.log`; the newest file
/// is always the one being appended to, and old files are deleted by age then
/// by oldest-first when the file count exceeds the cap.
struct RollingLog {
    dir: PathBuf,
    limits: LogLimits,
    active: Option<ActiveFile>,
    seq: u64,
}

impl RollingLog {
    fn open(dir: PathBuf, limits: LogLimits) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let mut this = Self {
            dir,
            limits,
            active: None,
            seq: 0,
        };
        this.prune()?;
        Ok(this)
    }

    fn write_line(&mut self, line: &str) -> io::Result<()> {
        let needed = line.len() as u64 + 1;
        let must_rotate = self
            .active
            .as_ref()
            .map_or(true, |active| active.size + needed > self.limits.max_file_bytes);
        if must_rotate {
            self.active = Some(self.new_file()?);
            self.prune()?;
        }
        let active = self.active.as_mut().expect("active file was just opened");
        active.file.write_all(line.as_bytes())?;
        active.file.write_all(b"\n")?;
        active.file.flush()?;
        active.size += needed;
        Ok(())
    }

    fn new_file(&mut self) -> io::Result<ActiveFile> {
        let nanos = now_nanos();
        let name = format!("app.{nanos}.{:06}.log", self.seq);
        self.seq += 1;
        let path = self.dir.join(name);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(ActiveFile { file, size })
    }

    fn prune(&mut self) -> io::Result<()> {
        let cutoff = SystemTime::now()
            .checked_sub(Duration::from_secs(self.limits.retention_days * 86400))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut entries: Vec<(PathBuf, SystemTime)> = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("log") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else { continue };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if modified < cutoff {
                let _ = fs::remove_file(&path);
                continue;
            }
            entries.push((path, modified));
        }
        // Oldest first: by age, then by name (nanosecond-prefixed names are
        // chronologically ordered, so the active file always sorts last).
        entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let excess = entries.len().saturating_sub(self.limits.max_files);
        for (path, _) in entries.into_iter().take(excess) {
            let _ = fs::remove_file(&path);
        }
        Ok(())
    }
}

/// Stack-only crash retention. Each record is a JSON document holding the
/// module build ID, thread ID, error classification and stack addresses — no
/// heap, minidump, locals, traceback arguments or core.
struct CrashSink {
    dir: PathBuf,
    limits: LogLimits,
    seq: u64,
}

impl CrashSink {
    fn open(dir: PathBuf, limits: LogLimits) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let mut this = Self {
            dir,
            limits,
            seq: 0,
        };
        this.prune()?;
        Ok(this)
    }

    fn record(
        &mut self,
        component: &str,
        code: &str,
        addresses: &[usize],
        build_id: &str,
    ) -> io::Result<()> {
        let nanos = now_nanos();
        let name = format!("crash.{nanos}.{:06}.json", self.seq);
        self.seq += 1;
        let path = self.dir.join(name);
        let document = serde_json::json!({
            "timestamp": nanos / 1_000_000,
            "build_id": build_id,
            "component": component,
            "code": code,
            "thread_id": format!("{:?}", std::thread::current().id()),
            "stack": addresses,
        });
        fs::write(&path, serde_json::to_vec(&document)?)?;
        self.prune()?;
        Ok(())
    }

    fn prune(&mut self) -> io::Result<()> {
        let cutoff = SystemTime::now()
            .checked_sub(Duration::from_secs(self.limits.crash_retention_days * 86400))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut entries: Vec<(PathBuf, SystemTime)> = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else { continue };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if modified < cutoff {
                let _ = fs::remove_file(&path);
                continue;
            }
            entries.push((path, modified));
        }
        entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let excess = entries.len().saturating_sub(self.limits.crash_max_files);
        for (path, _) in entries.into_iter().take(excess) {
            let _ = fs::remove_file(&path);
        }
        Ok(())
    }
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Preserve the default stderr message for developers.
        previous(info);
        let addresses: Vec<usize> = backtrace::Backtrace::new_unresolved()
            .frames()
            .iter()
            .map(|frame| frame.ip() as usize)
            .filter(|address| *address != 0)
            .collect();
        if let Some(sink) = DIAGNOSTICS.get() {
            if let Ok(mut diagnostics) = sink.try_lock() {
                let _ = diagnostics.record_crash("app", "panic", &addresses);
            }
        }
    }));
}

/// Whether a name is a dependency a user can install: a Python module, an
/// external binary or a model id. Only ASCII letters, digits and `._+-`, at
/// most 64 bytes. A path, a URL or an exception sentence fails this, so the log
/// cannot carry one under `missing_component`.
fn is_component_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(
        max_file_bytes: u64,
        max_files: usize,
        retention_days: u64,
        crash_max_files: usize,
        crash_retention_days: u64,
    ) -> LogLimits {
        LogLimits {
            max_file_bytes,
            max_files,
            retention_days,
            crash_max_files,
            crash_retention_days,
        }
    }

    fn open_diagnostics(root: &Path, limits: LogLimits) -> Diagnostics {
        Diagnostics::open_with_limits(root, "test-build", limits).expect("open diagnostics")
    }

    fn log_files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read logs dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".log"))
            .collect();
        names.sort();
        names
    }

    fn crash_files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read crashes dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn default_limits_match_the_section_six_contract() {
        let limits = LogLimits::default();
        assert_eq!(limits.max_file_bytes, 2 * 1024 * 1024);
        assert_eq!(limits.max_files, 5);
        assert_eq!(limits.retention_days, 7);
        assert_eq!(limits.crash_max_files, 10);
        assert_eq!(limits.crash_retention_days, 30);
    }

    #[test]
    fn rotates_when_a_line_would_exceed_the_size_cap() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut logs = RollingLog::open(root.path().join("logs"), limits(64, 5, 7, 10, 30))
            .expect("open rolling log");
        let line = "x".repeat(40); // 40 bytes + '\n' = 41; two lines exceed a 64-byte cap
        for _ in 0..10 {
            logs.write_line(&line).expect("write");
            assert!(
                logs.active.as_ref().map_or(0, |active| active.size) <= 64,
                "active file exceeds the 64-byte cap"
            );
        }
        let names = log_files(&root.path().join("logs"));
        assert!(names.len() > 1, "expected rotation to produce multiple files, got {names:?}");
        for name in &names {
            let path = root.path().join("logs").join(name);
            let size = fs::metadata(path).expect("metadata").len();
            assert!(size <= 64, "{name} exceeds the 64-byte cap: {size}");
        }
    }

    #[test]
    fn caps_the_number_of_log_files_to_the_limit() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), limits(16, 3, 7, 10, 30));
        for _ in 0..20 {
            diagnostics.log(LogEvent::new("info", "test", "cap")).expect("log");
        }
        let names = log_files(&root.path().join("logs"));
        assert_eq!(names.len(), 3, "expected exactly 3 files, got {names:?}");
    }

    #[test]
    fn deletes_logs_older_than_the_retention_window() {
        let root = tempfile::tempdir().expect("tempdir");
        let logs = root.path().join("logs");
        fs::create_dir_all(&logs).expect("create logs");
        let stale = logs.join("app.1.000000.log");
        fs::write(&stale, b"stale").expect("write stale");
        let old = SystemTime::now() - Duration::from_secs(10 * 86400);
        File::options()
            .write(true)
            .open(&stale)
            .and_then(|file| file.set_modified(old))
            .expect("set stale mtime");

        let fresh = logs.join("app.9999999999999999999.000000.log");
        fs::write(&fresh, b"fresh").expect("write fresh");

        let _ = open_diagnostics(root.path(), limits(1024, 5, 7, 10, 30));
        let names = log_files(&logs);
        assert!(!names.contains(&"app.1.000000.log".to_owned()), "stale log not deleted: {names:?}");
        assert!(names.contains(&"app.9999999999999999999.000000.log".to_owned()), "fresh log deleted");
    }

    #[test]
    fn caps_and_ages_crash_records() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), limits(1024, 5, 7, 3, 30));
        for _ in 0..8 {
            diagnostics.record_crash("test", "boom", &[0x1, 0x2, 0x3]).expect("record");
        }
        let names = crash_files(&root.path().join("crashes"));
        assert_eq!(names.len(), 3, "expected crash cap of 3, got {names:?}");

        // Age one retained record beyond the 30-day window and reopen.
        let oldest = root.path().join("crashes").join(&names[0]);
        let old = SystemTime::now() - Duration::from_secs(31 * 86400);
        File::options()
            .write(true)
            .open(&oldest)
            .and_then(|file| file.set_modified(old))
            .expect("set stale crash mtime");
        drop(diagnostics);
        let _ = open_diagnostics(root.path(), limits(1024, 5, 7, 3, 30));
        let remaining = crash_files(&root.path().join("crashes"));
        assert_eq!(remaining.len(), 2, "aged crash record not removed: {remaining:?}");
        assert!(!remaining.contains(&names[0]), "stale crash record survived cleanup");
    }

    #[test]
    fn crash_record_is_stack_only_and_whitelisted() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), LogLimits::default());
        diagnostics.record_crash("jobs", "E_PANIC", &[0xdead, 0xbeef]).expect("record");
        let names = crash_files(&root.path().join("crashes"));
        assert_eq!(names.len(), 1);
        let document: serde_json::Value = serde_json::from_slice(
            &fs::read(root.path().join("crashes").join(&names[0])).expect("read crash"),
        )
        .expect("parse crash");
        assert_eq!(document["build_id"], "test-build");
        assert_eq!(document["component"], "jobs");
        assert_eq!(document["code"], "E_PANIC");
        assert_eq!(document["stack"], serde_json::json!([0xdead, 0xbeef]));
        // No heap/minidump/locals/args fields beyond the §6 whitelist.
        for key in document.as_object().expect("object").keys() {
            assert!(
                matches!(
                    key.as_str(),
                    "timestamp" | "build_id" | "component" | "code" | "thread_id" | "stack"
                ),
                "unexpected crash-record field: {key}"
            );
        }
    }

    #[test]
    fn log_line_contains_only_whitelisted_fields() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), LogLimits::default());
        let activity = "019ba100-0000-7000-8000-000000000001".to_owned();
        let job = "019ba100-0000-7000-8000-000000000002".to_owned();
        diagnostics
            .log(LogEvent {
                level: "warn",
                component: "jobs",
                code: "JOB_CANCELLED",
                job_id: Some("job-1".to_owned()),
                generation: Some(2),
                duration_ms: Some(15),
                byte_count: Some(8),
                exit_code: Some(0),
                stage: Some("transcribe"),
                missing_component: Some("ffprobe".to_owned()),
                activity_id: Some(activity.clone()),
                action: Some("launcher.run".to_owned()),
                command: Some("create_text_job".to_owned()),
                outcome: Some("ok".to_owned()),
                window: Some("launcher".to_owned()),
                target_kind: Some("job".to_owned()),
                target_id: Some(job.clone()),
                error_code: Some("INTERNAL_ERROR".to_owned()),
                message_key: Some("error.cloud_http_status"),
                http_status: Some(502),
            })
            .expect("log");
        let names = log_files(&root.path().join("logs"));
        let raw = fs::read_to_string(root.path().join("logs").join(&names[0])).expect("read log");
        let line: serde_json::Value = serde_json::from_str(raw.trim()).expect("parse log line");
        let keys: Vec<&str> = line.as_object().expect("object").keys().map(|k| k.as_str()).collect();
        for key in keys {
            assert!(
                matches!(
                    key,
                    "timestamp"
                        | "level"
                        | "component"
                        | "code"
                        | "build_id"
                        | "session_id"
                        | "job_id"
                        | "generation"
                        | "duration_ms"
                        | "byte_count"
                        | "exit_code"
                        | "stage"
                        | "missing_component"
                        | "activity_id"
                        | "action"
                        | "command"
                        | "outcome"
                        | "window"
                        | "target_kind"
                        | "target_id"
                        | "error_code"
                        | "message_key"
                        | "http_status"
                ),
                "unexpected log field: {key}"
            );
        }
        assert_eq!(line["code"], "JOB_CANCELLED");
        assert_eq!(line["job_id"], "job-1");
        assert_eq!(line["stage"], "transcribe");
        assert_eq!(line["missing_component"], "ffprobe");
        assert_eq!(line["activity_id"], activity);
        assert_eq!(line["action"], "launcher.run");
        assert_eq!(line["command"], "create_text_job");
        assert_eq!(line["outcome"], "ok");
        assert_eq!(line["window"], "launcher");
        assert_eq!(line["target_kind"], "job");
        assert_eq!(line["target_id"], job);
        assert_eq!(line["error_code"], "INTERNAL_ERROR");
        assert_eq!(line["message_key"], "error.cloud_http_status");
        assert_eq!(line["http_status"], 502);
    }

    #[test]
    fn activity_fields_drop_anything_that_is_not_a_closed_shape() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), LogLimits::default());
        diagnostics
            .log(LogEvent {
                activity_id: Some("/Users/me/secret".to_owned()),
                action: Some("Launcher Run!".to_owned()),
                command: Some("create_text_job --path /tmp".to_owned()),
                outcome: Some("maybe".to_owned()),
                window: Some("unknown-window".to_owned()),
                target_kind: Some("secret".to_owned()),
                target_id: Some("https://example.com".to_owned()),
                error_code: Some("internal error".to_owned()),
                ..LogEvent::new("info", "ui", "command")
            })
            .expect("log");
        let names = log_files(&root.path().join("logs"));
        let raw = fs::read_to_string(root.path().join("logs").join(&names[0])).expect("read log");
        let entry: serde_json::Value = serde_json::from_str(raw.trim()).expect("parse log line");
        for key in [
            "activity_id",
            "action",
            "command",
            "outcome",
            "window",
            "target_kind",
            "target_id",
            "error_code",
        ] {
            assert!(
                entry.get(key).is_none(),
                "a non-whitelisted value reached the log under {key}: {entry}"
            );
        }
    }

    #[test]
    fn read_entries_filters_by_job_or_activity_and_reports_truncation() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), LogLimits::default());
        let job = "019ba100-0000-7000-8000-0000000000aa".to_owned();
        let activity = "019ba100-0000-7000-8000-0000000000bb".to_owned();
        for code in ["stage_started", "stage_finished", "job_failed"] {
            diagnostics
                .log(LogEvent {
                    job_id: Some(job.clone()),
                    ..LogEvent::new("info", "jobs", code)
                })
                .expect("log job entry");
        }
        diagnostics
            .log(LogEvent {
                activity_id: Some(activity.clone()),
                action: Some("launcher.run".to_owned()),
                ..LogEvent::new("info", "ui", "click")
            })
            .expect("log activity entry");
        diagnostics
            .log(LogEvent::new("info", "bootstrap", "diagnostics_ready"))
            .expect("log unrelated entry");

        let by_job = diagnostics
            .read_entries(&LogFilter {
                job_id: Some(job.clone()),
                ..LogFilter::default()
            })
            .expect("read by job");
        assert_eq!(by_job.entries.len(), 3);
        assert!(!by_job.truncated);

        let by_activity = diagnostics
            .read_entries(&LogFilter {
                activity_id: Some(activity.clone()),
                ..LogFilter::default()
            })
            .expect("read by activity");
        assert_eq!(by_activity.entries.len(), 1);
        assert_eq!(by_activity.entries[0].action.as_deref(), Some("launcher.run"));

        let both = diagnostics
            .read_entries(&LogFilter {
                job_id: Some(job),
                activity_id: Some(activity),
                ..LogFilter::default()
            })
            .expect("read by both");
        assert_eq!(both.entries.len(), 4);

        let limited = diagnostics
            .read_entries(&LogFilter {
                job_id: None,
                activity_id: None,
                limit: 2,
            })
            .expect("read recent");
        assert_eq!(limited.entries.len(), 2);
        assert!(limited.truncated);
        assert!(!limited.log_dir.is_empty());
    }

    #[test]
    fn read_entries_reads_every_rotated_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), limits(128, 20, 7, 10, 30));
        for index in 0..12 {
            let code = format!("entry_{index}");
            diagnostics
                .logs
                .write_line(&format!("{{\"level\":\"info\",\"code\":\"{code}\",\"timestamp\":{index}}}"))
                .expect("write");
        }
        let page = diagnostics
            .read_entries(&LogFilter {
                ..LogFilter::default()
            })
            .expect("read");
        assert_eq!(page.entries.len(), 12, "every rotated file is read");
        assert_eq!(page.entries[11].code.as_deref(), Some("entry_11"));
        assert_eq!(page.entries[0].code.as_deref(), Some("entry_0"));
    }

    #[test]
    fn a_path_or_url_never_reaches_the_log_as_a_component() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut diagnostics = open_diagnostics(root.path(), LogLimits::default());
        for (name, code) in [
            ("/opt/homebrew/bin/ffmpeg", "PATH_COMPONENT"),
            ("https://example.com/ffmpeg", "URL_COMPONENT"),
        ] {
            diagnostics
                .log(LogEvent {
                    missing_component: Some(name.to_owned()),
                    ..LogEvent::new("warn", "jobs", code)
                })
                .expect("log");
        }
        let names = log_files(&root.path().join("logs"));
        let raw = fs::read_to_string(root.path().join("logs").join(&names[0])).expect("read log");
        for line in raw.lines() {
            let entry: serde_json::Value = serde_json::from_str(line).expect("parse log line");
            assert!(
                entry.get("missing_component").is_none(),
                "a non-component value reached the log: {entry}"
            );
        }
    }
}
