//! Persisted model license acceptances (`docs/design/16-model-manager.md` §4).
//!
//! An acceptance is bound to the exact license text digest the user read and
//! to the declaration they made. The runtime's receipt copy is the audit trail
//! of one install; this table is the app-level record consulted before a
//! download starts, so a paused operation can resume after a restart without
//! asking again, while a changed license text invalidates the old row.

use transly_core::{Digest, Id, Time};

/// The declaration a user made when accepting a license.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LicenseDeclaration {
    /// The license territory applies to the user.
    RegionApplicable,
    /// The user is in an excluded region (Hunyuan EU/UK/KR).
    RegionRestricted,
    /// Private, non-redistributed use for a `LicenseRef-…-PrivateUse` grant.
    PrivateUse,
}

impl LicenseDeclaration {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseDeclaration::RegionApplicable => "region_applicable",
            LicenseDeclaration::RegionRestricted => "region_restricted",
            LicenseDeclaration::PrivateUse => "private_use",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "region_applicable" => Some(LicenseDeclaration::RegionApplicable),
            "region_restricted" => Some(LicenseDeclaration::RegionRestricted),
            "private_use" => Some(LicenseDeclaration::PrivateUse),
            _ => None,
        }
    }
}

/// One stored acceptance. `license_text_sha256` is the digest of the exact
/// license text the user was shown; `accepted_at` is when they accepted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLicenseAcceptance {
    pub catalog_id: String,
    pub license_text_sha256: Digest,
    pub declaration: LicenseDeclaration,
    pub accepted_at: Time,
}

/// Rows that would break if a model Asset were removed. Reported to the
/// removal gate; the app turns this into the runtime's `AssetReferences`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelReferences {
    pub provider_profiles: Vec<Id>,
    pub jobs: Vec<Id>,
    pub active_jobs: Vec<Id>,
}

impl ModelLicenseAcceptance {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.catalog_id.is_empty() || self.catalog_id.len() > 128 {
            return Err("INVALID_ARGUMENT");
        }
        if !self
            .catalog_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err("INVALID_ARGUMENT");
        }
        Ok(())
    }
}
