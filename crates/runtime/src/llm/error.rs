//! Typed failures from the LLM runtime.
//!
//! No variant carries a prompt, an API key, a header value or a provider
//! response body. Those never leave the adapter, so they cannot leak into a Job
//! error, a log line or a diagnostics record. Callers map a failure to
//! [`ErrorCode`] with [`LlmError::code`] and feed the scheduler's bounded
//! recovery policy with [`LlmError::failure_class`].

use transly_core::ErrorCode;

/// Which backend produced the failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Local,
    Cloud,
}

/// Why a model answer was rejected. The answer text itself is never retained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidOutput {
    /// The answer was not the demanded JSON object.
    NotJson,
    /// No translation entries were present.
    MissingTranslations,
    /// An entry used a segment id that was not requested.
    UnknownSegment,
    /// A requested id appeared more than once.
    DuplicateSegment,
    /// A requested id had no entry.
    MissingSegment,
    /// An entry translated a segment to empty text.
    EmptyText,
}

/// Why a cloud transport failed below the HTTP layer, so the reason is worth
/// surfacing: a dead proxy is a different repair from an unresolved host, and a
/// dropped read is different again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportFailure {
    /// The TCP connect was refused or reset. A listener is missing, which a
    /// dead proxy also produces.
    ConnectionRefused,
    /// The host name could not be resolved.
    Dns,
    /// The connection dropped or the response read failed mid-stream, even
    /// after a status line arrived.
    Io,
}

/// Deterministic local lifecycle failures. None of these is worth an automatic
/// restart, and none of them downloads a model or reaches the cloud.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalFailure {
    /// The guarded child could not be spawned or adopted.
    Spawn,
    /// The guard rejected the launch descriptor.
    GuardRejected,
    /// The process died before `/health` reported ready.
    GuardExited,
    /// `/health` never reported ready inside the 90 s startup deadline.
    HealthDeadline,
    /// `/props` disagreed with the requested ctx, template or model.
    PropsMismatch,
    /// The llama-server executable is missing or not executable.
    MissingExecutable,
    /// The model file is missing, not a file, or not a GGUF.
    MissingModel,
    /// The served model has no chat template.
    MissingTemplate,
    /// The endpoint shape is unusable for this platform.
    InvalidEndpoint,
    /// Another Job is using the loaded runtime; stop or wait before switching.
    Busy,
    /// The rolling restart budget for this model is exhausted.
    CircuitOpen,
    /// The child was stopped but the endpoint still answers.
    EndpointStillLive,
    /// The server refused a request with this HTTP status.
    Request(u16),
}

/// How a failure feeds the scheduler's bounded recovery policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    /// Never retried automatically: bad input, bad descriptor, missing asset.
    Deterministic,
    /// The ordinary crash budget applies.
    Ordinary,
    /// The fixed OOM chain applies (`16-model-manager.md` §8).
    OutOfMemory,
}

