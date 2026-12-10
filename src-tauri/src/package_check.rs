//! Local package compatibility check from
//! `docs/design/20-desktop-integration.md` §5 and §手动检查版本与替换程序.
//!
//! The user picks the `package-manifest.json` next to a new package. This module
//! compares it against the running package and the live database, with no
//! network access, no GitHub token and no installer: it only reports whether the
//! candidate is a compatible manual replacement and what the user must do next.
//!
//! Incompatible architecture, protocol, data schema or a malformed hash reject
//! the candidate. A candidate whose readable schema range cannot cover the live
//! database is rejected, because the new package would refuse writes to the
//! existing data.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::bootstrap::BuildManifest;

use sha2::{Digest as _, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// The identity of the package that is currently running. Derived from the
/// bundled `build-manifest.json` in a packaged build, or from compile-time
/// constants in a development build (where no manifest is bundled).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurrentPackage {
    pub version: String,
    pub build_id: Option<String>,
    pub platform: String,
    pub arch: String,
    pub protocol_version: u32,
    pub data_schema_version: u32,
    pub readable_schema_min: u32,
    pub readable_schema_max: u32,
}

impl CurrentPackage {
    /// The running package projected from its bundled manifest, with the live
    /// database schema recorded separately.
    pub fn from_manifest(manifest: &BuildManifest, data_schema_version: u32) -> Self {
        Self {
            version: manifest.version.clone(),
            build_id: Some(manifest.build_id.clone()),
            platform: manifest.platform.clone(),
            arch: manifest.arch.clone(),
            protocol_version: manifest.protocol_version,
            data_schema_version,
            readable_schema_min: manifest.readable_schema_min,
            readable_schema_max: manifest.readable_schema_max,
        }
    }

    /// A development-build identity: no bundled manifest, so `build_id` is
    /// unknown and the schema values collapse onto the running store.
    pub fn development(
        version: impl Into<String>,
        platform: impl Into<String>,
        arch: impl Into<String>,
        protocol_version: u32,
        data_schema_version: u32,
    ) -> Self {
        Self {
            version: version.into(),
            build_id: None,
            platform: platform.into(),
            arch: arch.into(),
            protocol_version,
            data_schema_version,
            readable_schema_min: data_schema_version,
            readable_schema_max: data_schema_version,
        }
    }
}

/// A user-selected `package-manifest.json`: the build manifest plus the
/// archive name and SHA-256 the packager stamps after the artifact is built.
#[derive(Clone, Debug, Deserialize)]
pub struct PackageManifest {
    #[serde(flatten)]
    pub manifest: BuildManifest,
    pub artifact_name: Option<String>,
    pub artifact_sha256: Option<String>,
}

/// The manual-replacement conclusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageAction {
    /// All checks pass and the candidate version is newer; manual replace.
    Replace,
    /// Same version, different build; still a manual replace, flagged local.
    Rebuild,
    /// All checks pass but the candidate is older than the running package.
    Downgrade,
    /// At least one hard check failed; do not replace, do not migrate.
    Incompatible,
}

/// One comparison result in a report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageCheck {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

impl PackageCheck {
    fn pass(name: &'static str, detail: impl Into<String>) -> Self {
        Self { name, passed: true, detail: detail.into() }
    }

    fn fail(name: &'static str, detail: impl Into<String>) -> Self {
        Self { name, passed: false, detail: detail.into() }
    }
}

/// The full report shown by the "About → check local package" surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageCheckReport {
    pub compatible: bool,
    pub action: PackageAction,
    pub current_version: String,
    pub candidate_version: String,
    pub checks: Vec<PackageCheck>,
}

/// Parse a candidate manifest, accepting a UTF-8 BOM (PowerShell `Set-Content`
/// writes one).
pub fn parse_package_manifest(bytes: &[u8]) -> Result<PackageManifest, String> {
    let bytes = if bytes.starts_with(b"\xEF\xBB\xBF") {
        &bytes[3..]
    } else {
        bytes
    };
    serde_json::from_slice::<PackageManifest>(bytes).map_err(|error| error.to_string())
}

