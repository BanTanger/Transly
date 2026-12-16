//! One engine process: stdio pipes, a dedicated stdout reader thread and a
//! stderr classifier. No raw stderr text is ever stored.

use crate::containment::{self, ChildContainment};
use crate::engine::frame::{decode_frame, read_frame, FrameError, IncomingFrame};
use crate::engine::{EngineError, EngineFailure, EngineLaunch};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const STDERR_LINE_MAX: usize = 8 * 1024;

/// Directories a GUI app's launchd PATH leaves out but the engine needs.
///
/// Video and OCR stages shell out to the system ``ffprobe``/``ffmpeg``; a
/// packaged app starts with ``/usr/bin:/bin:/usr/sbin:/sbin``, so a Homebrew
/// install is invisible and every media stage would pause on a missing
/// dependency. These are prepended, never used to replace the inherited PATH.
#[cfg(target_os = "macos")]
const ENGINE_PATH_PREFIXES: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
#[cfg(not(target_os = "macos"))]
const ENGINE_PATH_PREFIXES: &[&str] = &[];

/// Prepend the tool directories once, keeping the inherited PATH order after them.
fn engine_search_path(current: Option<&std::ffi::OsStr>) -> std::ffi::OsString {
    let mut directories: Vec<std::path::PathBuf> =
        ENGINE_PATH_PREFIXES.iter().map(std::path::PathBuf::from).collect();
    if let Some(value) = current {
        for directory in std::env::split_paths(value) {
            if !directories.contains(&directory) {
                directories.push(directory);
            }
        }
    }
    std::env::join_paths(directories).unwrap_or_else(|_| std::ffi::OsString::new())
}

pub(crate) enum TransportEvent {
    Frame(IncomingFrame),
    Ended(EngineFailure),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub lines: u64,
    pub unclassified: u64,
    pub by_class: BTreeMap<String, u64>,
}

#[derive(Default)]
pub(crate) struct DiagnosticsSink {
    lines: AtomicU64,
    unclassified: AtomicU64,
    by_class: Mutex<BTreeMap<String, u64>>,
}

