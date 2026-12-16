//! Typed failures for the job layer.
//!
//! Everything that reaches a caller is the frozen [`transly_core::ApiError`]
//! shape: a closed `ErrorCode`, a stable `message_key` and a retry flag. Job
//! errors additionally carry the stage, which is stored on `Job.error`.

use transly_core::{
    ApiError, ErrorCode, Label, ModelDownloadConsent, ModelInstallError, Stage,
};

/// A failure with the exact boundary shape. `message_key` is a static label,
/// never a provider response, a path or source text.
#[derive(Clone, Debug, PartialEq)]
pub struct JobFailure {
    pub code: ErrorCode,
    pub message_key: &'static str,
    pub retryable: bool,
    pub stage: Option<Stage>,
    /// An additive closed domain code (``VL_*`` or ``WEB_*``) when a stage failed
    /// with a domain rejection; ``None`` otherwise.
    pub domain_code: Option<transly_core::DomainCode>,
    /// The missing dependency's stable name (a Python module, an external binary,
    /// or a model id); ``None`` when the failure names no single component.
    pub component: Option<Label>,
    pub model_download: Option<ModelDownloadConsent>,
    pub model_install_error: Option<ModelInstallError>,
}

impl JobFailure {
    pub fn new(code: ErrorCode, message_key: &'static str, retryable: bool) -> Self {
        Self {
            code,
            message_key,
            retryable,
            stage: None,
            domain_code: None,
            component: None,
            model_download: None,
            model_install_error: None,
        }
    }

    pub fn at_stage(mut self, stage: Stage) -> Self {
        self.stage = Some(stage);
        self
    }

    pub fn domain_code(mut self, code: impl Into<transly_core::DomainCode>) -> Self {
        self.domain_code = Some(code.into());
        self
    }

    pub fn missing_component(mut self, component: Label) -> Self {
        self.component = Some(component);
        self
    }

    pub(crate) fn waits_for_model(&self) -> bool {
        self.model_download.is_some() || self.model_install_error.is_some()
    }

    pub fn model_download(mut self, consent: ModelDownloadConsent) -> Self {
        self.model_download = Some(consent);
        self
    }

    pub fn model_install_error(mut self, detail: ModelInstallError) -> Self {
        self.model_install_error = Some(detail);
        self
    }

    pub fn invalid(message_key: &'static str) -> Self {
        Self::new(ErrorCode::InvalidArgument, message_key, false)
    }

    pub fn not_found(message_key: &'static str) -> Self {
        Self::new(ErrorCode::NotFound, message_key, false)
    }

    pub fn conflict(message_key: &'static str) -> Self {
        Self::new(ErrorCode::RevisionConflict, message_key, false)
    }

    pub fn to_api(&self) -> ApiError {
        ApiError {
            code: self.code,
            message_key: Label::try_from(self.message_key.to_owned())
                .unwrap_or_else(|_| Label::try_from("error.internal".to_owned()).expect("static")),
            retryable: self.retryable,
            detail: None,
        }
    }
}

pub fn api_error(code: ErrorCode, message_key: &'static str, retryable: bool) -> ApiError {
    JobFailure::new(code, message_key, retryable).to_api()
}

impl From<JobFailure> for ApiError {
    fn from(failure: JobFailure) -> Self {
        failure.to_api()
    }
}

impl From<transly_store::StoreError> for JobFailure {
    fn from(error: transly_store::StoreError) -> Self {
        let key = match error {
            transly_store::StoreError::CursorStale => "error.cursor_stale",
            transly_store::StoreError::RevisionConflict => "error.revision_conflict",
            transly_store::StoreError::NotFound(_) => "error.not_found",
            transly_store::StoreError::InvalidEntity { .. }
            | transly_store::StoreError::InvalidArgument(_) => "error.invalid_argument",
            transly_store::StoreError::StorageFull => "error.storage_full",
            transly_store::StoreError::DatabaseTooNew { .. } => "error.database_too_new",
            transly_store::StoreError::WriterStopped => "error.storage_stopped",
            _ => "error.storage_error",
        };
        JobFailure::new(error.code(), key, false)
    }
}

impl From<transly_runtime::llm::LlmError> for JobFailure {
    fn from(error: transly_runtime::llm::LlmError) -> Self {
        let retryable = matches!(
            error.failure_class(),
            transly_runtime::llm::FailureClass::Ordinary
        ) || matches!(
            error.failure_class(),
            transly_runtime::llm::FailureClass::OutOfMemory
        );
        use transly_runtime::llm::{Origin as LlmOrigin, TransportFailure};
        // The code stays the frozen coarse `ErrorCode`; the message key carries
        // the fine, actionable reason a failure card and a remedy read.
        let key = match &error {
            transly_runtime::llm::LlmError::MissingCredential => "error.provider_missing_secret",
            transly_runtime::llm::LlmError::CredentialRejected => "error.cloud_credential_rejected",
            transly_runtime::llm::LlmError::CloudStatus(_) => "error.cloud_http_status",
            transly_runtime::llm::LlmError::Timeout {
                origin: LlmOrigin::Cloud,
            } => "error.cloud_timeout",
            transly_runtime::llm::LlmError::Transport {
                origin: LlmOrigin::Cloud,
                failure,
            } => match failure {
                TransportFailure::ConnectionRefused => "error.cloud_connection_refused",
                TransportFailure::Dns => "error.cloud_dns",
                TransportFailure::Io => "error.cloud_network",
            },
            transly_runtime::llm::LlmError::InvalidOutput {
                origin: LlmOrigin::Cloud,
                ..
            }
            | transly_runtime::llm::LlmError::Protocol {
                origin: LlmOrigin::Cloud,
                ..
            } => "error.cloud_bad_response",
            _ => match error.code() {
                ErrorCode::ProviderDisabled => "error.provider_disabled",
                ErrorCode::ModelUnavailable => "error.model_unavailable",
                ErrorCode::LocalInferenceFailed => "error.local_inference_failed",
                ErrorCode::CloudRequestFailed => "error.cloud_request_failed",
                ErrorCode::Cancelled => "error.cancelled",
                ErrorCode::InvalidArgument => "error.invalid_argument",
                ErrorCode::InternalError => "error.internal",
                _ => "error.local_inference_failed",
            },
        };
        JobFailure::new(error.code(), key, retryable)
    }
}
