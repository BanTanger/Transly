//! Host memory facts used by hardware admission.
//!
//! macOS reads `sysctl hw.memsize` for physical RAM and `vm_stat` for the pages
//! the kernel currently considers reclaimable. Both are real measurements; no
//! value is inferred from the OS name. Other platforms report `None` and a
//! diagnostic until a measured implementation exists, rather than filling in
//! invented numbers.

use crate::hardware::process::ProcessRunner;
use std::path::Path;
use std::time::Duration;

/// Facts collected from the host. `None` means "not measured", never zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFacts {
    pub os: String,
    pub arch: String,
    pub physical_ram_bytes: Option<u64>,
    pub available_ram_bytes: Option<u64>,
    pub cpu_features: Vec<String>,
    pub diagnostics: Vec<String>,
}

/// Injection point so snapshot tests can fix host numbers.
pub trait HostInspector: Send + Sync {
    fn inspect(&self) -> HostFacts;
}

/// Host inspection through the same bounded command runner used for probing.
#[derive(Clone, Copy)]
pub struct SystemHost<'a> {
    runner: &'a dyn ProcessRunner,
    deadline: Duration,
}

impl<'a> SystemHost<'a> {
    pub fn new(runner: &'a dyn ProcessRunner) -> Self {
        Self {
            runner,
            deadline: Duration::from_secs(5),
        }
    }

    pub fn with_deadline(runner: &'a dyn ProcessRunner, deadline: Duration) -> Self {
        Self { runner, deadline }
    }
}

impl HostInspector for SystemHost<'_> {
    fn inspect(&self) -> HostFacts {
        let mut facts = HostFacts {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            physical_ram_bytes: None,
            available_ram_bytes: None,
            cpu_features: Vec::new(),
            diagnostics: Vec::new(),
        };
        platform_facts(self.runner, self.deadline, &mut facts);
        facts.cpu_features.sort();
        facts.cpu_features.dedup();
        facts
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn run(
    runner: &dyn ProcessRunner,
    program: &str,
    args: &[&str],
    deadline: Duration,
) -> Option<String> {
    match runner.run(Path::new(program), args, deadline) {
        Ok(output) if !output.timed_out && output.status == Some(0) => Some(output.stdout),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn platform_facts(runner: &dyn ProcessRunner, deadline: Duration, facts: &mut HostFacts) {
    match run(runner, "sysctl", &["-n", "hw.memsize"], deadline)
        .and_then(|raw| parse_sysctl_u64(&raw))
    {
        Some(bytes) => facts.physical_ram_bytes = Some(bytes),
        None => facts
            .diagnostics
            .push("sysctl hw.memsize unavailable".to_owned()),
    }

    match run(runner, "vm_stat", &[], deadline)
        .and_then(|raw| parse_vm_stat(&raw))
    {
        Some(stats) => facts.available_ram_bytes = Some(stats.available_bytes()),
        None => facts
            .diagnostics
            .push("vm_stat unavailable".to_owned()),
    }

    for key in ["machdep.cpu.features", "machdep.cpu.leaf7_features"] {
        if let Some(raw) = run(runner, "sysctl", &["-n", key], deadline) {
            for token in raw.split_whitespace() {
                let token = token.trim().to_ascii_uppercase();
                if !token.is_empty() && !facts.cpu_features.contains(&token) {
                    facts.cpu_features.push(token);
                }
            }
        }
    }
    if let Some(raw) = run(runner, "sysctl", &["-n", "hw.optional.avx2_0"], deadline) {
        if raw.trim() == "1" && !facts.cpu_features.iter().any(|feature| feature == "AVX2") {
            facts.cpu_features.push("AVX2".to_owned());
        }
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn platform_facts(_runner: &dyn ProcessRunner, _deadline: Duration, facts: &mut HostFacts) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    // SAFETY: `MEMORYSTATUSEX` is a plain C struct filled by the API, and the
    // length field is its own size.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: the pointer is valid for writes of `dwLength` bytes.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        facts
            .diagnostics
            .push("GlobalMemoryStatusEx unavailable".to_owned());
        return;
    }
    facts.physical_ram_bytes = Some(status.ullTotalPhys);
    facts.available_ram_bytes = Some(status.ullAvailPhys);
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_facts(_runner: &dyn ProcessRunner, _deadline: Duration, facts: &mut HostFacts) {
    facts.diagnostics.push(
        "host memory probe is not implemented for this platform in this build; values stay unset"
            .to_owned(),
    );
}

/// `sysctl -n` output: a single decimal number, possibly with trailing text.
pub fn parse_sysctl_u64(raw: &str) -> Option<u64> {
    raw.split_whitespace().next()?.parse::<u64>().ok()
}

/// Reclaimable page counts reported by `vm_stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmStatSnapshot {
    pub page_size_bytes: u64,
    pub pages_free: u64,
    pub pages_inactive: u64,
    pub pages_speculative: u64,
}

impl VmStatSnapshot {
    /// Free + inactive + speculative pages, the readily reclaimable pool. This
    /// is a measured proxy for `os_proc_available_memory`, which needs Apple
    /// APIs outside this crate's `forbid(unsafe_code)`.
    pub fn available_bytes(&self) -> u64 {
        self.pages_free
            .saturating_add(self.pages_inactive)
            .saturating_add(self.pages_speculative)
            .saturating_mul(self.page_size_bytes)
    }
}

pub fn parse_vm_stat(raw: &str) -> Option<VmStatSnapshot> {
    let mut page_size_bytes = None;
    for line in raw.lines() {
        if let Some(index) = line.find("page size of ") {
            page_size_bytes = line[index + "page size of ".len()..]
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok());
            break;
        }
    }
    let page_size_bytes = page_size_bytes?;

    let mut pages_free = None;
    let mut pages_inactive = None;
    let mut pages_speculative = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Pages free:") {
            pages_free = parse_pages(rest);
        } else if let Some(rest) = trimmed.strip_prefix("Pages inactive:") {
            pages_inactive = parse_pages(rest);
        } else if let Some(rest) = trimmed.strip_prefix("Pages speculative:") {
            pages_speculative = parse_pages(rest);
        }
    }

    Some(VmStatSnapshot {
        page_size_bytes,
        pages_free: pages_free?,
        pages_inactive: pages_inactive?,
        pages_speculative: pages_speculative?,
    })
}

fn parse_pages(raw: &str) -> Option<u64> {
    raw.split_whitespace()
        .next()?
        .trim_end_matches('.')
        .parse::<u64>()
        .ok()
}