impl DiagnosticsSink {
    fn record(&self, class: Option<&str>) {
        self.lines.fetch_add(1, Ordering::Relaxed);
        match class {
            Some(class) => {
                let mut by_class = self.by_class.lock().unwrap_or_else(|poison| poison.into_inner());
                *by_class.entry(class.to_owned()).or_insert(0) += 1;
            }
            None => {
                self.unclassified.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn snapshot(&self) -> Diagnostics {
        Diagnostics {
            lines: self.lines.load(Ordering::Relaxed),
            unclassified: self.unclassified.load(Ordering::Relaxed),
            by_class: self
                .by_class
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone(),
        }
    }
}

/// Parse the only stderr grammar Rust accepts: `transly-engine <level> <class>`.
pub(crate) fn classify(stderr_line: &str) -> Option<String> {
    let rest = stderr_line.strip_prefix("transly-engine ")?;
    let mut parts = rest.split_whitespace();
    let level = parts.next()?;
    if !matches!(level, "info" | "warn" | "error") {
        return None;
    }
    let class = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if class.is_empty()
        || class.len() > 32
        || !class
            .chars()
            .all(|character| character.is_ascii_lowercase() || character == '_')
    {
        return None;
    }
    Some(class.to_owned())
}

pub(crate) struct Transport {
    stdin: Mutex<Option<ChildStdin>>,
    guard: Mutex<ChildContainment>,
    diagnostics: Arc<DiagnosticsSink>,
}

impl Transport {
    pub(crate) fn spawn(
        launch: &EngineLaunch,
        session: &str,
    ) -> Result<(Self, mpsc::Receiver<TransportEvent>), EngineError> {
        let mut command = Command::new(launch.executable());
        command.args(launch.arguments());
        if let Some(cwd) = launch.working_directory() {
            command.current_dir(cwd);
        }
        for (key, value) in launch.environment() {
            command.env(key, value);
        }
        command.env("PATH", engine_search_path(std::env::var_os("PATH").as_deref()));
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // The Windows Job object must exist before CreateProcess; Unix only
        // needs the process-group flag applied to the command.
        let prepared = containment::prepare()
            .map_err(|error| EngineError::Containment(error.to_string()))?;
        containment::configure(&mut command);

        let mut child = command.spawn().map_err(EngineError::Spawn)?;
        let (stdin, stdout, stderr) = match (child.stdin.take(), child.stdout.take(), child.stderr.take())
        {
            (stdin, Some(stdout), Some(stderr)) => (stdin, stdout, stderr),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(EngineError::InvalidFrame("engine stdio is missing"));
            }
        };
        let guard = prepared
            .adopt(child, session)
            .map_err(|error| EngineError::Containment(error.to_string()))?;

        let diagnostics = Arc::new(DiagnosticsSink::default());
        let (events_tx, events_rx) = mpsc::channel();

        let reader_tx = events_tx.clone();
        thread::Builder::new()
            .name("transly-engine-stdout".to_owned())
            .spawn(move || read_stdout(stdout, reader_tx))
            .map_err(|error| EngineError::Spawn(error))?;

        let sink = Arc::clone(&diagnostics);
        thread::Builder::new()
            .name("transly-engine-stderr".to_owned())
            .spawn(move || read_stderr(stderr, sink))
            .map_err(|error| EngineError::Spawn(error))?;

        Ok((
            Transport {
                stdin: Mutex::new(stdin),
                guard: Mutex::new(guard),
                diagnostics,
            },
            events_rx,
        ))
    }

    pub(crate) fn send(&self, bytes: &[u8]) -> Result<(), EngineError> {
        let mut input = self.stdin.lock().unwrap_or_else(|poison| poison.into_inner());
        let stdin = input.as_mut().ok_or(EngineError::Stopped)?;
        stdin.write_all(bytes).map_err(EngineError::Io)?;
        stdin.flush().map_err(EngineError::Io)
    }

    pub(crate) fn close_stdin(&self) {
        if let Ok(mut stdin) = self.stdin.try_lock() {
            stdin.take();
        }
    }

    pub(crate) fn diagnostics(&self) -> Diagnostics {
        self.diagnostics.snapshot()
    }

    pub(crate) fn pid(&self) -> u32 {
        self.guard.lock().unwrap_or_else(|poison| poison.into_inner()).identity().pid
    }

    pub(crate) fn shutdown(
        &self,
        frame: Option<Vec<u8>>,
        deadline: Instant,
        reap_grace: Duration,
    ) -> Option<ExitStatus> {
        let mut guard = self.guard.lock().unwrap_or_else(|poison| poison.into_inner());
        // A wedged engine may have filled the pipe. Never wait for a writer
        // or for room in stdin on the thread that must kill the group.
        if let Ok(mut input) = self.stdin.try_lock() {
            if let (Some(mut stdin), Some(bytes)) = (input.take(), frame) {
                let _ = thread::Builder::new()
                    .name("transly-engine-shutdown".to_owned())
                    .spawn(move || {
                        let _ = stdin.write_all(&bytes);
                    });
            }
        }
        loop {
            if let Some(status) = guard.try_wait() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        guard.terminate(reap_grace);
        guard.try_wait()
    }

    pub(crate) fn terminate(&self, grace: Duration) {
        self.guard.lock().unwrap_or_else(|poison| poison.into_inner()).terminate(grace);
    }
}

fn read_stdout(stdout: std::process::ChildStdout, events: mpsc::Sender<TransportEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_frame(&mut reader) {
            Ok(Some(line)) => match decode_frame(&line) {
                Ok(frame) => {
                    if events.send(TransportEvent::Frame(frame)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    let _ = events.send(TransportEvent::Ended(frame_failure(&error)));
                    return;
                }
            },
            Ok(None) => {
                let _ = events.send(TransportEvent::Ended(EngineFailure::IpcEof));
                return;
            }
            Err(error) => {
                let _ = events.send(TransportEvent::Ended(frame_failure(&error)));
                return;
            }
        }
    }
}

fn frame_failure(error: &FrameError) -> EngineFailure {
    match error {
        FrameError::TooLarge => EngineFailure::FrameTooLarge,
        FrameError::Truncated | FrameError::Io => EngineFailure::IpcEof,
        FrameError::Validation("PROTOCOL_MISMATCH") => {
            EngineFailure::Protocol("protocol mismatch")
        }
        other => EngineFailure::Protocol(other.detail()),
    }
}

fn read_stderr(stderr: std::process::ChildStderr, sink: Arc<DiagnosticsSink>) {
    let mut reader = BufReader::new(stderr);
    loop {
        match read_capped_line(&mut reader, STDERR_LINE_MAX) {
            Ok(None) => return,
            Ok(Some(line)) => {
                let class = classify(&line);
                sink.record(class.as_deref());
            }
            Err(_) => return,
        }
    }
}

/// Read one line without letting a diagnostic line exceed a fixed budget.
fn read_capped_line<R: BufRead>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<Option<String>> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut over_limit = false;
    loop {
        let (take, has_newline) = {
            let chunk = reader.fill_buf()?;
            if chunk.is_empty() {
                return if bytes.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
                };
            }
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let take = newline.unwrap_or(chunk.len());
            if bytes.len() + take <= limit {
                bytes.extend_from_slice(&chunk[..take]);
            } else {
                over_limit = true;
            }
            (take, newline.is_some())
        };
        reader.consume(if has_newline { take + 1 } else { take });
        if has_newline {
            if over_limit {
                return Ok(Some(String::new()));
            }
            return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn engine_search_path_keeps_homebrew_tools_visible() {
        let path = engine_search_path(Some(OsStr::new("/usr/bin:/bin")));
        let directories: Vec<_> = std::env::split_paths(&path).collect();
        if cfg!(target_os = "macos") {
            assert_eq!(directories[0], std::path::PathBuf::from("/opt/homebrew/bin"));
            assert!(directories.contains(&std::path::PathBuf::from("/usr/local/bin")));
        }
        assert!(directories.contains(&std::path::PathBuf::from("/usr/bin")));
        assert!(directories.contains(&std::path::PathBuf::from("/bin")));
    }

    #[test]
    fn engine_search_path_does_not_duplicate_an_existing_prefix() {
        let path = engine_search_path(Some(OsStr::new("/opt/homebrew/bin:/usr/bin")));
        let directories: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(
            directories
                .iter()
                .filter(|entry| entry.to_str() == Some("/opt/homebrew/bin"))
                .count(),
            1
        );
    }
}
