//! Admission decides whether a published manifest may be used on this device
//! for this entry, and which minimum-hardware row matched.
//!
//! T08 uses this to refuse a download/import before touching the disk; T09 uses
//! it to pick a profile. Neither may bypass it, and no path here enables an
//! entry the catalog marks as always-disabled.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use transly_core::values::Time;

use super::model::{
    Arch, Backend, CpuFeature, DeviceBudgets, Digest, HardwareRequirement, Manifest, Os,
};
use super::{Catalog, ManifestError};

/// The license Tencent ships for Hunyuan-MT. T07 keeps every such entry
/// disabled for activation; a later ticket may add an audited enable path.
pub const HUNYUAN_COMMUNITY_LICENSE: &str = "Tencent-Hunyuan-Community-License";

/// Device facts gathered by the hardware probe, normalised for admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareSnapshot {
    pub os: Os,
    pub arch: Arch,
    pub physical_ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub cpu_features: Vec<CpuFeature>,
    pub device_budget_bytes: DeviceBudgets,
}

impl HardwareSnapshot {
    /// Physical and available RAM, OS/arch, CPU features and the per-backend
    /// effective budget must all clear the row.
    pub fn satisfies(&self, requirement: &HardwareRequirement) -> bool {
        if self.os != requirement.os || self.arch != requirement.arch {
            return false;
        }
        if self.physical_ram_bytes < requirement.ram_bytes
            || self.available_ram_bytes < requirement.available_ram_bytes
        {
            return false;
        }
        if !requirement
            .cpu_features
            .iter()
            .all(|feature| self.cpu_features.contains(feature))
        {
            return false;
        }
        match requirement.backend {
            Backend::Cpu => true,
            backend => {
                self.device_budget_bytes.get(&backend).copied().unwrap_or(0)
                    >= requirement.device_budget_bytes
            }
        }
    }
}

/// Declaration recorded with an acceptance. The user asserts it; T07 never
/// collects location data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseDeclaration {
    /// The user declares the license territory applies to them.
    RegionApplicable,
    /// The user declares they are in an excluded region (EU/UK/KR for Hunyuan).
    RegionRestricted,
    /// The user declares private, non-redistributed use for a LicenseRef grant.
    PrivateUse,
}

/// A stored acceptance receipt, bound to the exact license text digest.
///
/// `accepted_at` is part of the record, not decoration: the design's receipt
/// stores `{license_text_sha256, accepted_at, declaration}`, and a hash alone
/// cannot show when the user accepted the text that is now published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicenseAcceptance {
    pub catalog_id: String,
    #[serde(with = "super::model::hex_digest")]
    pub license_text_sha256: Digest,
    pub accepted_at: Time,
    pub declaration: LicenseDeclaration,
}

/// A successful admission. Borrowed so callers cannot mutate the catalog.
#[derive(Debug)]
pub struct Admission<'a> {
    pub manifest: &'a Manifest,
    pub matched: &'a HardwareRequirement,
    /// Transitive dependencies in load order (dependencies first).
    pub dependencies: Vec<&'a Manifest>,
}

#[derive(Debug, Error)]
pub enum AdmissionError {
    #[error("catalog entry {0:?} does not exist")]
    UnknownEntry(String),
    #[error("catalog entry {id:?} is invalid: {source}")]
    InvalidManifest {
        id: String,
        #[source]
        source: ManifestError,
    },
    #[error("manifest {id:?} depends on missing catalog entry {dependency:?}")]
    MissingDependency { id: String, dependency: String },
    #[error("dependency cycle while admitting {0:?}")]
    DependencyCycle(String),
    #[error("no minimum_hardware row is satisfied by the current device")]
    NoSatisfyingHardware,
    #[error("license acceptance is required and was not provided")]
    LicenseAcceptanceRequired,
    #[error("license acceptance was recorded for {accepted:?}, not {entry:?}")]
    LicenseAcceptanceMismatch { accepted: String, entry: String },
    #[error("license text changed for {entry:?}: accepted {accepted}, manifest {manifest}")]
    LicenseTextChanged {
        entry: String,
        accepted: String,
        manifest: String,
    },
    #[error("the declared region is excluded by the license")]
    RegionRestricted,
    #[error("this private-use license requires the private-use declaration")]
    PrivateUseDeclarationRequired,
    #[error("{family} is disabled by default; this catalog version has no enable path")]
    DisabledByDefault { family: String },
}

