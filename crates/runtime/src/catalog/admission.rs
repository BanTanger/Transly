//! Admission decides whether a published manifest may be used on this device
//! for this entry, and which minimum-hardware row matched.
//!
//! T08 uses this to refuse a download/import before touching the disk; T09 uses
//! it to pick a profile. Neither may bypass it. A restricted license opens only
//! through its own acceptance: the declared territory, the exact license text
//! and the purpose declaration are all checked here.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use transly_core::values::Time;

use super::model::{
    Arch, Backend, CpuFeature, DeviceBudgets, Digest, HardwareRequirement, License, Manifest, Os,
};
use super::{Catalog, ManifestError};


/// Licenses whose territory clause is part of the grant itself. Only an
/// applicable-territory declaration opens one: a private-use declaration does
/// not waive a territory exclusion, and neither does declaring a restricted
/// region.
const TERRITORY_RESTRICTED_LICENSES: &[&str] = &["Tencent-Hunyuan-Community-License"];

/// Whether this license needs the applicable-territory declaration. The list is
/// identity-keyed because the restriction lives in the license text; the
/// manifest carries no machine-readable territory field to read instead.
pub fn requires_applicable_territory(license: &License) -> bool {
    TERRITORY_RESTRICTED_LICENSES.contains(&license.weights_id.as_str())
}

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
    /// Transitive dependencies in load order (dependencies first). Each one
    /// passed existence, cycle and hardware checks; its license is gated when
    /// that dependency installs.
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
        collect_dependency(dependency, catalog, hardware, &mut stack, &mut dependencies)?;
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

/// Walks a dependency tree for existence, cycles and hardware fit. Its license
/// is the dependency's own install's business: an acceptance record names one
/// catalog entry, so the parent's can never open the child's gate, and the
/// child installs as its own operation with its own row.
fn collect_dependency<'a>(
    id: &str,
    catalog: &'a Catalog,
    hardware: &HardwareSnapshot,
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
        collect_dependency(dependency, catalog, hardware, stack, resolved)?;
    }
    stack.pop();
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
        if requires_applicable_territory(license)
            && acceptance.declaration != LicenseDeclaration::RegionApplicable
        {
            return Err(AdmissionError::RegionRestricted);
        }
        if private_use && acceptance.declaration != LicenseDeclaration::PrivateUse {
            return Err(AdmissionError::PrivateUseDeclarationRequired);
        }
    }
    Ok(())
}

/// Resolves a dependency set ahead of download so T08 can reject a manifest
/// whose dependency is not admissible on this device before any bytes move.
/// The dependency's own license gate runs when its install operation starts.
pub fn resolve_for_download<'a>(
    manifest: &'a Manifest,
    catalog: &'a Catalog,
    hardware: &HardwareSnapshot,
) -> Result<Vec<&'a Manifest>, AdmissionError> {
    let mut dependencies = Vec::new();
    let mut stack = vec![manifest.id.as_str()];
    for dependency in &manifest.dependencies {
        collect_dependency(dependency, catalog, hardware, &mut stack, &mut dependencies)?;
    }
    Ok(dependencies)
}

/// A `LicenseRef-...PrivateUse` weights grant is a local permission, not a
/// redistribution license; it is admissible only with the private-use
/// declaration.
fn is_private_use_license(weights_id: &str) -> bool {
    weights_id.starts_with("LicenseRef-") && weights_id.ends_with("PrivateUse")
}
