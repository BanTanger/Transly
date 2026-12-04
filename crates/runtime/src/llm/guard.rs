//! The same-binary llama guard.
//!
//! The app spawns `<its own executable> --supervise-llama` on macOS so a setuid
//! path, a login item or a crashed parent cannot leave llama-server behind. The
//! guard:
//!
//! 1. runs before Tauri, single-instance and the database (the app calls
//!    [`is_guard_invocation`] first and [`run`] as the first branch of `main`);
//! 2. reads exactly one JSON launch descriptor from stdin and rejects anything
//!    that is not the allowlisted shape;
//! 3. spawns only the descriptor's `llama-server` with the fixed argument list,
//!    in the guard's own process group, then reports the child PID on stdout;
//! 4. keeps reading stdin as the parent-life pipe. EOF means the parent is gone,
//!    so it terminates the child (TERM, 2 s, then KILL) and only then exits.
//!
//! It accepts no command line beyond the flag itself and no arbitrary command.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStderr, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::llm::local::diagnostics;
use crate::llm::local::launch::{
    GuardDescriptor, LlamaLaunch, DESCRIPTOR_SCHEMA, MAX_DESCRIPTOR_BYTES,
};
use crate::llm::local::sys;

/// The only argument the guard accepts.
pub const GUARD_FLAG: &str = "--supervise-llama";

const DESCRIPTOR_DEADLINE: Duration = Duration::from_secs(10);
const TERM_GRACE: Duration = Duration::from_secs(2);
const KILL_GRACE: Duration = Duration::from_secs(2);

const EXIT_REJECTED: i32 = 2;
const EXIT_SPAWN_FAILED: i32 = 3;

/// True only for `argv[1..] == [GUARD_FLAG]`.
pub fn is_guard_invocation<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut arguments = args.into_iter();
    matches!(
        (arguments.next(), arguments.next()),
        (Some(flag), None) if flag.as_ref() == OsStr::new(GUARD_FLAG)
    )
}

/// Run the guard to completion. Diverges; the process exits with 0 when the
/// child was stopped, 2 for a rejected descriptor and 3 for a spawn failure.
pub fn run() -> ! {
    std::process::exit(guard_main())
}

fn guard_main() -> i32 {
    let (descriptor_receiver, eof_receiver) = watch_lifeline();
    let line = match descriptor_receiver.recv_timeout(DESCRIPTOR_DEADLINE) {
        Ok(line) => line,
        Err(_) => return EXIT_REJECTED,
    };
    if line.is_empty() || line.len() > MAX_DESCRIPTOR_BYTES {
        return reject("descriptor size");
    }
    let descriptor: GuardDescriptor = match serde_json::from_slice(&line) {
        Ok(descriptor) => descriptor,
        Err(_) => return reject("descriptor is not JSON"),
    };
    let launch = match descriptor.validate() {
        Ok(launch) => launch,
        Err(error) => return reject(error.reason()),
    };
    let mut child = match spawn(&launch) {
        Ok(child) => child,
        Err(reason) => return reject(reason),
    };
    if write_stdout(&json!({
        "schema_version": DESCRIPTOR_SCHEMA,
        "event": "started",
        "pid": child.id(),
    }))
    .is_err()
    {
        terminate(&mut child);
        return EXIT_SPAWN_FAILED;
    }
    if let Some(stderr) = child.stderr.take() {
        thread::spawn(move || drain_child_stderr(stderr));
    }

    loop {
        match eof_receiver.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                report_stopped(status.code());
                return status.code().unwrap_or(1);
            }
            Ok(None) => {}
            Err(_) => {
                terminate(&mut child);
                return EXIT_SPAWN_FAILED;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }

    // The parent is gone. Stop the child before the guard itself exits.
    let status = terminate(&mut child);
    report_stopped(status.and_then(|status| status.code()));
    0
}

fn reject(reason: &str) -> i32 {
    let _ = write_stdout(&json!({
        "schema_version": DESCRIPTOR_SCHEMA,
        "event": "rejected",
        "code": reason,
    }));
    EXIT_REJECTED
}

fn spawn(launch: &LlamaLaunch) -> Result<Child, &'static str> {
    // No containment::configure here: the child inherits the guard's process
    // group, so the app's contained group kill reaches both.
    let mut command = std::process::Command::new(&launch.executable);
    command.args(launch.arguments());
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command.spawn().map_err(|_| "llama spawn failed")
}

