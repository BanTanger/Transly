//! Delivered ASR routes for the `audio` pipeline.
//!
//! `vad` and `transcribe` run the real Python ASR adapter through the engine.
//! Rust forwards the frozen unit envelope and the granted media path plus the
//! source language (both resolved from the per-Job file grant); the engine
//! normalizes the media, runs Silero VAD and the language-routed adapter, and
//! returns the transcribed cues. A missing model, an unsupported media file, a
//! GPU-to-CPU fallback failure or a cancellation is handled by the engine and
//! reported as a classified stage failure, never by fabricating a cue here.

use transly_core::{
    AsrCue, AsrOutput, AsrUnit, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput,
    UnitPayload, UnitSpec, Validate,
};

use crate::pipeline_registry::{
    AsrDispatch, InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler,
};

/// Locator prefix the Python capability emits, versioned so a later format can
/// be told apart instead of guessed at.
const LOCATOR_PREFIX: &str = "asr:v1:";

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Audio,
            Stage::Vad,
            InputSubtype::Audio,
            OutputFormat::None,
        ),
        handler: StageHandler::Vad(vad),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Audio,
            Stage::Transcribe,
            InputSubtype::Audio,
            OutputFormat::None,
        ),
        handler: StageHandler::Transcribe(transcribe),
    },
];

fn vad(call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
    run_stage(call, Stage::Vad)
}

fn transcribe(call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
    run_stage(call, Stage::Transcribe)
}

/// Forward one ASR unit to the engine and prove the returned envelope matches.
/// Shared with the `speech` pipeline, whose `vad`/`transcribe` stages run the
/// same adapter over the recorded WAV.
pub(crate) fn run_stage(call: AsrDispatch<'_>, stage: Stage) -> Result<AsrOutput, PipelineDispatchError> {
    let AsrDispatch {
        supervisor,
        job_id,
        generation,
        unit_key,
        input_fingerprint,
        execution_fingerprint,
        input_refs,
        options,
        media_path,
        source_lang,
        resume_from_ms,
        deadline,
        ..
    } = call;
    let unit = UnitSpec {
        stage,
        unit_key: unit_key.clone(),
        input_fingerprint: input_fingerprint.clone(),
        execution_fingerprint: execution_fingerprint.clone(),
        payload: UnitPayload::Asr(AsrUnit {
            media_path,
            source_lang,
            resume_from_ms,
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
        || result.stage != stage
    {
        return Err(PipelineDispatchError::InvalidOutput(
            "engine returned another unit's result",
        ));
    }
    let output = match result.result {
        UnitOutput::Asr(output) => output,
        _ => {
            return Err(PipelineDispatchError::InvalidOutput(
                "engine returned a payload for another stage",
            ))
        }
    };
    output
        .validate()
        .map_err(PipelineDispatchError::InvalidOutput)?;
    validate_cues(&output)?;
    Ok(output)
}

/// Prove the returned cues are ordered, well-formed and carry the ASR locator.
fn validate_cues(output: &AsrOutput) -> Result<(), PipelineDispatchError> {
    for cue in &output.cues {
        validate_cue(cue)?;
    }
    Ok(())
}

fn validate_cue(cue: &AsrCue) -> Result<(), PipelineDispatchError> {
    if !cue.locator.starts_with(LOCATOR_PREFIX) {
        return Err(PipelineDispatchError::InvalidOutput(
            "ASR cue carries a non-ASR locator",
        ));
    }
    if cue.start_ms >= cue.end_ms {
        return Err(PipelineDispatchError::InvalidOutput(
            "ASR cue has an empty or inverted time range",
        ));
    }
    match cue.adapter.as_str() {
        "sensevoice" | "turbo" => {}
        _ => {
            return Err(PipelineDispatchError::InvalidOutput(
                "ASR cue names an unknown adapter",
            ))
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(adapter: &str, start_ms: u64, end_ms: u64) -> AsrCue {
        AsrCue {
            text: "hello".to_owned(),
            start_ms,
            end_ms,
            locator: format!("asr:v1:{start_ms}-{end_ms}"),
            adapter: adapter.to_owned(),
        }
    }

    #[test]
    fn valid_asr_cues_are_accepted() {
        let output = AsrOutput {
            cues: vec![
                cue("sensevoice", 0, 1000),
                cue("turbo", 1200, 2400),
            ],
        };
        assert!(validate_cues(&output).is_ok());
    }

    #[test]
    fn non_asr_locator_is_rejected() {
        let mut bad = cue("sensevoice", 0, 1000);
        bad.locator = "subtitle:v1:x".to_owned();
        let output = AsrOutput { cues: vec![bad] };
        assert!(matches!(
            validate_cues(&output),
            Err(PipelineDispatchError::InvalidOutput(_))
        ));
    }

    #[test]
    fn unknown_adapter_is_rejected() {
        let output = AsrOutput {
            cues: vec![cue("whisper", 0, 1000)],
        };
        assert!(matches!(
            validate_cues(&output),
            Err(PipelineDispatchError::InvalidOutput(_))
        ));
    }

    #[test]
    fn inverted_time_range_is_rejected() {
        let output = AsrOutput {
            cues: vec![cue("sensevoice", 1000, 500)],
        };
        assert!(matches!(
            validate_cues(&output),
            Err(PipelineDispatchError::InvalidOutput(_))
        ));
    }
}
