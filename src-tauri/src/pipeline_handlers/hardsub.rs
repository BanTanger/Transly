//! Delivered hardsub routes for the `video_link` pipeline (T35).
//!
//! The picture branch forwards the same frozen envelope as the video stages:
//! the region, media path and probe identity travel through the ``video`` input
//! ref and the engine workspace, never a payload. Each stage returns an empty
//! output, so a route that cannot travel a payload is never advertised as a
//! fabricated success. The engine owns the region manifest, the in-memory frame
//! sampling and the pure merge; this module only routes the frozen Stage.

use transly_core::{
    EmptyPayload, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler, VideoDispatch,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::DetectRegion,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::DetectRegion(detect_region),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::SampleFrames,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::SampleFrames(sample_frames),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::OcrHardsub,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::OcrHardsub(ocr_hardsub),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::MergeCues,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::MergeCues(merge_cues),
    },
];

fn detect_region(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::DetectRegion)
}

fn sample_frames(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::SampleFrames)
}

fn ocr_hardsub(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::OcrHardsub)
}

fn merge_cues(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::MergeCues)
}

/// Forward one hardsub unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: VideoDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let VideoDispatch {
        supervisor,
        job_id,
        generation,
        unit_key,
        input_fingerprint,
        execution_fingerprint,
        input_refs,
        options,
        deadline,
        ..
    } = call;
    let unit = UnitSpec {
        stage,
        unit_key: unit_key.clone(),
        input_fingerprint: input_fingerprint.clone(),
        execution_fingerprint: execution_fingerprint.clone(),
        payload: UnitPayload::Empty(EmptyPayload {}),
    };
    let params = EngineRunParams {
        job_id: job_id.clone(),
        generation,
        input_refs,
        options,
        unit,
    };
    let result = supervisor
        .run(params, deadline)
        .map_err(PipelineDispatchError::Engine)?;
    result
        .validate()
        .map_err(PipelineDispatchError::InvalidOutput)?;
    if result.job_id != job_id
        || result.generation != generation
        || result.unit_key != unit_key
        || result.stage != stage
    {
        return Err(PipelineDispatchError::InvalidOutput(
            "engine returned another unit's result",
        ));
    }
    match result.result {
        UnitOutput::Empty(output) => Ok(output),
        _ => Err(PipelineDispatchError::InvalidOutput(
            "engine returned a payload for another stage",
        )),
    }
}