/// TERM, wait 2 s, then KILL. Returns the exit status when it is known.
fn terminate(child: &mut Child) -> Option<std::process::ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    sys::terminate(child.id());
    if let Some(status) = wait_bounded(child, TERM_GRACE) {
        return Some(status);
    }
    let _ = child.kill();
    wait_bounded(child, KILL_GRACE)
}

fn wait_bounded(child: &mut Child, budget: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + budget;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => return None,
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn drain_child_stderr(stderr: ChildStderr) {
    let mut reader = BufReader::new(stderr);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if let Some(class) = diagnostics::classify(&String::from_utf8_lossy(&buffer)) {
            let _ = write_stderr(&json!({
                "schema_version": DESCRIPTOR_SCHEMA,
                "event": "stderr_class",
                "class": class,
            }));
        }
    }
}

fn report_stopped(exit_code: Option<i32>) {
    let _ = write_stderr(&json!({
        "schema_version": DESCRIPTOR_SCHEMA,
        "event": "stopped",
        "exit_code": exit_code,
    }));
}

fn write_stdout(value: &serde_json::Value) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    writeln!(lock, "{value}")?;
    lock.flush()
}

fn write_stderr(value: &serde_json::Value) -> std::io::Result<()> {
    let stderr = std::io::stderr();
    let mut lock = stderr.lock();
    writeln!(lock, "{value}")?;
    lock.flush()
}

/// Reads the descriptor line, then keeps reading until EOF. EOF is the parent
/// death signal; the same pipe is used so no unrelated write end can be
/// inherited and keep it open.
fn watch_lifeline() -> (mpsc::Receiver<Vec<u8>>, mpsc::Receiver<()>) {
    let (descriptor_sender, descriptor_receiver) = mpsc::channel();
    let (eof_sender, eof_receiver) = mpsc::channel();
    thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin);
        let mut line = Vec::new();
        loop {
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if line.ends_with(b"\n") {
                        break;
                    }
                }
            }
            if line.len() > MAX_DESCRIPTOR_BYTES {
                break;
            }
        }
        let _ = descriptor_sender.send(line);
        let mut sink = [0u8; 4096];
        loop {
            match reader.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = eof_sender.send(());
    });
    (descriptor_receiver, eof_receiver)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bare_flag_is_a_guard_invocation() {
        assert!(is_guard_invocation([GUARD_FLAG]));
        assert!(!is_guard_invocation(Vec::<&str>::new()));
        assert!(!is_guard_invocation([GUARD_FLAG, "--host"]));
        assert!(!is_guard_invocation(["--other"]));
    }

    #[test]
    fn rejects_a_descriptor_with_an_extra_command() {
        let wire = json!({
            "schema_version": 1,
            "executable": "/tmp/llama-server",
            "model_path": "/tmp/model.gguf",
            "alias": "m",
            "ctx_size": 4096,
            "kv_type_k": "f16",
            "kv_type_v": "f16",
            "gpu_layers": -1,
            "api_key": "0123456789abcdef",
            "endpoint": { "unix_socket": { "path": "/tmp/llama.sock" } },
            "command": "/bin/sh",
        })
        .to_string();
        assert!(serde_json::from_str::<GuardDescriptor>(&wire).is_err());
    }

    #[test]
    fn deserializes_the_allowlisted_descriptor() {
        let wire = json!({
            "schema_version": 1,
            "executable": "/tmp/llama-server",
            "model_path": "/tmp/model.gguf",
            "alias": "m",
            "ctx_size": 4096,
            "kv_type_k": "f16",
            "kv_type_v": "f16",
            "gpu_layers": -1,
            "api_key": "0123456789abcdef",
            "endpoint": { "unix_socket": { "path": "/tmp/llama.sock" } },
        })
        .to_string();
        let descriptor: GuardDescriptor = serde_json::from_str(&wire).unwrap();
        assert_eq!(descriptor.alias, "m");
    }

    #[test]
    fn descriptor_validation_is_deterministic_for_a_missing_binary() {
        let wire = json!({
            "schema_version": 1,
            "executable": "/nonexistent/llama-server",
            "model_path": "/nonexistent/model.gguf",
            "alias": "m",
            "ctx_size": 4096,
            "kv_type_k": "f16",
            "kv_type_v": "f16",
            "gpu_layers": -1,
            "api_key": "0123456789abcdef",
            "endpoint": { "unix_socket": { "path": "/tmp/llama.sock" } },
        })
        .to_string();
        let descriptor: GuardDescriptor = serde_json::from_str(&wire).unwrap();
        assert!(descriptor.validate().is_err());
    }
}
