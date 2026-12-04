//! Bounded, classification-only local runtime diagnostics.
//!
//! Raw llama-server stderr never reaches the app: the guard classifies each line
//! and forwards a fixed class name, and the supervisor counts classes. A class
//! is one of a closed allowlist, so a model log cannot smuggle paths, prompts or
//! tokens into a persisted record.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use serde::Deserialize;

/// Counters for one local runtime generation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeDiagnostics {
    /// Stderr lines or metadata lines observed.
    pub lines: u64,
    /// Lines that matched no known class.
    pub unclassified_lines: u64,
    /// How often each class was seen.
    pub classes: BTreeMap<&'static str, u64>,
    /// Set when an allocation or device-budget failure was seen.
    pub out_of_memory: bool,
    /// Set when the model or its GGUF could not be loaded.
    pub model_load_failed: bool,
    /// Set when the chat template was missing or unusable.
    pub template_failed: bool,
    /// Exit code of the guard or of direct llama-server, once reaped.
    pub exit_code: Option<i32>,
}

pub(crate) type DiagnosticsHandle = Arc<Mutex<RuntimeDiagnostics>>;

pub(crate) fn handle() -> DiagnosticsHandle {
    Arc::new(Mutex::new(RuntimeDiagnostics::default()))
}

pub(crate) fn snapshot(handle: &DiagnosticsHandle) -> RuntimeDiagnostics {
    handle
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

/// Map a raw log line to a fixed class. The line itself is never stored.
pub(crate) fn classify(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("out of memory")
        || lower.contains("failed to allocate")
        || lower.contains("cannot allocate")
        || lower.contains("not enough memory")
        || (lower.contains("memory") && (lower.contains("cuda") || lower.contains("vulkan")))
    {
        return Some("out_of_memory");
    }
    if lower.contains("error loading model")
        || lower.contains("failed to load model")
        || lower.contains("failed to load gguf")
        || lower.contains("unknown model architecture")
        || lower.contains("unsupported model")
    {
        return Some("model_load");
    }
    if lower.contains("chat template") {
        return Some("template");
    }
    None
}

fn class_from_wire(name: &str) -> Option<&'static str> {
    match name {
        "out_of_memory" => Some("out_of_memory"),
        "model_load" => Some("model_load"),
        "template" => Some("template"),
        _ => None,
    }
}

fn record(handle: &DiagnosticsHandle, class: Option<&'static str>) {
    let mut diagnostics = handle
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    diagnostics.lines += 1;
    match class {
        Some(class) => {
            *diagnostics.classes.entry(class).or_insert(0) += 1;
            match class {
                "out_of_memory" => diagnostics.out_of_memory = true,
                "model_load" => diagnostics.model_load_failed = true,
                "template" => diagnostics.template_failed = true,
                _ => {}
            }
        }
        None => diagnostics.unclassified_lines += 1,
    }
}

fn record_exit(handle: &DiagnosticsHandle, code: Option<i32>) {
    let mut diagnostics = handle
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    diagnostics.exit_code = code;
}

/// Drains a direct llama-server stderr pipe (Windows spawn) and classifies it.
pub(crate) fn spawn_llama_stderr<R: Read + Send + 'static>(
    reader: R,
    handle: DiagnosticsHandle,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = String::from_utf8_lossy(&buffer);
            record(&handle, classify(&line));
        }
    })
}

#[derive(Deserialize)]
struct MetadataLine {
    #[serde(default)]
    event: String,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    exit_code: Option<i32>,
}

/// Drains the guard's stderr metadata lines (Unix spawn).
pub(crate) fn spawn_guard_metadata<R: Read + Send + 'static>(
    reader: R,
    handle: DiagnosticsHandle,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(text) = std::str::from_utf8(&buffer) else {
                record(&handle, None);
                continue;
            };
            let Ok(metadata) = serde_json::from_str::<MetadataLine>(text.trim()) else {
                record(&handle, None);
                continue;
            };
            match metadata.event.as_str() {
                "stderr_class" => {
                    let class = metadata.class.as_deref().and_then(class_from_wire);
                    record(&handle, class);
                }
                "stopped" => record_exit(&handle, metadata.exit_code),
                _ => record(&handle, None),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_oom_and_model_failures() {
        assert_eq!(classify("ggml_backend_cuda_buffer_type_alloc_buffer: out of memory"), Some("out_of_memory"));
        assert_eq!(classify("error loading model: unknown model architecture"), Some("model_load"));
        assert_eq!(classify("main: chat template, custom chat template: hello"), Some("template"));
        assert_eq!(classify("slot released"), None);
    }

    #[test]
    fn records_metadata_without_storing_text() {
        let handle = handle();
        record(&handle, Some("out_of_memory"));
        record(&handle, None);
        let snapshot = snapshot(&handle);
        assert!(snapshot.out_of_memory);
        assert_eq!(snapshot.lines, 2);
        assert_eq!(snapshot.unclassified_lines, 1);
    }
}
