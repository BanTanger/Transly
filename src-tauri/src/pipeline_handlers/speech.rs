//! Delivered routes for the `speech` pipeline's ASR stages.
//!
//! A recording never starts inference; only after the user stops and the WAV is
//! enqueued as a `job_temp` Asset does the Job reach `vad`/`transcribe`. Those
//! stages run the exact adapter the `audio` pipeline uses ([`crate::pipeline_handlers::asr`]),
//! so the routes here differ only in the `Pipeline::Speech` key. No `partial`
//! events exist: the adapter commits complete cues keyed by absolute
//! millisecond and a stable locator.

use transly_core::{AsrOutput, OutputFormat, Pipeline, Stage};

use crate::pipeline_registry::{
    AsrDispatch, InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Speech,
            Stage::Vad,
            InputSubtype::Audio,
            OutputFormat::None,
        ),
        handler: StageHandler::Vad(vad),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Speech,
            Stage::Transcribe,
            InputSubtype::Audio,
            OutputFormat::None,
        ),
        handler: StageHandler::Transcribe(transcribe),
    },
];

fn vad(call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
    crate::pipeline_handlers::asr::run_stage(call, Stage::Vad)
}

fn transcribe(call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
    crate::pipeline_handlers::asr::run_stage(call, Stage::Transcribe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_routes_target_the_speech_pipeline() {
        for descriptor in ROUTES {
            assert_eq!(descriptor.key.pipeline, Pipeline::Speech);
        }
        assert_eq!(ROUTES.len(), 2);
    }
}
