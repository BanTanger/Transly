//! Probe the configured `llama-server` binary itself.
//!
//! `--version` and `--list-devices` run under a 10-second deadline. Devices come
//! from what the binary printed; no backend is assumed from the OS name. This is
//! the only source of device budgets, so a missing driver shows up as a probe
//! failure instead of a fabricated device.

use crate::hardware::process::{ProcessRunner, ProcessError};
use crate::hardware::types::{BackendKind, ProbeResult};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Fixed probe deadline from `docs/design/16-model-manager.md` §6.1.
pub const PROBE_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct LlamaBinary {
    path: PathBuf,
}

impl LlamaBinary {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `resource_dir()/runtime/llama/<backend>/llama-server`, the layout frozen
    /// in `16-model-manager.md` §1.
    pub fn for_resource_dir(resource_dir: &Path, backend: &str) -> Self {
        let executable = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        Self::new(
            resource_dir
                .join("runtime")
                .join("llama")
                .join(backend)
                .join(executable),
        )
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbedDevice {
    pub backend: BackendKind,
    pub name: String,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub recommended_working_set_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlamaVersion {
    pub version: String,
    pub raw: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceListing {
    pub devices: Vec<ProbedDevice>,
    pub raw: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    #[error("probe deadline elapsed")]
    Timeout,
    #[error("probe exited with status {code:?}")]
    Exit { code: Option<i32> },
    #[error("probe failed to start: {0}")]
    Spawn(String),
    #[error("probe output was unusable: {0}")]
    Unparsable(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryProbeReport {
    pub version: Option<LlamaVersion>,
    pub devices: Vec<ProbedDevice>,
    pub status: ProbeResult,
    pub diagnostics: Vec<String>,
    pub raw_listing: String,
}

#[derive(Clone, Copy)]
pub struct LlamaProbe<'a> {
    binary: &'a LlamaBinary,
    runner: &'a dyn ProcessRunner,
    deadline: Duration,
}

impl<'a> LlamaProbe<'a> {
    pub fn new(binary: &'a LlamaBinary, runner: &'a dyn ProcessRunner) -> Self {
        Self {
            binary,
            runner,
            deadline: PROBE_DEADLINE,
        }
    }

    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn version(&self) -> Result<LlamaVersion, ProbeError> {
        let output = self
            .runner
            .run(self.binary.path(), &["--version"], self.deadline)
            .map_err(|error: ProcessError| ProbeError::Spawn(error.to_string()))?;
        if output.timed_out {
            return Err(ProbeError::Timeout);
        }
        if output.status != Some(0) {
            return Err(ProbeError::Exit {
                code: output.status,
            });
        }
        let raw = if output.stdout.trim().is_empty() {
            output.stderr
        } else {
            output.stdout
        };
        parse_version(&raw)
            .map(|version| LlamaVersion { version, raw })
            .ok_or(ProbeError::Unparsable("--version printed nothing"))
    }

    pub fn list_devices(&self) -> Result<DeviceListing, ProbeError> {
        self.list_devices_within(self.deadline)
    }

    fn list_devices_within(&self, deadline: Duration) -> Result<DeviceListing, ProbeError> {
        let output = self
            .runner
            .run(self.binary.path(), &["--list-devices"], deadline)
            .map_err(|error: ProcessError| ProbeError::Spawn(error.to_string()))?;
        if output.timed_out {
            return Err(ProbeError::Timeout);
        }
        if output.status != Some(0) {
            return Err(ProbeError::Exit {
                code: output.status,
            });
        }
        let devices = parse_device_listing(&output.stdout, &output.stderr);
        let raw = format!("{}\n{}", output.stdout, output.stderr);
        Ok(DeviceListing { devices, raw })
    }

    /// Run both probes and classify what the binary can actually do.
    pub fn probe(&self) -> BinaryProbeReport {
        let mut diagnostics = Vec::new();

        let started = std::time::Instant::now();
        let version_result = self.version();
        let remaining = self.deadline.saturating_sub(started.elapsed());
        let listing_result = if remaining.is_zero() {
            Err(ProbeError::Timeout)
        } else {
            self.list_devices_within(remaining)
        };
        let version_missing = matches!(&version_result, Err(ProbeError::Spawn(_)));
        let listing_missing = matches!(&listing_result, Err(ProbeError::Spawn(_)));

        let version = match version_result {
            Ok(version) => Some(version),
            Err(error) => {
                diagnostics.push(format!("llama --version: {error}"));
                None
            }
        };

        let listing = match listing_result {
            Ok(listing) => Some(listing),
            Err(error) => {
                diagnostics.push(format!("llama --list-devices: {error}"));
                None
            }
        };

        let status = if version_missing && listing_missing {
            ProbeResult::MissingRuntime
        } else {
            match &listing {
                Some(listing) if listing.devices.is_empty() => ProbeResult::Unsupported,
                Some(_) => ProbeResult::Available,
                None => ProbeResult::Failed,
            }
        };

        let devices = listing
            .as_ref()
            .map(|listing| listing.devices.clone())
            .unwrap_or_default();
        let raw_listing = listing
            .as_ref()
            .map(|listing| listing.raw.clone())
            .unwrap_or_default();

        BinaryProbeReport {
            version,
            devices,
            status,
            diagnostics,
            raw_listing,
        }
    }
}

/// Extracts a version token from `llama-server --version` output.
///
/// The first line that mentions `version` wins; when the binary only printed
/// initialization logs, the first non-empty line is returned verbatim rather
/// than inventing a version.
pub fn parse_version(raw: &str) -> Option<String> {
    let mut first_line: Option<&str> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        first_line = Some(first_line.unwrap_or(trimmed));
        let lower = trimmed.to_ascii_lowercase();
        if let Some(index) = lower.find("version") {
            let rest = trimmed[index + "version".len()..]
                .trim_start_matches(|ch: char| ch == ':' || ch == ' ' || ch == '=')
                .trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    first_line.map(str::to_owned)
}

/// Parses both llama.cpp listing styles plus Metal init logs. Memory is only
/// reported when the binary printed it; nothing is synthesized.
pub fn parse_device_listing(stdout: &str, stderr: &str) -> Vec<ProbedDevice> {
    let mut recommended_working_set: Option<u64> = None;
    let mut fallback_names: Vec<(BackendKind, String)> = Vec::new();

    for line in stderr.lines().chain(stdout.lines()) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();

        if lower.contains("recommendedmaxworkingsetsize") {
            if let Some(bytes) = parse_size_assignment(trimmed) {
                recommended_working_set = Some(bytes);
            }
            continue;
        }

        if lower.contains("found device:") {
            if let Some((_, name)) = trimmed.split_once("found device:") {
                let name = name.trim().trim_matches('"').to_string();
                if !name.is_empty() {
                    fallback_names.push((backend_from_module(&lower), name));
                }
            }
        }
    }

    // The stdout listing is authoritative. Some llama.cpp builds only emit
    // per-backend `Device N:` lines on stderr during initialization; those are
    // used only when stdout listed nothing, so a CUDA device is never counted
    // twice.
    let mut devices = parse_listing_lines(stdout);
    if devices.is_empty() {
        devices = parse_listing_lines(stderr);
    }

    for (backend, name) in fallback_names {
        if devices
            .iter()
            .any(|device| device.name.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        devices.push(ProbedDevice {
            backend,
            name,
            total_bytes: None,
            free_bytes: None,
            recommended_working_set_bytes: None,
        });
    }

    if let Some(bytes) = recommended_working_set {
        for device in &mut devices {
            if device.backend == BackendKind::Metal && device.recommended_working_set_bytes.is_none()
            {
                device.recommended_working_set_bytes = Some(bytes);
            }
        }
    }

    devices
}

fn parse_listing_lines(raw: &str) -> Vec<ProbedDevice> {
    raw.lines()
        .filter_map(|line| parse_device_line(line.trim()))
        .collect()
}

fn parse_device_line(line: &str) -> Option<ProbedDevice> {
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("available devices")
        || lower.starts_with("ggml_")
        || lower.starts_with("llama_")
        || lower.starts_with("load_backend")
        || lower.starts_with("warning")
        || lower.starts_with("error")
    {
        return None;
    }

    let (label, rest) = line.split_once(':')?;
    let label = label.trim();
    if !looks_like_device_label(label) {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }

    let (description, memory) = split_memory(rest);
    let name = if description.is_empty() {
        label.to_string()
    } else {
        description
    };
    let (total_bytes, free_bytes) = memory
        .as_deref()
        .map(parse_size_pair)
        .unwrap_or_default();

    let mut backend = backend_from_label(label);
    if backend == BackendKind::Unknown {
        backend = backend_from_name(&name);
    }

    Some(ProbedDevice {
        backend,
        name,
        total_bytes,
        free_bytes,
        recommended_working_set_bytes: None,
    })
}

fn looks_like_device_label(label: &str) -> bool {
    if label.is_empty() || label.len() > 32 {
        return false;
    }
    if label.eq_ignore_ascii_case("cpu") || label.to_ascii_lowercase().starts_with("device ") {
        return true;
    }
    label
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ' ')
        && label.chars().any(|ch| ch.is_ascii_digit())
}

fn split_memory(rest: &str) -> (String, Option<String>) {
    if let (Some(open), true) = (rest.rfind('('), rest.ends_with(')')) {
        let description = rest[..open].trim().to_string();
        let inner = rest[open + 1..rest.len() - 1].to_string();
        (description, Some(inner))
    } else {
        (rest.to_string(), None)
    }
}

fn parse_size_pair(inner: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut free = None;
    for clause in inner.split(',') {
        let mut value: Option<f64> = None;
        let mut unit: Option<u64> = None;
        for token in clause.split_whitespace() {
            if value.is_none() {
                if let Ok(parsed) = token.parse::<f64>() {
                    value = Some(parsed);
                }
            } else if unit.is_none() {
                unit = unit_bytes(token);
            }
        }
        let (Some(value), Some(unit)) = (value, unit) else {
            continue;
        };
        let bytes = (value * unit as f64) as u64;
        if clause.to_ascii_lowercase().contains("free") {
            free = free.or(Some(bytes));
        } else {
            total = total.or(Some(bytes));
        }
    }
    (total, free)
}

fn parse_size_assignment(line: &str) -> Option<u64> {
    let (_, rest) = line.rsplit_once('=')?;
    let mut tokens = rest.split_whitespace();
    let value = tokens.next()?.parse::<f64>().ok()?;
    let unit = unit_bytes(tokens.next()?)?;
    Some((value * unit as f64) as u64)
}

fn unit_bytes(token: &str) -> Option<u64> {
    match token.to_ascii_lowercase().as_str() {
        "kib" | "kb" => Some(1024),
        "mib" | "mb" => Some(1024 * 1024),
        "gib" | "gb" => Some(1024 * 1024 * 1024),
        _ => None,
    }
}

fn backend_from_label(label: &str) -> BackendKind {
    let upper = label.to_ascii_uppercase();
    if upper.contains("MTL") || upper.contains("METAL") {
        BackendKind::Metal
    } else if upper.contains("CUDA") {
        BackendKind::Cuda
    } else if upper.contains("VULKAN") || upper.starts_with("VK") {
        BackendKind::Vulkan
    } else if upper.contains("ROCM") || upper.contains("HSA") || upper.contains("HIP") {
        BackendKind::Rocm
    } else if upper.trim() == "CPU" {
        BackendKind::Cpu
    } else {
        BackendKind::Unknown
    }
}

fn backend_from_name(name: &str) -> BackendKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("apple") || lower.contains("m1") || lower.contains("m2") || lower.contains("m3")
        || lower.contains("m4")
    {
        BackendKind::Metal
    } else if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") {
        BackendKind::Cuda
    } else if lower.contains("amd") || lower.contains("radeon") {
        BackendKind::Rocm
    } else {
        BackendKind::Unknown
    }
}

fn backend_from_module(lower: &str) -> BackendKind {
    if lower.contains("metal") {
        BackendKind::Metal
    } else if lower.contains("vulkan") {
        BackendKind::Vulkan
    } else if lower.contains("cuda") {
        BackendKind::Cuda
    } else if lower.contains("rocm") || lower.contains("hip") {
        BackendKind::Rocm
    } else {
        BackendKind::Unknown
    }
}
