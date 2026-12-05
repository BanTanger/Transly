//! Delivered image routes for the `capture` pipeline.
//!
//! `repair_image`, `typeset` and `export` run the real Python image capability
//! through the engine. The frozen unit contract carries no image payload, so
//! these stages run on the page state the Job layer materialized into the
//! engine workspace (`page-<job>.json`); Rust forwards the empty unit envelope
//! and the engine resolves the granted image, its OCR blocks, the per-block
//! translations and the keyword-blocked decision, then erases, typesets and
//! exports. A missing LaMa weight is a classified pause reported through the
//! engine, never a fabricated clean plate or a color-fill fallback.

use transly_core::{
    EmptyPayload, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    ImageDispatch, InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::RepairImage,
            InputSubtype::Page,
            OutputFormat::None,
        ),
        handler: StageHandler::RepairImage(repair_image),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Typeset,
            InputSubtype::Page,
            OutputFormat::None,
        ),
        handler: StageHandler::Typeset(typeset),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Export,
            InputSubtype::Page,
            OutputFormat::Png,
        ),
        handler: StageHandler::Export(export),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Export,
            InputSubtype::Page,
            OutputFormat::Webp,
        ),
        handler: StageHandler::Export(export),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Export,
            InputSubtype::Page,
            OutputFormat::Pdf,
        ),
        handler: StageHandler::Export(export),
    },
];

fn repair_image(call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::RepairImage)
}

fn typeset(call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::Typeset)
}

fn export(call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::Export)
}

/// Forward one image unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: ImageDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let ImageDispatch {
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
