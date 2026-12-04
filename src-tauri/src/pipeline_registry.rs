//! Fixed Stage registration discovery for the delivered pipelines.
//!
//! Discovery is static and build-time generated. Each capability ticket owns one
//! file under `pipeline_handlers/` and declares its routes there with actual
//! function pointers. `scripts/generate-pipeline-registry.py` scans those fixed
//! local files, checks every symbol, and writes the module table included below.
//! No user path, plugin directory or runtime string is imported.
//!
//! A route key is `(Pipeline, Stage, input_subtype, output_format)`:
//!
//! - `Pipeline` and `Stage` come from `transly_core`, and the Stage must exist in
//!   one of that pipeline's frozen paths;
//! - `input_subtype` is the closed set of input kinds this build can produce.
//!   Only `Text` is delivered today; a later capability ticket adds its value
//!   together with its own handler file, and the generator refuses anything that
//!   is not in this set;
//! - `output_format` comes from `transly_core`.
//!
//! The same Stage may appear on several routes (for example `segment` for text
//! and, later, for cues); the whole key must be unique. Validation rejects a
//! duplicate key, a Stage outside its pipeline, and a handler registered for a
//! Stage it does not implement. An unregistered lookup is `NotImplemented`, never
//! an empty success.

use std::time::Duration;

use transly_core::{
    stage_in_pipeline, Digest, Id, InputRef, JobOptions, Lang, OutputFormat, Pipeline,
    ProviderProfile, SegmentOutput, Stage, TranslateOutput,
};
use transly_runtime::engine::EngineSupervisor;
use transly_runtime::llm::{Backend, CancelToken, ProviderGate, TranslationRequest};

use crate::jobs::StageObserver;

#[path = "pipeline_registry_generated.rs"]
mod generated;

/// Capability-owned handler modules. Each module is declared here by fixed path
/// and exposes `ROUTES`; the generated table below lists the same modules.
pub(crate) mod handlers {
    #[path = "pipeline_handlers/text.rs"]
    pub(crate) mod text;
}

/// Closed input-subtype whitelist. `Text` is the `capture` pipeline's text input
/// (selected text or clipboard); image, page and cue inputs arrive with their own
/// tickets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputSubtype {
    Text,
}

impl InputSubtype {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
        }
    }
}

/// Fixed route key. A Stage may repeat across routes; the full key cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RouteKey {
    pub pipeline: Pipeline,
    pub stage: Stage,
    pub input_subtype: InputSubtype,
    pub output_format: OutputFormat,
}

impl RouteKey {
    pub const fn new(
        pipeline: Pipeline,
        stage: Stage,
        input_subtype: InputSubtype,
        output_format: OutputFormat,
    ) -> Self {
        Self {
            pipeline,
            stage,
            input_subtype,
            output_format,
        }
    }

    pub fn describe(self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.pipeline.as_str(),
            self.stage.as_str(),
            self.input_subtype.as_str(),
            self.output_format.as_str()
        )
    }
}

/// One `segment` unit call. The handler turns this into a typed `engine.run`
/// request; the Job owns ids, fingerprints and the options snapshot.
pub struct SegmentDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub source_text: String,
    pub source_lang: Lang,
    pub deadline: Duration,
}

/// One `translate` unit call. Provider selection, the enabled switch and the
/// credential snapshot are decided by the Job; this module never reads a secret
/// and never falls back from a failing local runtime to the cloud.
pub struct TranslateDispatch<'a> {
    pub key: RouteKey,
    pub request: &'a TranslationRequest,
    pub profile: &'a ProviderProfile,
    pub gate: &'a ProviderGate,
    pub backend: Backend<'a>,
    pub cancel: &'a CancelToken,
    pub observer: &'a mut dyn StageObserver,
}

pub type SegmentHandler =
    for<'a> fn(SegmentDispatch<'a>) -> Result<SegmentOutput, PipelineDispatchError>;
pub type TranslateHandler =
    for<'a> fn(TranslateDispatch<'a>) -> Result<TranslateOutput, PipelineDispatchError>;

