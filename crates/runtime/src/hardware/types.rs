//! Technical hardware snapshot and the translation admission table.
//!
//! The snapshot records what the configured llama binary and the host actually
//! reported. Missing values stay `None`; no OS-name shortcut and no invented
//! Windows DXGI numbers. `minimum_hardware` matching lives in the catalog
//! (`manifest.minimum_hardware`); this module provides the measured side.

use crate::scheduler::oom::{ComputeBackend, OomCandidate, OomStep};
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use transly_core::{Digest, Time};

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

fn gib(value: f64) -> u64 {
    (value * GIB as f64) as u64
}

/// Per-device probe result from `docs/design/16-model-manager.md` §6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeResult {
    Available,
    MissingRuntime,
    MissingDriver,
    Unsupported,
    Failed,
}

impl ProbeResult {
    pub fn as_str(self) -> &'static str {
        match self {
            ProbeResult::Available => "available",
            ProbeResult::MissingRuntime => "missing_runtime",
            ProbeResult::MissingDriver => "missing_driver",
            ProbeResult::Unsupported => "unsupported",
            ProbeResult::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackendKind {
    Metal,
    Vulkan,
    Cuda,
    Rocm,
    Cpu,
    Unknown,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BackendKind::Metal => "metal",
            BackendKind::Vulkan => "vulkan",
            BackendKind::Cuda => "cuda",
            BackendKind::Rocm => "rocm",
            BackendKind::Cpu => "cpu",
            BackendKind::Unknown => "unknown",
        }
    }

    pub fn is_gpu(self) -> bool {
        matches!(
            self,
            BackendKind::Metal | BackendKind::Vulkan | BackendKind::Cuda | BackendKind::Rocm
        )
    }

    pub fn compute(self) -> ComputeBackend {
        match self {
            BackendKind::Cpu => ComputeBackend::Cpu,
            _ => ComputeBackend::Gpu,
        }
    }
}

/// One device as reported by the configured runtime plus the budget derived
/// from measured host memory. `effective_budget_bytes` is the already-reserved
/// number used for admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub stable_device_id: String,
    pub name: String,
    pub vendor: Option<String>,
    pub driver_version: Option<String>,
    pub backend: BackendKind,
    pub dedicated_bytes: Option<u64>,
    pub budget_bytes: Option<u64>,
    pub usage_bytes: Option<u64>,
    pub recommended_working_set_bytes: Option<u64>,
    pub effective_budget_bytes: u64,
    pub probe_result: ProbeResult,
}

/// Technical record from §6. Not a business entity and never persisted as one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareSnapshot {
    pub os: String,
    pub arch: String,
    pub physical_ram_bytes: Option<u64>,
    pub available_ram_bytes: Option<u64>,
    pub cpu_features: Vec<String>,
    pub devices: Vec<DeviceInfo>,
    /// Aggregate result of the configured binary probe.
    pub probe: ProbeResult,
    pub diagnostics: Vec<String>,
    pub runtime_build: String,
    pub probed_at: Time,
    pub fingerprint: Digest,
}

impl HardwareSnapshot {
    /// Maximum already-reserved GPU budget across usable GPU devices. Any
    /// unavailable device contributes zero.
    pub fn gpu_effective_budget(&self) -> u64 {
        self.devices
            .iter()
            .filter(|device| device.backend.is_gpu() && device.probe_result == ProbeResult::Available)
            .map(|device| device.effective_budget_bytes)
            .max()
            .unwrap_or(0)
    }

