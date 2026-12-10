//! The replaceable LLM runtime behind the canonical Job.
//!
//! One typed translation contract ([`TranslationRequest`] → [`TranslationBatch`])
//! is executed by one of two adapters:
//!
//! - [`LocalLlmRuntime`] owns a real `llama-server` child: same-binary guard on
//!   macOS, Job object on Windows, private UDS or loopback HTTP, `/health` and
//!   `/props` verification, streaming decode and a verified stop.
//! - The `anthropic-messages` cloud adapter sends one bounded, cancellable
//!   request with the resolved credential and reads only text blocks.
//! - The `google-translate` and `azure-translator` adapters split the batch into
//!   provider requests inside the service limits and map each returned array
//!   back to its segments by index.
//!
//! The two are separate calls under an exhaustive match: a local failure can
//! never turn into a cloud request, even when cloud is enabled. The scheduler
//! owns the 900 s idle TTL, the restart budget and the OOM chain; this module
//! only starts, reports readiness and proves that a stop released the process.
//!
//! Nothing here downloads a model. A missing executable, model file or chat
//! template is a deterministic failure.

mod cloud;
mod cloud_chat;
mod cloud_mt;
mod error;
pub mod guard;
mod json_out;
mod local;
mod prompt;
mod provider;
mod request;
mod sse;

use std::time::Duration;

pub use cloud::{probe_cloud, vision_text};
pub use error::{FailureClass, InvalidOutput, LlmError, LocalFailure, Origin, TransportFailure};
pub use guard::{is_guard_invocation, run, GUARD_FLAG};
pub use local::{
    HealthState, Liveness, LocalEndpoint, LocalLlmRuntime, LocalRuntimeSpec, RuntimeDiagnostics,
    LIVENESS_MISS_LIMIT, LIVENESS_PROBE_INTERVAL,
};
pub use provider::{ensure_route, translate, Backend, ProviderCredential, ProviderGate};
pub use prompt::{template_sha256 as prompt_template_sha256, TEMPLATE_VERSION};
pub use request::{
    ActualProvenance, CancelToken, ContextSegment, Endpoint, GlossaryEntry, NoObserver,
    TranslatedSegment, TranslationBatch, TranslationObserver, TranslationRequest,
    TranslationSegment, MAX_SEGMENTS,
};

/// No single translation request may outlive this, even when a profile asks for
/// more. It bounds a cancelled worker thread and a stalled socket.
pub(crate) const MAX_REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
