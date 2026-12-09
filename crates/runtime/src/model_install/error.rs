//! Install failures and the stable codes the IPC boundary and the UI act on.
//!
//! Every variant maps to one code from `docs/design/16-model-manager.md` §11.
//! The code, retryability, message key and action ids travel in
//! `models://progress`; the `Display` text is diagnostic only and never carries
//! input text, source paths, proxy credentials or keys.

use std::io;

use thiserror::Error;

use crate::catalog::{AdmissionError, CatalogError, ManifestError};

/// Stable failure codes (`§11`). `code()` returns the string form.
pub const MANIFEST_INVALID: &str = "MANIFEST_INVALID";
pub const UNSUPPORTED_MODEL: &str = "UNSUPPORTED_MODEL";
pub const LICENSE_REQUIRED: &str = "LICENSE_REQUIRED";
pub const LICENSE_RESTRICTED: &str = "LICENSE_RESTRICTED";
/// A prerequisite catalog entry must install before this one can run.
pub const DEPENDENCY_MISSING: &str = "DEPENDENCY_MISSING";
pub const NETWORK_OFFLINE: &str = "NETWORK_OFFLINE";
pub const NETWORK_RETRY_EXHAUSTED: &str = "NETWORK_RETRY_EXHAUSTED";
pub const SOURCE_UNAUTHORIZED: &str = "SOURCE_UNAUTHORIZED";
pub const SOURCE_NOT_FOUND: &str = "SOURCE_NOT_FOUND";
pub const DISK_FULL: &str = "DISK_FULL";
pub const PATH_DENIED: &str = "PATH_DENIED";
pub const CHECKSUM_MISMATCH: &str = "CHECKSUM_MISMATCH";
pub const INCOMPLETE_SHARDS: &str = "INCOMPLETE_SHARDS";
pub const SOURCE_CHANGED: &str = "SOURCE_CHANGED";
pub const TEMPLATE_UNSUPPORTED: &str = "TEMPLATE_UNSUPPORTED";
pub const MODEL_IN_USE: &str = "MODEL_IN_USE";
pub const ROOT_MIGRATION_FAILED: &str = "ROOT_MIGRATION_FAILED";

