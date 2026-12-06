//! Delivered text routes for the `capture` pipeline.
//!
//! `segment` runs the real Python engine unit (`Stage::Segment` with the frozen
//! `SegmentUnit` payload) and returns its validated `SegmentOutput`. The engine
//! performs the deterministic split; Rust derives Segment identity from the
//! returned locators.
//!
//! `translate` runs the selected real provider through `transly_runtime::llm`.
//! Python never translates and never receives a credential. A local failure is
//! returned as a local failure; the two adapters are separate calls, so there is
//! no implicit cloud fallback.

use transly_core::{
    EngineRunParams, OutputFormat, Pipeline, SegmentOutput, SegmentUnit, Stage, TranslateOutput,
    TranslateOutputSegment, UnitOutput, UnitPayload, UnitSpec, Validate,
};
use transly_runtime::llm::{self, LlmError, TranslationBatch, TranslationRequest};

use crate::jobs::ModelCallOutcome;
use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, SegmentDispatch, StageHandler,
    TranslateDispatch,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Segment,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Segment(segment),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Translate(translate),
    },
    // Translation is one provider call over text segments, independent of how
    // the source was produced. Every pipeline that commits text segments reuses
    // this route instead of registering a second translator.
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Subtitle,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Translate(translate),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Audio,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Translate(translate),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Translate(translate),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Speech,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Translate(translate),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        ),
        handler: StageHandler::Translate(translate),
    },
];

fn segment(call: SegmentDispatch<'_>) -> Result<SegmentOutput, PipelineDispatchError> {
    let SegmentDispatch {
        supervisor,
        job_id,
        generation,
        unit_key,
        input_fingerprint,
        execution_fingerprint,
        input_refs,
        options,
        source_text,
        source_lang,
        deadline,
        ..
    } = call;
    let unit = UnitSpec {
        stage: Stage::Segment,
        unit_key: unit_key.clone(),
        input_fingerprint: input_fingerprint.clone(),
        execution_fingerprint: execution_fingerprint.clone(),
        payload: UnitPayload::Segment(SegmentUnit {
            source_text,
            source_lang,
        }),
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
        || result.stage != Stage::Segment
    {
        return Err(PipelineDispatchError::InvalidOutput(
            "engine returned another unit's result",
        ));
    }
    let output = match result.result {
        UnitOutput::Segment(output) => output,
        _ => {
            return Err(PipelineDispatchError::InvalidOutput(
                "engine returned a payload for another stage",
            ))
        }
    };
    output
        .validate()
        .map_err(PipelineDispatchError::InvalidOutput)?;
    Ok(output)
}

fn translate(call: TranslateDispatch<'_>) -> Result<TranslateOutput, PipelineDispatchError> {
    let TranslateDispatch {
        request,
        profile,
        gate,
        backend,
        cancel,
        observer,
        ..
    } = call;
    let ids = request
        .segments
        .iter()
        .map(|segment| segment.segment_id.clone())
        .collect::<Vec<_>>();
    observer.model_request_started(Stage::Translate, &ids, &profile.id);
    let mut sink = llm::NoObserver;
    match llm::translate(profile, gate, backend, request, cancel, &mut sink) {
        Ok(batch) => {
            if let Err(error) = check_batch(request, &batch) {
                observer.model_request_finished(Stage::Translate, ModelCallOutcome::Failed, None);
                return Err(error);
            }
            let label = batch.provenance.model_label.clone();
            let output = match translate_output(batch) {
                Ok(output) => output,
                Err(error) => {
                    observer.model_request_finished(
                        Stage::Translate,
                        ModelCallOutcome::Failed,
                        None,
                    );
                    return Err(error);
                }
            };
            observer.model_request_finished(
                Stage::Translate,
                ModelCallOutcome::Completed,
                Some(label.as_str()),
            );
            Ok(output)
        }
        Err(LlmError::Cancelled) => {
            observer.model_request_finished(Stage::Translate, ModelCallOutcome::Cancelled, None);
            Err(PipelineDispatchError::Llm(LlmError::Cancelled))
        }
        Err(error) => {
            observer.model_request_finished(Stage::Translate, ModelCallOutcome::Failed, None);
            Err(PipelineDispatchError::Llm(error))
        }
    }
}

/// The model must answer exactly the requested ids, in order. A foreign or
/// missing id never becomes a successful unit; an empty text is a declined
/// region and is filtered out of the output below, keeping its source.
fn check_batch(
    request: &TranslationRequest,
    batch: &TranslationBatch,
) -> Result<(), PipelineDispatchError> {
    if batch.segments.len() != request.segments.len() {
        return Err(PipelineDispatchError::InvalidOutput(
            "translation covered a different segment count",
        ));
    }
    for (produced, requested) in batch.segments.iter().zip(request.segments.iter()) {
        if produced.segment_id != requested.segment_id {
            return Err(PipelineDispatchError::InvalidOutput(
                "translation ids do not match the request",
            ));
        }
    }
    Ok(())
}

/// Convert a validated provider batch into the frozen `translate` stage payload.
pub(crate) fn translate_output(
    batch: TranslationBatch,
) -> Result<TranslateOutput, PipelineDispatchError> {
    let segments: Vec<TranslateOutputSegment> = batch
        .segments
        .into_iter()
        .filter(|segment| !segment.text.trim().is_empty())
        .map(|segment| TranslateOutputSegment {
            segment_id: segment.segment_id,
            text: segment.text,
        })
        .collect();
    if segments.is_empty() {
        return Err(PipelineDispatchError::InvalidOutput(
            "the model declined every segment",
        ));
    }
    let output = TranslateOutput { segments };
    output
        .validate()
        .map_err(PipelineDispatchError::InvalidOutput)?;
    Ok(output)
}