#[derive(Debug)]
pub enum LlmError {
    /// The caller's request or provider profile is unusable.
    InvalidRequest(&'static str),
    /// Cloud is off, the profile is not the selected one, or it is disabled.
    ProviderDisabled,
    /// This build speaks `llama-server`, `anthropic-messages` and the two
    /// machine-translation protocols (`google-translate`, `azure-translator`).
    UnsupportedProtocol,
    UnsupportedCapability(&'static str),
    /// The selected cloud profile needs a credential and none was supplied.
    MissingCredential,
    /// The provider answered 401/403.
    CredentialRejected,
    /// A provider HTTP failure. Status only, never the body.
    CloudStatus(u16),
    InvalidOutput {
        origin: Origin,
        invalid: InvalidOutput,
    },
    /// The remote base URL is not an acceptable endpoint.
    InvalidBaseUrl,
    Timeout {
        origin: Origin,
    },
    Transport {
        origin: Origin,
        failure: TransportFailure,
    },
    Protocol {
        origin: Origin,
        reason: &'static str,
    },
    Local(LocalFailure),
    /// `out of memory` / device budget exhausted, classified from child logs.
    OutOfMemory,
    Cancelled,
    /// The runtime was already stopped or never reached ready.
    Stopped,
    /// A descriptor or wire message from another process was rejected.
    Guard(&'static str),
    Runtime(&'static str),
    Io(std::io::Error),
}

impl LlmError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidRequest(_)
            | Self::UnsupportedProtocol
            | Self::UnsupportedCapability(_)
            | Self::InvalidBaseUrl => ErrorCode::InvalidArgument,
            Self::ProviderDisabled | Self::MissingCredential => ErrorCode::ProviderDisabled,
            Self::CredentialRejected | Self::CloudStatus(_) => ErrorCode::CloudRequestFailed,
            Self::InvalidOutput { origin, .. }
            | Self::Timeout { origin }
            | Self::Transport { origin, .. }
            | Self::Protocol { origin, .. } => match origin {
                Origin::Cloud => ErrorCode::CloudRequestFailed,
                Origin::Local => ErrorCode::LocalInferenceFailed,
            },
            Self::Local(LocalFailure::MissingExecutable)
            | Self::Local(LocalFailure::MissingModel)
            | Self::Local(LocalFailure::MissingTemplate) => ErrorCode::ModelUnavailable,
            Self::Local(_) | Self::OutOfMemory | Self::Stopped | Self::Guard(_) => {
                ErrorCode::LocalInferenceFailed
            }
            Self::Cancelled => ErrorCode::Cancelled,
            Self::Runtime(_) | Self::Io(_) => ErrorCode::InternalError,
        }
    }

    pub fn failure_class(&self) -> FailureClass {
        match self {
            Self::InvalidRequest(_)
            | Self::UnsupportedProtocol
            | Self::UnsupportedCapability(_)
            | Self::ProviderDisabled
            | Self::MissingCredential
            | Self::CredentialRejected
            | Self::InvalidBaseUrl
            | Self::InvalidOutput { .. }
            | Self::Cancelled
            | Self::Stopped
            | Self::Guard(_)
            | Self::Local(
                LocalFailure::Spawn
                | LocalFailure::GuardRejected
                | LocalFailure::PropsMismatch
                | LocalFailure::MissingExecutable
                | LocalFailure::MissingModel
                | LocalFailure::MissingTemplate
                | LocalFailure::InvalidEndpoint
                | LocalFailure::Busy
                | LocalFailure::CircuitOpen
                | LocalFailure::EndpointStillLive,
            ) => FailureClass::Deterministic,
            Self::OutOfMemory => FailureClass::OutOfMemory,
            _ => FailureClass::Ordinary,
        }
    }

    /// Whether one more attempt of the same request could clear the failure.
    /// Only cloud transport failures qualify: an HTTP status or a malformed
    /// answer is deterministic for the same request, so the transport retry
    /// budget is not spent on it. A timeout is transient, but the retry loop
    /// re-checks the shared deadline first, so a timeout that already consumed
    /// the budget has no attempt left.
    pub fn is_transient_transport(&self) -> bool {
        matches!(
            self,
            Self::Timeout {
                origin: Origin::Cloud
            } | Self::Transport {
                origin: Origin::Cloud,
                ..
            }
        )
    }

    /// A static, log-safe reason. Never interpolates provider or model text.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::InvalidRequest(reason) => reason,
            Self::ProviderDisabled => "provider disabled",
            Self::UnsupportedProtocol => "unsupported protocol",
            Self::UnsupportedCapability(capability) => capability,
            Self::MissingCredential => "missing credential",
            Self::CredentialRejected => "credential rejected",
            Self::CloudStatus(_) => "cloud status",
            Self::InvalidOutput { .. } => "invalid model output",
            Self::InvalidBaseUrl => "invalid base url",
            Self::Timeout { .. } => "timeout",
            Self::Transport { failure, .. } => match failure {
                TransportFailure::ConnectionRefused => "connection refused",
                TransportFailure::Dns => "dns resolution failed",
                TransportFailure::Io => "connection interrupted",
            },
            Self::Protocol { reason, .. } => reason,
            Self::Local(failure) => match failure {
                LocalFailure::Spawn => "local spawn",
                LocalFailure::GuardRejected => "guard rejected",
                LocalFailure::GuardExited => "local runtime exited",
                LocalFailure::HealthDeadline => "health deadline",
                LocalFailure::PropsMismatch => "props mismatch",
                LocalFailure::MissingExecutable => "missing executable",
                LocalFailure::MissingModel => "missing model",
                LocalFailure::MissingTemplate => "missing chat template",
                LocalFailure::InvalidEndpoint => "invalid endpoint",
                LocalFailure::Busy => "local runtime busy",
                LocalFailure::CircuitOpen => "local runtime circuit open",
                LocalFailure::EndpointStillLive => "endpoint still live",
                LocalFailure::Request(_) => "local request rejected",
            },
            Self::OutOfMemory => "out of memory",
            Self::Cancelled => "cancelled",
            Self::Stopped => "runtime stopped",
            Self::Guard(reason) => reason,
            Self::Runtime(reason) => reason,
            Self::Io(_) => "io",
        }
    }
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CloudStatus(status) => write!(formatter, "{} (HTTP {status})", self.reason()),
            Self::Local(LocalFailure::Request(status)) => {
                write!(formatter, "{} (HTTP {status})", self.reason())
            }
            Self::InvalidOutput { origin, invalid } => {
                let origin = match origin {
                    Origin::Local => "local",
                    Origin::Cloud => "cloud",
                };
                write!(formatter, "{origin} model output rejected: {invalid:?}")
            }
            Self::Io(error) => write!(formatter, "io: {error}"),
            other => formatter.write_str(other.reason()),
        }
    }
}

impl std::error::Error for LlmError {}

impl From<std::io::Error> for LlmError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
