//! Delivered web routes for the `web_link` pipeline.
//!
//! `resolve_link`, `extract_web` and `fetch_images` run the real Python web
//! capability through the engine. The frozen unit contract carries no payload,
//! so these stages run on the URL the Job layer materialized into the engine
//! workspace (`web-<job>.json`); Rust forwards the empty unit envelope and the
//! engine validates the public target, extracts the ordered body (rendering
//! JavaScript pages in a fresh isolated context when the static body is empty)
//! and downloads the body images. A private target, login wall or missing
//! browser is a classified pause reported through the engine, never a
//! fabricated body; a failed image records an `ASSET_MISSING` warning.

use transly_core::{
    EmptyPayload, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler, WebDispatch,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::ResolveLink,
            InputSubtype::Web,
            OutputFormat::None,
        ),
        handler: StageHandler::ResolveLink(resolve_link),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::ExtractWeb,
            InputSubtype::Web,
            OutputFormat::None,
        ),
        handler: StageHandler::ExtractWeb(extract_web),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::FetchImages,
            InputSubtype::Web,
            OutputFormat::None,
        ),
        handler: StageHandler::FetchImages(fetch_images),
    },
];

fn resolve_link(call: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ResolveLink)
}

fn extract_web(call: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ExtractWeb)
}

fn fetch_images(call: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::FetchImages)
}

/// Forward one web unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: WebDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let WebDispatch {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline_registry::{PipelineRegistry, RouteKey};

    fn stub_web(_: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
        Err(PipelineDispatchError::RegistryInvalid)
    }

    fn route(stage: Stage) -> RouteDescriptor {
        RouteDescriptor {
            key: RouteKey::new(
                Pipeline::WebLink,
                stage,
                InputSubtype::Web,
                OutputFormat::None,
            ),
            handler: match stage {
                Stage::ResolveLink => StageHandler::ResolveLink(stub_web),
                Stage::ExtractWeb => StageHandler::ExtractWeb(stub_web),
                Stage::FetchImages => StageHandler::FetchImages(stub_web),
                _ => unreachable!("web test route"),
            },
        }
    }

    #[test]
    fn delivered_registry_serves_the_web_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        for stage in [Stage::ResolveLink, Stage::ExtractWeb, Stage::FetchImages] {
            let handler = registry
                .resolve(RouteKey::new(
                    Pipeline::WebLink,
                    stage,
                    InputSubtype::Web,
                    OutputFormat::None,
                ))
                .expect("web route");
            assert_eq!(handler.stage(), stage);
        }
    }

    #[test]
    fn a_web_stage_outside_web_link_is_rejected() {
        let routes: &[RouteDescriptor] = &[RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Capture,
                Stage::ExtractWeb,
                InputSubtype::Web,
                OutputFormat::None,
            ),
            handler: StageHandler::ExtractWeb(stub_web),
        }];
        assert!(matches!(
            PipelineRegistry::from_groups(&[routes]),
            Err(PipelineDispatchError::StageNotInPipeline(_))
        ));
    }

    #[test]
    fn a_duplicate_web_route_is_rejected() {
        let routes: &[RouteDescriptor] = &[
            route(Stage::ResolveLink),
            route(Stage::ResolveLink),
        ];
        assert!(matches!(
            PipelineRegistry::from_groups(&[routes]),
            Err(PipelineDispatchError::DuplicateRoute(_))
        ));
    }
}
