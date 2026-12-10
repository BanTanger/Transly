//! The frozen seam between the canonical Job and the fixed stage dispatcher.
//!
//! `PipelineDispatcher` (owned by the T10 dispatch ticket) implements
//! [`StageDispatch`]. The Job layer owns planning, fingerprints, keyword
//! screening, persistence and state; the dispatcher owns route selection and
//! the actual handler call. No business state lives in the dispatcher, and no
//! stage outside the delivered text routes may return `Ok`.
//!
//! Handlers report provider-call boundaries through [`StageObserver`] so a
//! cancellation can land while the real blocking call is in flight and so the
//! developer driver can observe model calls without reading source text.

use std::time::Duration;

use transly_core::{
    ErrorCode, Id, InputRef, JobOptions, Label, Pipeline, ProviderProfile, Stage, UnitOutput,
    UnitSpec,
};
use transly_runtime::engine::EngineSupervisor;
use transly_runtime::llm::{
    CancelToken, GlossaryEntry, LocalLlmRuntime, ProviderCredential, ProviderGate,
    TranslationRequest,
};

/// The input subtype that picks a handler inside the fixed registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSubtype {
    Text,
    Page,
    Audio,
    Web,
    Video,
}

impl InputSubtype {
    pub fn as_str(self) -> &'static str {
        match self {
            InputSubtype::Text => "text",
            InputSubtype::Page => "page",
            InputSubtype::Audio => "audio",
            InputSubtype::Web => "web",
            InputSubtype::Video => "video",
        }
    }
}

impl std::fmt::Display for InputSubtype {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Everything the translate handler needs to run one real provider call.
pub struct TranslationRun<'a> {
    pub profile: &'a ProviderProfile,
    pub gate: &'a ProviderGate,
    pub credential: Option<&'a ProviderCredential>,
    pub local: Option<&'a LocalLlmRuntime>,
    pub glossary: &'a [GlossaryEntry],
    pub request: &'a TranslationRequest,
    pub cancel: &'a CancelToken,
}

/// One stage invocation. `unit.stage` equals `stage`; a mismatch is a caller
/// bug, not user input.
pub struct StageCall<'a> {
    pub pipeline: Pipeline,
    pub input_subtype: InputSubtype,
    pub stage: Stage,
    pub job_id: &'a Id,
    pub generation: u32,
    pub unit: &'a UnitSpec,
    pub options: &'a JobOptions,
    pub input_refs: &'a [InputRef],
    pub supervisor: &'a EngineSupervisor,
    /// `Some` exactly when `stage == Stage::Translate`.
    pub translation: Option<&'a TranslationRun<'a>>,
    pub observer: &'a mut dyn StageObserver,
    /// Live progress for a stage that can measure itself (download bytes, PDF
    /// pages). `None` keeps the stage indeterminate instead of inventing a
    /// percentage.
    pub progress: Option<&'a mut dyn FnMut(Stage, u64, Option<u64>)>,
}

/// A handler failure with the frozen error shape. The dispatch layer maps its
/// own registry errors here; the Job layer maps `LlmError` itself.
#[derive(Clone, Debug, PartialEq)]
pub struct StageFailure {
    pub code: ErrorCode,
    pub message_key: &'static str,
    pub retryable: bool,
    /// An additive closed domain code (``VL_*``, ``WEB_*``, or ``RT_*``) when a
    /// stage failed with a classified domain rejection; ``None`` for unclassified
    /// text/image/ASR and registry failures.
    pub domain_code: Option<transly_core::DomainCode>,
    /// The missing dependency's stable name (a Python module, an external binary,
    /// or a model id) when the failure is a deterministic install problem;
    /// ``None`` for every other failure.
    pub component: Option<Label>,
}

impl StageFailure {
    pub fn new(code: ErrorCode, message_key: &'static str) -> Self {
        Self {
            code,
            message_key,
            retryable: false,
            domain_code: None,
            component: None,
        }
    }

    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn domain_code(mut self, domain_code: impl Into<transly_core::DomainCode>) -> Self {
        self.domain_code = Some(domain_code.into());
        self
    }

    pub fn missing_component(mut self, component: Label) -> Self {
        self.component = Some(component);
        self
    }
}

/// Where one provider call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelCallOutcome {
    Started,
    Completed,
    Cancelled,
    Failed,
}

/// Provider-call boundary notifications from the real text handler.
pub trait StageObserver {
    fn model_request_started(&mut self, stage: Stage, segment_ids: &[Id], profile_id: &Id);
    fn model_request_finished(
        &mut self,
        stage: Stage,
        outcome: ModelCallOutcome,
        model_label: Option<&str>,
    );
}

/// The fixed dispatcher contract. Implemented by `PipelineDispatcher`.
pub trait StageDispatch: Send + Sync {
    fn dispatch(&self, call: StageCall<'_>) -> Result<UnitOutput, StageFailure>;
}

/// The overall deadline a segment stage gets. The handler owns the final value
/// for its own engine call; this constant documents the expectation.
pub const SEGMENT_STAGE_DEADLINE: Duration = Duration::from_secs(300);
