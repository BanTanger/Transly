//! Delivered video routes for the `video_link` pipeline (T19).
//!
//! The frozen unit contract carries no video payload, so every video stage
//! forwards only the frozen envelope and the ``video`` input ref (URL + browser
//! for a link, or the granted media path for a local file) to the engine; the
//! engine resolves the media state from its own workspace. Each stage returns an
//! empty output, so a route that cannot travel a payload is never advertised as
//! a fabricated success. `vad` and `transcribe` reuse the ASR dispatch: the
//! downloaded audio path travels through the closed ``AsrUnit`` payload and the
//! returned cues are re-checked by the engine.

use transly_core::{
    AsrOutput, AsrUnit, EmptyPayload, EngineRunParams, OutputFormat, Pipeline, Stage, UnitOutput,
    UnitPayload, UnitSpec, Validate,
};

use crate::pipeline_registry::{
    AsrDispatch, InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler,
    VideoDispatch,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::ProbeMedia,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::ProbeMedia(probe_media),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::SelectSubtitle,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::SelectSubtitle(select_subtitle),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::DownloadSubtitle,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::DownloadSubtitle(download_subtitle),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::DownloadAudio,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::DownloadAudio(download_audio),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::ParseSubtitle,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::ParseSubtitle(parse_subtitle),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::ExtractBitmapSubtitle,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::ExtractBitmapSubtitle(extract_bitmap_subtitle),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::OcrBitmapSubtitle,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::OcrBitmapSubtitle(ocr_bitmap_subtitle),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::ExtractAudio,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::ExtractAudio(extract_audio),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::Cleanup,
            InputSubtype::Video,
            OutputFormat::None,
        ),
        handler: StageHandler::Cleanup(cleanup),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::Vad,
            InputSubtype::Audio,
            OutputFormat::None,
        ),
        handler: StageHandler::Vad(vad),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::VideoLink,
            Stage::Transcribe,
            InputSubtype::Audio,
            OutputFormat::None,
        ),
        handler: StageHandler::Transcribe(transcribe),
    },
];

fn probe_media(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ProbeMedia)
}

fn select_subtitle(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::SelectSubtitle)
}

fn download_subtitle(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::DownloadSubtitle)
}

fn download_audio(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::DownloadAudio)
}

fn parse_subtitle(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ParseSubtitle)
}

fn extract_bitmap_subtitle(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ExtractBitmapSubtitle)
}

fn ocr_bitmap_subtitle(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::OcrBitmapSubtitle)
}

fn extract_audio(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ExtractAudio)
}

fn cleanup(call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::Cleanup)
}

/// Forward one video unit to the engine and prove the returned envelope matches.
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
        progress,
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
    let result = match progress {
        Some(sink) => supervisor.run_with_progress(params, deadline, |event| {
            let payload = &event.payload;
            sink(payload.stage, payload.completed, payload.total);
        }),
        None => supervisor.run(params, deadline),
    }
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

/// Forward one video ASR unit to the engine and prove the returned cues match.
fn run_asr_stage(
    call: AsrDispatch<'_>,
    stage: Stage,
) -> Result<AsrOutput, PipelineDispatchError> {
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
    match result.result {
        UnitOutput::Asr(output) => Ok(output),
        _ => Err(PipelineDispatchError::InvalidOutput(
            "engine returned a payload for another stage",
        )),
    }
}

fn vad(call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
    run_asr_stage(call, Stage::Vad)
}

fn transcribe(call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
    run_asr_stage(call, Stage::Transcribe)
}