/// Hash an archive's bytes as lowercase SHA-256 hex, offline and side-effect
/// free. Used by the command surface to compare the selected package artifact
/// against the manifest's recorded hash.
pub fn hash_artifact(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Compare a candidate package against the running package and the live data
/// schema. This is the entire version check: pure, local, side-effect free.
///
/// `actual_artifact_sha256` is the hash measured from the selected archive when
/// the caller can read it; `None` degrades to the well-formedness check used by
/// the pure driver scenario, which has no file to read.
pub fn check_package(
    current: &CurrentPackage,
    candidate: &PackageManifest,
    actual_artifact_sha256: Option<&str>,
) -> PackageCheckReport {
    let manifest = &candidate.manifest;
    let mut checks = Vec::new();

    let product_ok = manifest.product == "Transly";
    checks.push(if product_ok {
        PackageCheck::pass("product", manifest.product.clone())
    } else {
        PackageCheck::fail("product", format!("{} is not Transly", manifest.product))
    });

    let arch_ok = manifest.arch == current.arch;
    checks.push(if arch_ok {
        PackageCheck::pass("arch", manifest.arch.clone())
    } else {
        PackageCheck::fail(
            "arch",
            format!("{} does not match this host ({})", manifest.arch, current.arch),
        )
    });

    let platform_ok = manifest.platform == current.platform;
    checks.push(if platform_ok {
        PackageCheck::pass("platform", manifest.platform.clone())
    } else {
        PackageCheck::fail(
            "platform",
            format!("{} does not match this host ({})", manifest.platform, current.platform),
        )
    });

    let protocol_ok = manifest.protocol_version == current.protocol_version;
    checks.push(if protocol_ok {
        PackageCheck::pass("protocol", manifest.protocol_version.to_string())
    } else {
        PackageCheck::fail(
            "protocol",
            format!(
                "{} does not match the running protocol {}",
                manifest.protocol_version, current.protocol_version
            ),
        )
    });

    // The new package must be able to read (and therefore keep writing) the
    // live database. A too-new database would make the candidate refuse writes.
    let schema_consistent = manifest.readable_schema_min <= manifest.readable_schema_max
        && manifest.readable_schema_min >= 1
        && (manifest.readable_schema_min..=manifest.readable_schema_max)
            .contains(&manifest.data_schema_version);
    let schema_covers = (manifest.readable_schema_min..=manifest.readable_schema_max)
        .contains(&current.data_schema_version);
    let schema_ok = schema_consistent && schema_covers;
    checks.push(if schema_ok {
        PackageCheck::pass(
            "schema",
            format!("readable {}-{} covers {}", manifest.readable_schema_min, manifest.readable_schema_max, current.data_schema_version),
        )
    } else if !schema_consistent {
        PackageCheck::fail(
            "schema",
            "readable range is inconsistent with its own data schema".to_owned(),
        )
    } else {
        PackageCheck::fail(
            "schema",
            format!(
                "readable {}-{} does not cover the current database {}",
                manifest.readable_schema_min, manifest.readable_schema_max, current.data_schema_version
            ),
        )
    });

    // The archive hash attests transport integrity: it must be present and
    // well-formed whenever the package names an artifact, and when the actual
    // archive bytes are available it must match them exactly.
    let hash_ok;
    match &candidate.artifact_sha256 {
        Some(hash) if !valid_sha256(hash) => {
            checks.push(PackageCheck::fail(
                "hash",
                format!("malformed artifact sha256: {hash}"),
            ));
            hash_ok = false;
        }
        Some(hash) => match actual_artifact_sha256 {
            Some(actual) if normalize_sha256(actual) != normalize_sha256(hash) => {
                checks.push(PackageCheck::fail(
                    "hash",
                    format!(
                        "artifact sha256 mismatch: manifest {hash}, archive {actual}"
                    ),
                ));
                hash_ok = false;
            }
            Some(actual) => {
                checks.push(PackageCheck::pass(
                    "hash",
                    format!("artifact sha256 verified: {actual}"),
                ));
                hash_ok = true;
            }
            None => {
                checks.push(PackageCheck::pass(
                    "hash",
                    format!("artifact sha256 well-formed: {hash}"),
                ));
                hash_ok = true;
            }
        },
        None if candidate.artifact_name.is_some() => {
            checks.push(PackageCheck::fail(
                "hash",
                "artifact name present but sha256 missing".to_owned(),
            ));
            hash_ok = false;
        }
        None => {
            checks.push(PackageCheck::fail(
                "hash",
                "no artifact sha256 (a package manifest must carry one)".to_owned(),
            ));
            hash_ok = false;
        }
    }

    let version_ok = is_semver(&manifest.version);
    checks.push(if version_ok {
        PackageCheck::pass("version", format!("{} is SemVer", manifest.version))
    } else {
        PackageCheck::fail("version", format!("{} is not SemVer", manifest.version))
    });

    let hard_ok = product_ok && arch_ok && platform_ok && protocol_ok && schema_ok && hash_ok;
    let action = if !hard_ok || !version_ok {
        PackageAction::Incompatible
    } else {
        match semver_compare(&manifest.version, &current.version) {
            Some(Ordering::Greater) => PackageAction::Replace,
            Some(Ordering::Less) => PackageAction::Downgrade,
            _ => {
                let same_build = current
                    .build_id
                    .as_deref()
                    .is_some_and(|current_build| current_build == manifest.build_id);
                if same_build {
                    PackageAction::Replace
                } else {
                    PackageAction::Rebuild
                }
            }
        }
    };

    PackageCheckReport {
        compatible: action != PackageAction::Incompatible,
        action,
        current_version: current.version.clone(),
        candidate_version: manifest.version.clone(),
        checks,
    }
}

/// A manifest hash is `sha256:` + 64 lowercase hex, or the bare 64 hex the
/// packager writes.
fn valid_sha256(value: &str) -> bool {
    let hex = value.strip_prefix("sha256:").unwrap_or(value);
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Normalize a SHA-256 value to bare lowercase hex so the manifest form
/// (`sha256:`-prefixed or not) compares equal to a measured archive digest.
fn normalize_sha256(value: &str) -> &str {
    value.strip_prefix("sha256:").unwrap_or(value)
}

fn is_semver(value: &str) -> bool {
    let core = value.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Order two SemVer versions by numeric `major.minor.patch`, then by the
/// presence of a pre-release (a pre-release sorts before the release). Returns
/// `None` when either side is not a plain numeric SemVer.
fn semver_compare(left: &str, right: &str) -> Option<Ordering> {
    let left_triple = semver_triple(left)?;
    let right_triple = semver_triple(right)?;
    let core = left_triple.cmp(&right_triple);
    if core != Ordering::Equal {
        return Some(core);
    }
    let left_prerelease = left.contains('-');
    let right_prerelease = right.contains('-');
    Some(match (left_prerelease, right_prerelease) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => Ordering::Equal,
    })
}

fn semver_triple(value: &str) -> Option<(u64, u64, u64)> {
    // Split off build metadata (`+...`) and pre-release (`-...`).
    let core = value.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let major = parts[0].parse::<u64>().ok()?;
    let minor = parts[1].parse::<u64>().ok()?;
    let patch = parts[2].parse::<u64>().ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current() -> CurrentPackage {
        CurrentPackage::development("0.1.0", "darwin", "aarch64", 1, 2)
    }

    /// Run the pure check with no measured archive hash (the unit tests assert
    /// comparison logic, not file hashing).
    fn check(overrides: &str) -> PackageCheckReport {
        check_package(&current(), &manifest_json(overrides), None)
    }

    fn manifest_json(overrides: &str) -> PackageManifest {
        // Build the full manifest, then splice field overrides on top.
        let base = r#"{
            "product": "Transly",
            "version": "0.2.0",
            "build_id": "abc",
            "platform": "darwin",
            "arch": "aarch64",
            "minimum_os": "13.0",
            "protocol_version": 1,
            "data_schema_version": 2,
            "readable_schema_min": 2,
            "readable_schema_max": 2,
            "engine_version": "0.1.0",
            "llama_build": "b1",
            "backend_names": [],
            "artifact_name": "Transly.zip",
            "artifact_sha256": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        }"#;
        let mut value: serde_json::Value = serde_json::from_str(base).expect("base");
        let patch: serde_json::Value = serde_json::from_str(overrides).expect("overrides");
        merge(&mut value, &patch);
        serde_json::from_value(value).expect("manifest")
    }

    fn merge(target: &mut serde_json::Value, patch: &serde_json::Value) {
        match (target, patch) {
            (serde_json::Value::Object(target), serde_json::Value::Object(patch)) => {
                for (key, value) in patch {
                    target.insert(key.clone(), value.clone());
                }
            }
            _ => {}
        }
    }

    #[test]
    fn accepts_a_compatible_newer_package() {
        let report = check("{}");
        assert!(report.compatible);
        assert_eq!(report.action, PackageAction::Replace);
        assert!(report.checks.iter().all(|check| check.passed));
    }

    #[test]
    fn accepts_a_release_manifest_without_a_bundled_runtime() {
        // The shape every runtime-less release carries since issue #121:
        // `llama_build` and `runtime_provenance` are null, `backend_names` is
        // empty. It must parse and still compare as a compatible update.
        let document = r#"{
            "product": "Transly",
            "version": "0.1.35",
            "build_id": "9f9784b5b2f7-release",
            "profile": "release",
            "platform": "darwin",
            "arch": "aarch64",
            "source_commit": "9f9784b5b2f739b6cf547ded65c9b2bcc8a5d68a",
            "source_dirty": false,
            "minimum_os": "13.0",
            "minimum_os_measured": "14.0.0",
            "protocol_version": 1,
            "data_schema_version": 5,
            "readable_schema_min": 5,
            "readable_schema_max": 5,
            "engine_version": "0.1.35",
            "llama_build": null,
            "backend_names": [],
            "runtime_provenance": null,
            "artifact_name": "Transly_0.1.35_aarch64.app.zip",
            "artifact_sha256": "b929f0ba1193b26963e15a05a924278c22526603a258a306194355055a50f81a",
            "manifest_digest": "sha256:6278ac00ee5f27070e8f52636c8092c9cf4153f2fcf1b03c36d673cb636d88ce"
        }"#;
        let manifest =
            parse_package_manifest(document.as_bytes()).expect("runtime-less release manifest");
        assert_eq!(manifest.manifest.llama_build, None);
        let running = CurrentPackage::development("0.1.34", "darwin", "aarch64", 1, 5);
        let report = check_package(&running, &manifest, None);
        assert!(report.compatible, "{report:?}");
        assert_eq!(report.action, PackageAction::Replace);
    }

    #[test]
    fn rejects_wrong_arch() {
        let report = check(r#"{"arch":"x86_64"}"#);
        assert!(!report.compatible);
        assert_eq!(report.action, PackageAction::Incompatible);
        assert!(!report.checks.iter().any(|c| c.name == "arch" && c.passed));
    }

    #[test]
    fn rejects_wrong_platform() {
        let report = check(r#"{"platform":"windows"}"#);
        assert!(!report.compatible);
        assert_eq!(report.action, PackageAction::Incompatible);
    }

    #[test]
    fn rejects_protocol_mismatch() {
        let report = check(r#"{"protocol_version":9}"#);
        assert!(!report.compatible);
        assert_eq!(report.action, PackageAction::Incompatible);
    }

    #[test]
    fn rejects_schema_that_cannot_read_current_data() {
        // The candidate can read schema 1 only; the live database is at 2, so
        // the candidate would refuse writes.
        let report = check(
            r#"{"data_schema_version":1,"readable_schema_min":1,"readable_schema_max":1}"#,
        );
        assert!(!report.compatible);
        assert_eq!(report.action, PackageAction::Incompatible);
        assert!(!report.checks.iter().any(|c| c.name == "schema" && c.passed));
    }

    #[test]
    fn rejects_malformed_or_missing_hash() {
        let malformed = check(r#"{"artifact_sha256":"not-a-hash"}"#);
        assert!(!malformed.compatible);
        assert_eq!(malformed.action, PackageAction::Incompatible);

        let missing = check(r#"{"artifact_name":null,"artifact_sha256":null}"#);
        assert!(!missing.compatible);
        assert_eq!(missing.action, PackageAction::Incompatible);
    }

    #[test]
    fn same_version_different_build_is_a_rebuild() {
        let report = check(r#"{"version":"0.1.0","build_id":"other"}"#);
        assert!(report.compatible);
        assert_eq!(report.action, PackageAction::Rebuild);
    }

    #[test]
    fn same_version_same_build_is_not_a_rebuild() {
        let current = CurrentPackage {
            version: "0.1.0".to_owned(),
            build_id: Some("abc".to_owned()),
            platform: "darwin".to_owned(),
            arch: "aarch64".to_owned(),
            protocol_version: 1,
            data_schema_version: 2,
            readable_schema_min: 2,
            readable_schema_max: 2,
        };
        let report = check_package(
            &current,
            &manifest_json(r#"{"version":"0.1.0","build_id":"abc"}"#),
            None,
        );
        assert!(report.compatible);
        assert_eq!(report.action, PackageAction::Replace);
    }

    #[test]
    fn from_manifest_records_the_live_schema_separately() {
        let manifest: BuildManifest = serde_json::from_value(serde_json::from_str::<serde_json::Value>(
            r#"{"product":"Transly","version":"0.1.0","build_id":"abc","platform":"darwin","arch":"aarch64","minimum_os":"13.0","protocol_version":1,"data_schema_version":2,"readable_schema_min":2,"readable_schema_max":2,"engine_version":"0.1.0","llama_build":"b","backend_names":[]}"#,
        )
        .expect("value"))
        .expect("manifest");
        let current = CurrentPackage::from_manifest(&manifest, 3);
        assert_eq!(current.build_id.as_deref(), Some("abc"));
        assert_eq!(current.data_schema_version, 3);
    }

    #[test]
    fn older_version_is_a_downgrade_not_a_block() {
        let report = check(r#"{"version":"0.0.9"}"#);
        assert!(report.compatible);
        assert_eq!(report.action, PackageAction::Downgrade);
    }

    #[test]
    fn accepts_a_bom_prefixed_manifest() {
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend_from_slice(
            br#"{"product":"Transly","version":"0.2.0","build_id":"b","platform":"darwin","arch":"aarch64","minimum_os":"13.0","protocol_version":1,"data_schema_version":2,"readable_schema_min":2,"readable_schema_max":2,"engine_version":"0.1.0","llama_build":"b","backend_names":[],"artifact_name":"z","artifact_sha256":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#,
        );
        let manifest = parse_package_manifest(&bytes).expect("parse");
        assert_eq!(manifest.manifest.version, "0.2.0");
    }
}