    /// The §6 admission row matched by measured memory. Returns
    /// [`TierError::ProbeIncomplete`] when the host could not measure RAM or the
    /// binary probe failed, and [`TierError::InsufficientMemory`] when no local
    /// row fits.
    pub fn translation_tier(&self) -> Result<TranslationTier, TierError> {
        if self.probe != ProbeResult::Available {
            return Err(TierError::ProbeIncomplete);
        }
        let physical = self
            .physical_ram_bytes
            .ok_or(TierError::ProbeIncomplete)?;
        let available = self
            .available_ram_bytes
            .ok_or(TierError::ProbeIncomplete)?;
        select_translation_tier(physical, available, &self.devices)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationTier {
    pub step: OomStep,
    pub candidate: OomCandidate,
    pub effective_gpu_budget_bytes: u64,
    pub physical_ram_bytes: u64,
    pub available_ram_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TierError {
    #[error("hardware probe did not complete")]
    ProbeIncomplete,
    #[error("insufficient local memory for any supported translation tier")]
    InsufficientMemory,
}

/// Admission table from `docs/design/16-model-manager.md` §6.
///
/// The row order is the fallback order. `Metal RAM≥16GiB` uses physical RAM
/// because unified memory is not additive: it never increases the budget.
pub fn select_translation_tier(
    physical_ram_bytes: u64,
    available_ram_bytes: u64,
    devices: &[DeviceInfo],
) -> Result<TranslationTier, TierError> {
    let budget = devices
        .iter()
        .filter(|device| device.backend.is_gpu() && device.probe_result == ProbeResult::Available)
        .map(|device| device.effective_budget_bytes)
        .max()
        .unwrap_or(0);

    let has_metal = devices
        .iter()
        .any(|device| device.backend == BackendKind::Metal && device.probe_result == ProbeResult::Available);
    let has_discrete_8gib = devices.iter().any(|device| {
        matches!(
            device.backend,
            BackendKind::Vulkan | BackendKind::Cuda | BackendKind::Rocm
        ) && device.probe_result == ProbeResult::Available
            && device.dedicated_bytes.map_or(false, |bytes| bytes >= 8 * GIB)
    });

    let step = if (has_discrete_8gib || (has_metal && physical_ram_bytes >= 16 * GIB))
        && budget >= gib(6.5)
        && available_ram_bytes >= 8 * GIB
    {
        Some(OomStep::S0)
    } else if budget >= gib(5.8) && physical_ram_bytes >= 16 * GIB && available_ram_bytes >= 8 * GIB
    {
        Some(OomStep::S1)
    } else if budget >= gib(5.4) && physical_ram_bytes >= 16 * GIB && available_ram_bytes >= 8 * GIB
    {
        Some(OomStep::S2)
    } else if budget >= gib(4.8) && physical_ram_bytes >= 16 * GIB && available_ram_bytes >= 8 * GIB
    {
        Some(OomStep::S3)
    } else if budget >= gib(3.5)
        && physical_ram_bytes >= 8 * GIB
        && available_ram_bytes >= 5 * GIB
    {
        Some(OomStep::S4)
    } else if budget < gib(3.5)
        && physical_ram_bytes >= 8 * GIB
        && available_ram_bytes >= 5 * GIB
    {
        Some(OomStep::S5)
    } else {
        None
    };

    let step = step.ok_or(TierError::InsufficientMemory)?;
    Ok(TranslationTier {
        step,
        candidate: step.candidate(),
        effective_gpu_budget_bytes: budget,
        physical_ram_bytes,
        available_ram_bytes,
    })
}

/// Effective budget after reserving system headroom.
///
/// Metal: `min(device free, measured available) - 2GiB`. Discrete backends:
/// `backend free - 512MiB`. CPU has no device budget. Negative results clamp to
/// zero. Unified memory is never added to host RAM.
pub fn effective_budget_bytes(
    backend: BackendKind,
    budget_bytes: Option<u64>,
    available_ram_bytes: Option<u64>,
) -> u64 {
    let budget = budget_bytes.unwrap_or(0);
    match backend {
        BackendKind::Cpu => 0,
        BackendKind::Metal => {
            let available = available_ram_bytes.unwrap_or(0);
            budget.min(available).saturating_sub(2 * GIB)
        }
        _ => budget.saturating_sub(512 * MIB),
    }
}

/// `hash(OS + arch + device IDs + driver + runtime_build)` from §6.4.
pub fn fingerprint(
    os: &str,
    arch: &str,
    runtime_build: &str,
    devices: &[DeviceInfo],
) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(os.as_bytes());
    hasher.update([0u8]);
    hasher.update(arch.as_bytes());
    hasher.update([0u8]);
    hasher.update(runtime_build.as_bytes());
    for device in devices {
        hasher.update([0u8]);
        hasher.update(device.stable_device_id.as_bytes());
        hasher.update([0u8]);
        if let Some(driver) = &device.driver_version {
            hasher.update(driver.as_bytes());
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("write to string");
    }
    Digest::of_hex(&hex).expect("sha256 hex")
}
