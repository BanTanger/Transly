//! Delivered subtitle routes for the `subtitle` pipeline.
//!
//! The frozen unit contract carries one text payload in and one `SegmentOutput`
//! back, so the subtitle capability runs as the `segment` stage: Rust sends the
//! subtitle document itself as the `SegmentUnit`, the Python engine parses it,
//! splits every cue into sentences and returns candidates whose `origin_locator`
//! names the source cue and sentence. No other subtitle stage is advertised
//! here; a route whose payload cannot travel would be a fake success.
//!
//! Rust re-checks what the engine returns before the Job may commit it:
//! locators must be subtitle addresses, cue times must be valid and ordered, and
//! candidate ranges must be inside the request text and disjoint. A retranslation
//! reuses the same input, so the locators stay identical.

use transly_core::{
    EngineRunParams, OutputFormat, Pipeline, SegmentOutput, SegmentUnit, Stage, UnitOutput,
    UnitPayload, UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, SegmentDispatch, StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[RouteDescriptor {
    key: RouteKey::new(
        Pipeline::Subtitle,
        Stage::Segment,
        InputSubtype::Text,
        OutputFormat::None,
    ),
    handler: StageHandler::Segment(segment),
}];

/// Locator prefix the Python capability emits, versioned so a later format can
/// be told apart instead of guessed at.
const LOCATOR_PREFIX: &str = "subtitle:v1:";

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
            source_text: source_text.clone(),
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
    validate_cues(&source_text, &output)?;
    Ok(output)
}

/// One parsed cue address: `subtitle:v1:<format>:<track>:c<ordinal>:<start>-<end>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CueAddress {
    cue: u32,
    start_ms: u64,
    end_ms: u64,
}

/// Prove the returned candidates describe ordered, valid source cues.
fn validate_cues(source_text: &str, output: &SegmentOutput) -> Result<(), PipelineDispatchError> {
    if output.segments.is_empty() {
        return Err(PipelineDispatchError::InvalidOutput(
            "subtitle parse returned no sentence",
        ));
    }
    let scalars = u32::try_from(source_text.chars().count()).unwrap_or(u32::MAX);
    let mut previous_end = 0u32;
    let mut previous_cue: Option<CueAddress> = None;
    let mut previous_sentence = 0u32;
    for candidate in &output.segments {
        if candidate.source_text.is_empty() {
            return Err(PipelineDispatchError::InvalidOutput(
                "subtitle sentence is empty",
            ));
        }
        if candidate.source_start >= candidate.source_end {
            return Err(PipelineDispatchError::InvalidOutput(
                "subtitle sentence range is empty",
            ));
        }
        if candidate.source_end > scalars {
            return Err(PipelineDispatchError::InvalidOutput(
                "subtitle sentence range leaves the request text",
            ));
        }
        if candidate.source_start < previous_end {
            return Err(PipelineDispatchError::InvalidOutput(
                "subtitle sentence ranges overlap",
            ));
        }
        previous_end = candidate.source_end;
        let (address, sentence) = parse_locator(&candidate.origin_locator)?;
        if address.end_ms <= address.start_ms {
            return Err(PipelineDispatchError::InvalidOutput(
                "subtitle cue has an invalid time range",
            ));
        }
        match previous_cue {
            None => {}
            Some(previous) => {
                if address.cue == previous.cue {
                    if address.start_ms != previous.start_ms || address.end_ms != previous.end_ms
                    {
                        return Err(PipelineDispatchError::InvalidOutput(
                            "one subtitle cue reported two time ranges",
                        ));
                    }
                    if sentence <= previous_sentence {
                        return Err(PipelineDispatchError::InvalidOutput(
                            "subtitle sentence order moved backwards",
                        ));
                    }
                } else {
                    if address.cue < previous.cue {
                        return Err(PipelineDispatchError::InvalidOutput(
                            "subtitle cue order moved backwards",
                        ));
                    }
                    if address.start_ms < previous.end_ms {
                        return Err(PipelineDispatchError::InvalidOutput(
                            "subtitle cues overlap",
                        ));
                    }
                    if sentence != 0 {
                        return Err(PipelineDispatchError::InvalidOutput(
                            "a new subtitle cue does not start at sentence 0",
                        ));
                    }
                }
            }
        }
        previous_cue = Some(address);
        previous_sentence = sentence;
    }
    Ok(())
}