/// Gate an entry for this device and this license acceptance.
pub fn admit<'a>(
    manifest: &'a Manifest,
    catalog: &'a Catalog,
    hardware: &HardwareSnapshot,
    acceptance: Option<&LicenseAcceptance>,
) -> Result<Admission<'a>, AdmissionError> {
    manifest
        .validate()
        .map_err(|source| AdmissionError::InvalidManifest {
            id: manifest.id.clone(),
            source,
        })?;

    let mut dependencies = Vec::new();
    let mut stack = vec![manifest.id.as_str()];
    for dependency in &manifest.dependencies {
        collect_dependency(
            dependency,
            catalog,
            hardware,
            acceptance,
            &mut stack,
            &mut dependencies,
        )?;
    }

    gate_license(manifest, acceptance)?;

    let matched = manifest
        .minimum_hardware
        .iter()
        .find(|row| hardware.satisfies(row))
        .ok_or(AdmissionError::NoSatisfyingHardware)?;

    Ok(Admission {
        manifest,
        matched,
        dependencies,
    })
}

fn collect_dependency<'a>(
    id: &str,
    catalog: &'a Catalog,
    hardware: &HardwareSnapshot,
    acceptance: Option<&LicenseAcceptance>,
    stack: &mut Vec<&'a str>,
    resolved: &mut Vec<&'a Manifest>,
) -> Result<(), AdmissionError> {
    if resolved.iter().any(|manifest| manifest.id == id) {
        return Ok(());
    }
    if stack.contains(&id) {
        return Err(AdmissionError::DependencyCycle(id.to_string()));
    }
    let Some(manifest) = catalog.get(id) else {
        let owner = stack.last().copied().unwrap_or("");
        return Err(AdmissionError::MissingDependency {
            id: owner.to_string(),
            dependency: id.to_string(),
        });
    };
    stack.push(manifest.id.as_str());
    for dependency in &manifest.dependencies {
        collect_dependency(dependency, catalog, hardware, acceptance, stack, resolved)?;
    }
    stack.pop();
    gate_license(manifest, acceptance)?;
    if !manifest
        .minimum_hardware
        .iter()
        .any(|row| hardware.satisfies(row))
    {
        return Err(AdmissionError::NoSatisfyingHardware);
    }
    resolved.push(manifest);
    Ok(())
}

fn gate_license(
    manifest: &Manifest,
    acceptance: Option<&LicenseAcceptance>,
) -> Result<(), AdmissionError> {
    let license = &manifest.license;
    let private_use = is_private_use_license(&license.weights_id);
    // A private-use grant is a permission the user must declare, so it needs
    // the acceptance record even when `requires_acceptance` is false. Nesting
    // this under that flag let a manifest admit the detector with no
    // declaration at all.
    if license.requires_acceptance || private_use {
        let acceptance = acceptance.ok_or(AdmissionError::LicenseAcceptanceRequired)?;
        if acceptance.catalog_id != manifest.id {
            return Err(AdmissionError::LicenseAcceptanceMismatch {
                accepted: acceptance.catalog_id.clone(),
                entry: manifest.id.clone(),
            });
        }
        if acceptance.license_text_sha256 != license.text_sha256 {
            return Err(AdmissionError::LicenseTextChanged {
                entry: manifest.id.clone(),
                accepted: acceptance.license_text_sha256.to_string(),
                manifest: license.text_sha256.to_string(),
            });
        }
        if acceptance.declaration == LicenseDeclaration::RegionRestricted {
            return Err(AdmissionError::RegionRestricted);
        }
        if private_use && acceptance.declaration != LicenseDeclaration::PrivateUse {
            return Err(AdmissionError::PrivateUseDeclarationRequired);
        }
    }
    // Disablement follows the entry's identity, not a license field the same
    // manifest can rewrite: T07 has no enable path for Hunyuan at all, so an
    // edited `weights_id` must not turn it on, and a Hunyuan license on some
    // other entry must not either.
    if is_always_disabled(manifest) {
        return Err(AdmissionError::DisabledByDefault {
            family: manifest.family.clone(),
        });
    }
    Ok(())
}

/// Hunyuan-MT is published but never activatable in this catalog version.
fn is_always_disabled(manifest: &Manifest) -> bool {
    manifest.license.weights_id == HUNYUAN_COMMUNITY_LICENSE
        || manifest.family.to_ascii_lowercase().contains("hunyuan")
        || manifest
            .id
            .split('-')
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case("hunyuan"))
}

/// Resolves a dependency set ahead of download so T08 can reject a manifest
/// whose dependency is not admissible on this device before any bytes move.
pub fn resolve_for_download<'a>(
    manifest: &'a Manifest,
    catalog: &'a Catalog,
    hardware: &HardwareSnapshot,
) -> Result<Vec<&'a Manifest>, AdmissionError> {
    let mut dependencies = Vec::new();
    let mut stack = vec![manifest.id.as_str()];
    for dependency in &manifest.dependencies {
        collect_dependency(dependency, catalog, hardware, None, &mut stack, &mut dependencies)?;
    }
    Ok(dependencies)
}

/// A `LicenseRef-...PrivateUse` weights grant is a local permission, not a
/// redistribution license; it is admissible only with the private-use
/// declaration.
fn is_private_use_license(weights_id: &str) -> bool {
    weights_id.starts_with("LicenseRef-") && weights_id.ends_with("PrivateUse")
}
