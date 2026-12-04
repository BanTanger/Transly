//! One engine process: stdio pipes, a dedicated stdout reader thread and a
//! stderr classifier. No raw stderr text is ever stored.

use crate::containment::{self, ChildContainment};
use crate::engine::frame::{decode_frame, read_frame, FrameError, IncomingFrame};
use crate::engine::{EngineError, EngineFailure, EngineLaunch};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const STDERR_LINE_MAX: usize = 8 * 1024;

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
    child: Child,
    stdin: Option<ChildStdin>,
    guard: Option<ChildContainment>,
    diagnostics: Arc<DiagnosticsSink>,
    exit: Option<ExitStatus>,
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
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        containment::configure(&mut command);

        let mut child = command.spawn().map_err(EngineError::Spawn)?;
        let guard = match ChildContainment::adopt(&mut child, session) {
            Ok(guard) => guard,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(EngineError::Containment(error.to_string()));
            }
        };

        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| EngineError::InvalidFrame("engine stdout is missing"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| EngineError::InvalidFrame("engine stderr is missing"))?;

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
                child,
                stdin,
                guard: Some(guard),
                diagnostics,
                exit: None,
            },
            events_rx,
        ))
    }

    pub(crate) fn send(&mut self, bytes: &[u8]) -> Result<(), EngineError> {
        let stdin = self.stdin.as_mut().ok_or(EngineError::Stopped)?;
        stdin.write_all(bytes).map_err(EngineError::Io)?;
        stdin.flush().map_err(EngineError::Io)
    }

    pub(crate) fn close_stdin(&mut self) {
        self.stdin = None;
    }

    pub(crate) fn diagnostics(&self) -> Diagnostics {
        self.diagnostics.snapshot()
    }

    pub(crate) fn pid(&self) -> u32 {
        self.guard
            .as_ref()
            .map(|guard| guard.identity().pid)
            .unwrap_or(self.child.id())
    }

    pub(crate) fn try_wait(&mut self) -> Option<ExitStatus> {
        if let Some(status) = self.exit {
            return Some(status);
        }
        #[cfg(unix)]
        if let Some(guard) = self.guard.as_mut() { guard.release_if_exited(); }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exit = Some(status);
                self.release_group();
                Some(status)
            }
            _ => None,
        }
    }

    /// Wait up to `grace` for an expected exit, then force the whole group down.
    pub(crate) fn shutdown(&mut self, grace: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + grace;
        loop {
            if let Some(status) = self.try_wait() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.terminate(grace);
        self.try_wait()
    }

    pub(crate) fn terminate(&mut self, grace: Duration) {
        if let Some(guard) = self.guard.as_mut() {
            guard.terminate();
        }
        let deadline = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.exit = Some(status);
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = self.child.kill();
                        if let Ok(status) = self.child.wait() {
                            self.exit = Some(status);
                        }
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
        self.release_group();
    }

    fn release_group(&mut self) {
        if let Some(guard) = self.guard.as_mut() {
            guard.release();
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        if self.exit.is_none() {
            self.terminate(Duration::from_millis(500));
        }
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