/// A failure that may stop an install operation.
#[derive(Debug, Error)]
pub enum ModelError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),

    #[error(transparent)]
    Manifest(#[from] ManifestError),

    #[error(transparent)]
    Admission(#[from] AdmissionError),

    #[error("model {0:?} is not supported by this build")]
    UnsupportedModel(String),

    /// The manifest needs a stored acceptance for its exact license text.
    #[error("license acceptance is required for {0:?}")]
    LicenseRequired(String),

    /// An acceptance exists but was recorded for another license text.
    #[error("license text changed for {0:?}; accept the bundled text again")]
    LicenseTextChanged(String),

    #[error("the license does not allow this use")]
    LicenseRestricted,

    /// A prerequisite catalog entry is not installed and its operation will not
    /// complete. `catalog_id` names the model the user must install first.
    #[error("dependency {catalog_id:?} is not installed: {reason}")]
    DependencyMissing { catalog_id: String, reason: String },

    #[error("network unreachable: {0}")]
    NetworkOffline(String),

    /// A refused transport policy (non-HTTPS, embedded credentials, bad
    /// redirect). Reported as `NETWORK_OFFLINE` but never retried.
    #[error("transport policy refused: {0}")]
    TransportPolicy(String),

    #[error("network retries exhausted for {member}")]
    NetworkRetryExhausted { member: String },

    #[error("source returned {status} (unauthorized) for {host}")]
    SourceUnauthorized { status: u16, host: String },

    #[error("source returned {status} (not found) for {host}")]
    SourceNotFound { status: u16, host: String },

    /// A server or manifest change invalidated the resume point.
    #[error("source changed for {member}; restarting the file")]
    SourceChanged { member: String },

    #[error("not enough free space: need {required} bytes, {available} available")]
    DiskFull { required: u64, available: u64 },

    #[error("path denied: {path}: {source}")]
    PathDenied {
        path: String,
        #[source]
        source: io::Error,
    },

    #[error("checksum mismatch for {member}")]
    ChecksumMismatch { member: String },

    #[error("the GGUF shard set for {0:?} is incomplete")]
    IncompleteShards(String),

    #[error("the template for {0:?} is not a bundled verified template")]
    TemplateUnsupported(String),

    #[error("model {0} is in use")]
    ModelInUse(String),

    /// Root migration stopped at `stage`; the old root is still authoritative.
    #[error("root migration failed at {stage}: {message}")]
    RootMigrationFailed {
        stage: &'static str,
        message: String,
    },

    #[error("operation {0} was not found")]
    OperationNotFound(uuid::Uuid),

    #[error("no installed model {0}")]
    MissingModel(uuid::Uuid),

    #[error("operation {0} is {1}")]
    OperationConflict(uuid::Uuid, &'static str),

    #[error("another model operation holds the lock for {0}")]
    Locked(String),

    #[error("structure verification failed: {0}")]
    Structure(String),

    #[error("invalid confirmation token or the plan expired")]
    ConfirmationInvalid,

    #[error("the removal plan is stale: references or files changed")]
    ConfirmationStale,

    #[error("unsafe managed path {0}")]
    UnsafePath(String),

    #[error("io error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },

    #[error("install worker failed: {0}")]
    Worker(String),
}

impl ModelError {
    /// Stable code for the IPC boundary and `models://progress`.
    pub fn code(&self) -> &'static str {
        match self {
            ModelError::Catalog(_) | ModelError::Manifest(_) => MANIFEST_INVALID,
            ModelError::Admission(error) => match error {
                AdmissionError::LicenseAcceptanceRequired
                | AdmissionError::LicenseAcceptanceMismatch { .. }
                | AdmissionError::LicenseTextChanged { .. } => LICENSE_REQUIRED,
                AdmissionError::RegionRestricted
                | AdmissionError::PrivateUseDeclarationRequired => LICENSE_RESTRICTED,
                _ => MANIFEST_INVALID,
            },
            ModelError::UnsupportedModel(_) => UNSUPPORTED_MODEL,
            ModelError::LicenseRequired(_) | ModelError::LicenseTextChanged(_) => LICENSE_REQUIRED,
            ModelError::LicenseRestricted => LICENSE_RESTRICTED,
            ModelError::DependencyMissing { .. } => DEPENDENCY_MISSING,
            ModelError::NetworkOffline(_) | ModelError::TransportPolicy(_) => NETWORK_OFFLINE,
            ModelError::NetworkRetryExhausted { .. } => NETWORK_RETRY_EXHAUSTED,
            ModelError::SourceUnauthorized { .. } => SOURCE_UNAUTHORIZED,
            ModelError::SourceNotFound { .. } => SOURCE_NOT_FOUND,
            ModelError::SourceChanged { .. } => SOURCE_CHANGED,
            ModelError::DiskFull { .. } => DISK_FULL,
            ModelError::PathDenied { .. } => PATH_DENIED,
            ModelError::ChecksumMismatch { .. } => CHECKSUM_MISMATCH,
            ModelError::IncompleteShards(_) => INCOMPLETE_SHARDS,
            ModelError::TemplateUnsupported(_) => TEMPLATE_UNSUPPORTED,
            ModelError::ModelInUse(_) => MODEL_IN_USE,
            ModelError::RootMigrationFailed { .. } => ROOT_MIGRATION_FAILED,
            ModelError::OperationNotFound(_)
            | ModelError::OperationConflict(..)
            | ModelError::MissingModel(_) => MANIFEST_INVALID,
            ModelError::Locked(_) => MODEL_IN_USE,
            ModelError::Structure(_) => UNSUPPORTED_MODEL,
            ModelError::ConfirmationInvalid | ModelError::ConfirmationStale => SOURCE_CHANGED,
            ModelError::UnsafePath(_) => PATH_DENIED,
            ModelError::Io { .. } => PATH_DENIED,
            ModelError::Worker(_) => UNSUPPORTED_MODEL,
        }
    }

    /// Whether retrying the same operation can succeed without changing choices.
    pub fn retryable(&self) -> bool {
        match self {
            ModelError::NetworkOffline(_)
            | ModelError::NetworkRetryExhausted { .. }
            | ModelError::DiskFull { .. }
            | ModelError::RootMigrationFailed { .. }
            | ModelError::Io { .. } => true,
            ModelError::Admission(AdmissionError::LicenseAcceptanceMismatch { .. })
            | ModelError::Admission(AdmissionError::LicenseTextChanged { .. })
            | ModelError::LicenseTextChanged(_) => true,
            _ => false,
        }
    }

    /// Localised message key. The UI resolves the display text.
    pub fn message_key(&self) -> String {
        format!("model.error.{}", self.code().to_ascii_lowercase())
    }

    /// The prerequisite catalog id this failure is about, when it is about one.
    pub fn dependency_catalog_id(&self) -> Option<&str> {
        match self {
            ModelError::DependencyMissing { catalog_id, .. } => Some(catalog_id),
            _ => None,
        }
    }

    /// Buttons the UI may offer for this failure. Empty means "show only the
    /// error"; there is never an "ignore checksum" action.
    pub fn action_ids(&self) -> Vec<&'static str> {
        match self.code() {
            NETWORK_OFFLINE | NETWORK_RETRY_EXHAUSTED => vec![
                "model.resume",
                "model.configure_network",
                "model.import_offline",
            ],
            SOURCE_UNAUTHORIZED | SOURCE_NOT_FOUND => {
                vec!["model.choose_source", "model.configure_network"]
            }
            DISK_FULL => vec!["model.cleanup", "model.choose_root"],
            PATH_DENIED => vec!["model.choose_root"],
            CHECKSUM_MISMATCH => vec!["model.retry_from_source", "model.verify"],
            LICENSE_REQUIRED => vec!["model.accept_license", "model.choose_model"],
            LICENSE_RESTRICTED => vec!["model.choose_model"],
            MODEL_IN_USE => vec!["model.stop_jobs", "model.unbind_provider"],
            ROOT_MIGRATION_FAILED => vec!["model.choose_root", "model.retry"],
            MANIFEST_INVALID | UNSUPPORTED_MODEL | INCOMPLETE_SHARDS => {
                vec!["model.choose_model", "model.upgrade"]
            }
            TEMPLATE_UNSUPPORTED => vec!["model.choose_model"],
            _ => Vec::new(),
        }
    }

    /// Maps the sibling import module's stable code string onto a typed error so
    /// the manager and the event stream never re-derive a code.
    pub fn from_import_code(code: &str, detail: String) -> ModelError {
        match code {
            UNSUPPORTED_MODEL => ModelError::UnsupportedModel(detail),
            TEMPLATE_UNSUPPORTED => ModelError::TemplateUnsupported(detail),
            INCOMPLETE_SHARDS => ModelError::IncompleteShards(detail),
            SOURCE_CHANGED => ModelError::SourceChanged { member: detail },
            LICENSE_REQUIRED => ModelError::LicenseRequired(detail),
            DISK_FULL => ModelError::DiskFull {
                required: 0,
                available: 0,
            },
            CHECKSUM_MISMATCH => ModelError::ChecksumMismatch { member: detail },
            PATH_DENIED => ModelError::PathDenied {
                path: detail,
                source: io::Error::new(io::ErrorKind::PermissionDenied, "import path denied"),
            },
            _ => ModelError::Manifest(ManifestError::InvalidMember {
                path: "import".to_string(),
                reason: "import rejected by code",
            }),
        }
    }

    pub(crate) fn transport(detail: impl Into<String>) -> ModelError {
        ModelError::TransportPolicy(detail.into())
    }

    pub(crate) fn io(path: impl AsRef<std::path::Path>, source: io::Error) -> ModelError {
        ModelError::Io {
            path: path.as_ref().display().to_string(),
            source,
        }
    }

    pub(crate) fn denied(path: impl AsRef<std::path::Path>, source: io::Error) -> ModelError {
        ModelError::PathDenied {
            path: path.as_ref().display().to_string(),
            source,
        }
    }
}

impl From<serde_json::Error> for ModelError {
    fn from(error: serde_json::Error) -> Self {
        ModelError::Worker(format!("invalid install state JSON: {error}"))
    }
}

impl From<uuid::Error> for ModelError {
    fn from(error: uuid::Error) -> Self {
        ModelError::Worker(error.to_string())
    }
}

impl From<chrono::ParseError> for ModelError {
    fn from(error: chrono::ParseError) -> Self {
        ModelError::Worker(error.to_string())
    }
}