fn parse_locator(locator: &str) -> Result<(CueAddress, u32), PipelineDispatchError> {
    let rest = locator.strip_prefix(LOCATOR_PREFIX).ok_or({
        PipelineDispatchError::InvalidOutput("candidate is not a subtitle locator")
    })?;
    let mut parts = rest.split(':');
    let format = parts.next().unwrap_or_default();
    let track = parts.next().unwrap_or_default();
    let cue = parts.next().unwrap_or_default();
    let times = parts.next().unwrap_or_default();
    let sentence = parts.next().unwrap_or_default();
    if parts.next().is_some()
        || format.is_empty()
        || track.is_empty()
        || !cue.starts_with('c')
        || !sentence.starts_with('s')
    {
        return Err(PipelineDispatchError::InvalidOutput(
            "candidate locator is malformed",
        ));
    }
    let cue: u32 = cue[1..]
        .parse()
        .map_err(|_| PipelineDispatchError::InvalidOutput("candidate cue number is not a number"))?;
    let sentence: u32 = sentence[1..].parse().map_err(|_| {
        PipelineDispatchError::InvalidOutput("candidate sentence number is not a number")
    })?;
    let (start, end) = times
        .split_once('-')
        .ok_or(PipelineDispatchError::InvalidOutput(
            "candidate locator has no time range",
        ))?;
    let start_ms: u64 = start
        .parse()
        .map_err(|_| PipelineDispatchError::InvalidOutput("candidate start is not a number"))?;
    let end_ms: u64 = end
        .parse()
        .map_err(|_| PipelineDispatchError::InvalidOutput("candidate end is not a number"))?;
    Ok((
        CueAddress {
            cue,
            start_ms,
            end_ms,
        },
        sentence,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use transly_core::{Pipeline, SegmentCandidate, Stage};
    use crate::pipeline_registry::{
        PipelineDispatchError, PipelineRegistry, RouteDescriptor, RouteKey, StageHandler,
    };

    fn candidate(locator: &str, text: &str, start: u32, end: u32) -> SegmentCandidate {
        SegmentCandidate {
            origin_locator: locator.to_owned(),
            source_text: text.to_owned(),
            source_start: start,
            source_end: end,
        }
    }

    fn output(candidates: Vec<SegmentCandidate>) -> SegmentOutput {
        SegmentOutput {
            segments: candidates,
        }
    }

    fn stub_segment(_: SegmentDispatch<'_>) -> Result<SegmentOutput, PipelineDispatchError> {
        Err(PipelineDispatchError::RegistryInvalid)
    }

    fn stub_translate(
        _: crate::pipeline_registry::TranslateDispatch<'_>,
    ) -> Result<transly_core::TranslateOutput, PipelineDispatchError> {
        Err(PipelineDispatchError::RegistryInvalid)
    }

    #[test]
    fn delivered_registry_serves_the_subtitle_segment_route() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        let key = RouteKey::new(
            Pipeline::Subtitle,
            Stage::Segment,
            InputSubtype::Text,
            OutputFormat::None,
        );
        let handler = registry.resolve(key).expect("subtitle route");
        assert_eq!(handler.stage(), Stage::Segment);
        assert!(registry.keys().any(|candidate| candidate == key));
        // The text route must survive the subtitle registration.
        assert!(registry
            .resolve(RouteKey::new(
                Pipeline::Capture,
                Stage::Segment,
                InputSubtype::Text,
                OutputFormat::None,
            ))
            .is_some());
    }

    #[test]
    fn a_duplicate_route_is_rejected() {
        let routes: &[RouteDescriptor] = &[
            RouteDescriptor {
                key: RouteKey::new(
                    Pipeline::Subtitle,
                    Stage::Segment,
                    InputSubtype::Text,
                    OutputFormat::None,
                ),
                handler: StageHandler::Segment(stub_segment),
            },
            RouteDescriptor {
                key: RouteKey::new(
                    Pipeline::Subtitle,
                    Stage::Segment,
                    InputSubtype::Text,
                    OutputFormat::None,
                ),
                handler: StageHandler::Segment(stub_segment),
            },
        ];
        match PipelineRegistry::from_groups(&[routes]) {
            Err(PipelineDispatchError::DuplicateRoute(key)) => {
                assert_eq!(key.pipeline, Pipeline::Subtitle);
            }
            Err(other) => panic!("expected a duplicate route rejection, got {other:?}"),
            Ok(_) => panic!("expected a duplicate route rejection, got a valid registry"),
        }
    }

    #[test]
    fn a_stage_outside_the_subtitle_path_is_rejected() {
        let routes: &[RouteDescriptor] = &[RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Subtitle,
                Stage::Vad,
                InputSubtype::Text,
                OutputFormat::None,
            ),
            handler: StageHandler::Segment(stub_segment),
        }];
        assert!(matches!(
            PipelineRegistry::from_groups(&[routes]),
            Err(PipelineDispatchError::StageNotInPipeline(_))
        ));
    }

    #[test]
    fn a_handler_for_another_stage_is_rejected() {
        let routes: &[RouteDescriptor] = &[RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Subtitle,
                Stage::Segment,
                InputSubtype::Text,
                OutputFormat::None,
            ),
            handler: StageHandler::Translate(stub_translate),
        }];
        assert!(matches!(
            PipelineRegistry::from_groups(&[routes]),
            Err(PipelineDispatchError::HandlerStageMismatch { .. })
        ));
    }

    #[test]
    fn an_undelivered_subtitle_stage_is_not_found() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        assert!(registry
            .resolve(RouteKey::new(
                Pipeline::Subtitle,
                Stage::ParseSubtitle,
                InputSubtype::Text,
                OutputFormat::None,
            ))
            .is_none());
        assert!(registry
            .resolve(RouteKey::new(
                Pipeline::Subtitle,
                Stage::Export,
                InputSubtype::Text,
                OutputFormat::Srt,
            ))
            .is_none());
    }

    #[test]
    fn a_valid_engine_result_is_accepted() {
        let source = "1\n00:00:01,200 --> 00:00:03,400\n明日起きます。今日は晴れです。\n";
        let segments = output(vec![
            candidate("subtitle:v1:srt:srt:c1:1200-3400:s0", "明日起きます。", 24, 31),
            candidate("subtitle:v1:srt:srt:c1:1200-3400:s1", "今日は晴れです。", 31, 38),
        ]);
        assert!(validate_cues(source, &segments).is_ok());
    }

    #[test]
    fn overlapping_cue_times_are_rejected() {
        let source = "cue one cue two";
        let segments = output(vec![
            candidate("subtitle:v1:srt:srt:c1:0-2000:s0", "cue one", 0, 7),
            candidate("subtitle:v1:srt:srt:c2:1000-3000:s0", "cue two", 8, 15),
        ]);
        assert!(matches!(
            validate_cues(source, &segments),
            Err(PipelineDispatchError::InvalidOutput(reason)) if reason.contains("overlap")
        ));
    }

    #[test]
    fn a_range_outside_the_request_text_is_rejected() {
        let source = "short";
        let segments = output(vec![candidate(
            "subtitle:v1:srt:srt:c1:0-2000:s0",
            "short",
            0,
            99,
        )]);
        assert!(validate_cues(source, &segments).is_err());
    }

    #[test]
    fn a_foreign_locator_is_rejected() {
        let source = "text";
        let segments = output(vec![candidate("text:0-4", "text", 0, 4)]);
        assert!(validate_cues(source, &segments).is_err());
    }

    #[test]
    fn an_empty_result_is_rejected() {
        let segments = output(Vec::new());
        assert!(validate_cues("none", &segments).is_err());
    }
}