#[derive(Clone, Copy)]
pub enum StageHandler {
    Segment(SegmentHandler),
    Translate(TranslateHandler),
}

impl StageHandler {
    pub const fn stage(self) -> Stage {
        match self {
            Self::Segment(_) => Stage::Segment,
            Self::Translate(_) => Stage::Translate,
        }
    }
}

/// One capability-owned route: the key it answers and the actual function.
#[derive(Clone, Copy)]
pub struct RouteDescriptor {
    pub key: RouteKey,
    pub handler: StageHandler,
}

#[derive(Debug)]
pub enum PipelineDispatchError {
    DuplicateRoute(RouteKey),
    StageNotInPipeline(RouteKey),
    HandlerStageMismatch {
        key: RouteKey,
        handler_stage: Stage,
    },
    NotImplemented(RouteKey),
    RegistryInvalid,
    Busy,
    Closed,
    Engine(transly_runtime::engine::EngineError),
    Llm(transly_runtime::llm::LlmError),
    InvalidOutput(&'static str),
}

impl std::fmt::Display for PipelineDispatchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateRoute(key) => {
                write!(formatter, "duplicate pipeline route {}", key.describe())
            }
            Self::StageNotInPipeline(key) => write!(
                formatter,
                "stage {} is not in pipeline {}",
                key.stage.as_str(),
                key.pipeline.as_str()
            ),
            Self::HandlerStageMismatch { key, handler_stage } => write!(
                formatter,
                "handler for {} implements {}",
                key.describe(),
                handler_stage.as_str()
            ),
            Self::NotImplemented(key) => {
                write!(formatter, "pipeline route {} is not implemented", key.describe())
            }
            Self::RegistryInvalid => formatter.write_str("pipeline registry discovery failed"),
            Self::Busy => formatter.write_str("a pipeline unit is still running"),
            Self::Closed => formatter.write_str("pipeline dispatcher is closed"),
            Self::Engine(error) => write!(formatter, "engine segment failed: {error}"),
            Self::Llm(error) => write!(formatter, "translation failed: {error}"),
            Self::InvalidOutput(reason) => write!(formatter, "invalid stage output: {reason}"),
        }
    }
}

impl std::error::Error for PipelineDispatchError {}

/// Validated route table. Construction is the only place discovery is checked;
/// lookup is a small linear scan over the delivered routes.
pub struct PipelineRegistry {
    routes: Vec<RouteDescriptor>,
}

impl PipelineRegistry {
    pub fn from_groups(
        groups: &[&[RouteDescriptor]],
    ) -> Result<Self, PipelineDispatchError> {
        let mut routes: Vec<RouteDescriptor> = Vec::new();
        for descriptor in groups.iter().flat_map(|group| group.iter()) {
            let key = descriptor.key;
            if !stage_in_pipeline(key.pipeline, key.stage) {
                return Err(PipelineDispatchError::StageNotInPipeline(key));
            }
            if descriptor.handler.stage() != key.stage {
                return Err(PipelineDispatchError::HandlerStageMismatch {
                    key,
                    handler_stage: descriptor.handler.stage(),
                });
            }
            if routes.iter().any(|existing| existing.key == key) {
                return Err(PipelineDispatchError::DuplicateRoute(key));
            }
            routes.push(*descriptor);
        }
        Ok(Self { routes })
    }

    /// The delivered registry generated from the capability handler files.
    pub fn builtin() -> Result<Self, PipelineDispatchError> {
        Self::from_groups(generated::HANDLER_ROUTES)
    }

    pub fn resolve(&self, key: RouteKey) -> Option<StageHandler> {
        self.routes
            .iter()
            .find(|descriptor| descriptor.key == key)
            .map(|descriptor| descriptor.handler)
    }

    pub fn keys(&self) -> impl Iterator<Item = RouteKey> + '_ {
        self.routes.iter().map(|descriptor| descriptor.key)
    }
}
