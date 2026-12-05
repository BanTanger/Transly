//! Delivered OCR routes for the `capture` pipeline.
//!
//! `detect_text` and `ocr` run the real Python OCR adapter through the engine.
//! Rust only forwards the frozen unit envelope (``EmptyPayload``); the engine
//! resolves the granted image and model assets and performs detection and
//! recognition. A missing model, low confidence or empty recognition is handled
//! by the engine, never by fabricating a region or a translation here.

use transly_core::{
    EmptyPayload, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, OcrDispatch, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::DetectText,
            InputSubtype::Page,
            OutputFormat::None,
        ),
        handler: StageHandler::DetectText(detect_text),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Ocr,
            InputSubtype::Page,
            OutputFormat::None,
        ),
        handler: StageHandler::Ocr(ocr),
    },
];

fn detect_text(call: OcrDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::DetectText)
}

fn ocr(call: OcrDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::Ocr)
}

/// Forward one OCR unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: OcrDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let OcrDispatch {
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
