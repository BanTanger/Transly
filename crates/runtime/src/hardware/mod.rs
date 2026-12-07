//! Hardware probing from `docs/design/16-model-manager.md` §6.
//!
//! The configured `llama-server` binary is the source of truth for devices and
//! versions, executed under a 10-second deadline. macOS host RAM and reclaimable
//! memory come from `sysctl`/`vm_stat`. Snapshots are technical records that the
//! catalog later compares against `manifest.minimum_hardware`.

mod host;
mod llama;
mod process;
mod types;

pub use host::{
    parse_sysctl_u64, parse_vm_stat, HostFacts, HostInspector, SystemHost, VmStatSnapshot,
};
pub use llama::{
    parse_device_listing, parse_version, BinaryProbeReport, DeviceListing, LlamaBinary, LlamaProbe,
    LlamaVersion, ProbedDevice, ProbeError, PROBE_DEADLINE,
};
pub use process::{CommandOutput, ProcessError, ProcessRunner, SystemProcessRunner};
pub use types::{
    effective_budget_bytes, fingerprint, select_translation_tier, BackendKind, DeviceInfo,
    HardwareSnapshot, ProbeResult, TierError, TranslationTier,
};

use std::time::Duration;
use transly_core::Time;

/// Runs the binary and host probes and merges them into one snapshot.
pub struct HardwareProbe<'a> {
    binary: &'a LlamaBinary,
    runner: &'a dyn ProcessRunner,
    host: &'a dyn HostInspector,
    runtime_build: String,
    deadline: Duration,
}

impl<'a> HardwareProbe<'a> {
    pub fn new(
        binary: &'a LlamaBinary,
        runner: &'a dyn ProcessRunner,
        host: &'a dyn HostInspector,
        runtime_build: impl Into<String>,
    ) -> Self {
        Self {
            binary,
            runner,
            host,
            runtime_build: runtime_build.into(),
            deadline: PROBE_DEADLINE,
        }
    }

    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn snapshot(&self) -> HardwareSnapshot {
        let report = LlamaProbe::new(self.binary, self.runner)
            .with_deadline(self.deadline)
            .probe();
        let facts = self.host.inspect();
        let available = facts.available_ram_bytes;

        let devices: Vec<DeviceInfo> = report
            .devices
            .iter()
            .map(|probed| {
                let reported_budget =
                    probed.free_bytes.or(probed.recommended_working_set_bytes);
                let usage = match (probed.total_bytes, probed.free_bytes) {
                    (Some(total), Some(free)) => total.checked_sub(free),
                    _ => None,
                };
                // Unified memory has no dedicated VRAM budget. Treating the
                // Metal working-set total as dedicated would inflate the
                // catalog's device comparison, so only discrete backends keep
                // it.
                let (dedicated_bytes, recommended_working_set_bytes) = match probed.backend {
                    BackendKind::Metal => (
                        None,
                        probed
                            .recommended_working_set_bytes
                            .or(probed.total_bytes),
                    ),
                    _ => (probed.total_bytes, probed.recommended_working_set_bytes),
                };
                DeviceInfo {
                    stable_device_id: stable_device_id(probed),
                    name: probed.name.clone(),
                    vendor: None,
                    driver_version: None,
                    backend: probed.backend,
                    dedicated_bytes,
                    budget_bytes: reported_budget,
                    usage_bytes: usage,
                    recommended_working_set_bytes,
                    effective_budget_bytes: effective_budget_bytes(
                        probed.backend,
                        reported_budget,
                        available,
                    ),
                    probe_result: report.status,
                }
            })
            .collect();

        let snapshot_fingerprint =
            fingerprint(&facts.os, &facts.arch, &self.runtime_build, &devices);
        let mut diagnostics = report.diagnostics.clone();
        diagnostics.extend(facts.diagnostics.iter().cloned());

        HardwareSnapshot {
            os: facts.os,
            arch: facts.arch,
            physical_ram_bytes: facts.physical_ram_bytes,
            available_ram_bytes: facts.available_ram_bytes,
            cpu_features: facts.cpu_features,
            devices,
            probe: report.status,
            diagnostics,
            runtime_build: self.runtime_build.clone(),
            probed_at: now_time(),
            fingerprint: snapshot_fingerprint,
        }
    }
}

/// Convenience for production callers: probe the host with [`SystemHost`].
pub fn probe_system(
    binary: &LlamaBinary,
    runner: &dyn ProcessRunner,
    runtime_build: impl Into<String>,
) -> HardwareSnapshot {
    let host = SystemHost::new(runner);
    HardwareProbe::new(binary, runner, &host, runtime_build).snapshot()
}

fn stable_device_id(device: &ProbedDevice) -> String {
    let mut normalized = String::with_capacity(device.name.len());
    let mut last_was_separator = false;
    for ch in device.name.chars() {
        if ch.is_ascii_alphanumeric() {
            normalized.push(ch.to_ascii_lowercase());
            last_was_separator = false;
        } else if !last_was_separator {
            normalized.push('-');
            last_was_separator = true;
        }
    }
    while normalized.ends_with('-') {
        normalized.pop();
    }
    format!("{}:{normalized}", device.backend.as_str())
}

fn now_time() -> Time {
    Time::try_from(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .expect("canonical timestamp")
}
