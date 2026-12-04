//! Process execution with a hard deadline.
//!
//! Hardware probing must never hang on a wedged binary. The deadline is
//! enforced by the runner: the child is killed and waited, then reported as
//! `timed_out`, so the caller can classify an unusable runtime instead of
//! blocking app start.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Result of one bounded command. `timed_out` means the deadline fired and the
/// process was killed; captured output is whatever arrived before that.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProcessError {
    #[error("failed to start process: {0}")]
    Spawn(String),
}

/// Injection point for deterministic probe tests. Production uses
/// [`SystemProcessRunner`].
pub trait ProcessRunner: Send + Sync {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        deadline: Duration,
    ) -> Result<CommandOutput, ProcessError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemProcessRunner;

impl ProcessRunner for SystemProcessRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        deadline: Duration,
    ) -> Result<CommandOutput, ProcessError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ProcessError::Spawn(format!("{}: {error}", program.display())))?;

        let mut stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| ProcessError::Spawn("stdout pipe unavailable".to_owned()))?;
        let mut stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| ProcessError::Spawn("stderr pipe unavailable".to_owned()))?;

        let stdout_thread = std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buffer);
            buffer
        });
        let stderr_thread = std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buffer);
            buffer
        });

        let deadline_at = Instant::now() + deadline;
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    let now = Instant::now();
                    if now >= deadline_at {
                        let _ = child.kill();
                        let _ = child.wait();
                        timed_out = true;
                        break None;
                    }
                    std::thread::sleep(
                        Duration::from_millis(10).min(deadline_at.saturating_duration_since(now)),
                    );
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(ProcessError::Spawn(error.to_string()));
                }
            }
        };

        let stdout = stdout_thread
            .join()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let stderr = stderr_thread
            .join()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();

        Ok(CommandOutput {
            status,
            timed_out,
            stdout,
            stderr,
        })
    }
}
