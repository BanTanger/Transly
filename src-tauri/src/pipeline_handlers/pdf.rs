//! Delivered PDF routes for the `capture` pipeline.
//!
//! `render_pages` runs the real Python PDF capability through the engine. The
//! frozen unit contract carries no PDF payload, so the stage runs on the
//! granted source path the Job layer materialized into the workspace manifest
//! (`pdf-<job>.json`); Rust forwards the empty unit envelope and the engine
//! resolves the source, classifies each page (born-digital, scanned or mixed),
//! extracts and normalizes the text layer, assembles cross-page sentences and
//! renders the page images the OCR stages consume. A missing PDF library is a
//! classified pause reported through the engine, never a fabricated page.

use transly_core::{
    EmptyPayload, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RenderPagesDispatch, RouteDescriptor, RouteKey,
    StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[RouteDescriptor {
    key: RouteKey::new(
        Pipeline::Capture,
        Stage::RenderPages,
        InputSubtype::Page,
        OutputFormat::None,
    ),
    handler: StageHandler::RenderPages(render_pages),
}];

fn render_pages(call: RenderPagesDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::RenderPages)
}

/// Forward one PDF unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: RenderPagesDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let RenderPagesDispatch {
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
        UnitOutput::Empty(_) => Ok(EmptyPayload {}),
        _ => Err(PipelineDispatchError::InvalidOutput(
            "engine returned a payload for another stage",
        )),
    }
}
