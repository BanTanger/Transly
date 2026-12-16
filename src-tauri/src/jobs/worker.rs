//! The single Job worker.
//!
//! One thread owns stage execution for the process. It reads the canonical Job,
//! runs the delivered `capture` text stages, the `speech` ASR stages, and the
//! `video` media stages through the fixed dispatcher, and persists every result
//! under a generation/cancel precondition. A missing capability fails the Job
//! with its typed error; it never fabricates a successful unit. A pipeline
//! without a worker here fails fast instead of sitting `queued` forever.

use std::sync::Arc;
use std::time::{Duration, Instant};

use transly_core::{
    AsrCheckpoint, AsrCue, AsrOutput, AsrUnit, ContextMode, EmptyPayload, ErrorCode, ErrorDomain,
    Id, InputAssetRef, InputAssetTag, InputRef, InputSpeechRef, InputSpeechTag, Job, JobError,
    JobErrorDetails, JobOptions, JobState, Lang, OutputFormat, Pipeline, Segment, SegmentFlags,
    SegmentKind,
    SegmentUnit, Stage, SubtitleAlignment, SubtitleCue, SubtitleCueSettings, SubtitleRole,
    Progress, ProgressUnit,
    BlockType, ContainerPath, OcrUnit, OrderSource, Point, Polygon, TextAlign, TextBlock,
    TextBlockStructure, TextBlockStyle, WritingMode, BBox, ProviderProfile,
    SubtitleSource, TerminalOutcome, Time, TranslateInputSegment, TranslateOutput, TranslateUnit,
    Translation, TranslationContext, TranslationOrigin, TranslationProvenance, TranslationQa,
    TranslationUsage, UnitOutput, UnitPayload, UnitSpec, VideoLinkError,
};
use transly_runtime::llm::{
    LlmError, LocalFailure, LocalLlmRuntime, Liveness, ProviderGate, TranslationRequest,
    TranslationSegment, MAX_SEGMENTS,
};
use transly_runtime::engine::EngineSupervisor;
use transly_core::Validate;
use transly_store::{execution_parameters, Database, StoreError};

use crate::jobs::dispatch::{
    InputSubtype, ModelCallOutcome, StageCall, StageObserver,
};
use crate::jobs::error::JobFailure;
use crate::jobs::host::{Host, JobHostEvent, ModelCallObservation};
use crate::jobs::keywords::{keyword_rules_version, screen};
use crate::jobs::store_ext;
use crate::jobs::text::{source_asset_id, TEXT_CONTEXT_MODE};
use crate::jobs::util::{deterministic_id, label, new_id, now, origin_key, sha256_str};

/// Run until the host is stopped. Each Job id is executed once; a retry means a
/// new generation and a new queue entry.
pub(crate) fn run(host: &Arc<Host>) {
    while let Some(job_id) = host.next_job() {
        let mut job = match host.db.get_job_entity(&job_id) {
            Ok(job) => job,
            Err(_) => continue,
        };
        // A Job cancelled before the worker popped it is already `cancelling`
        // (`cancel_job`), not `queued`; finish it here so it never sticks.
        if job.cancel_requested && (job.state == JobState::Queued || job.state == JobState::Cancelling) {
            finish(host, &mut job, JobState::Cancelled, None);
            continue;
        }
        if job.state != JobState::Queued {
            continue;
        }
        match job.pipeline {
            Pipeline::Audio
            | Pipeline::Capture
            | Pipeline::Speech
            | Pipeline::Subtitle
            | Pipeline::WebLink
            | Pipeline::VideoLink => {}
            _ => {
                // A pipeline without a worker would sit `queued` forever; fail
                // fast with a classified error instead.
                finish(
                    host,
                    &mut job,
                    JobState::Failed,
                    Some(JobFailure::new(
                        ErrorCode::InternalError,
                        "pipeline.not_implemented",
                        false,
                    )),
                );
                continue;
            }
        }
        job.state = JobState::Running;
        job.event_seq = job.event_seq.saturating_add(1);
        job.updated_at = now();
        if !persist_transition(host, &job) {
            continue;
        }
        let entry_stage = job.stage;
        log_stage_started(&job, entry_stage);
        let stage_started = Instant::now();
        let speech = job.pipeline == Pipeline::Speech;
        let mut retries = ModelRetries::new();
        let outcome = match entry_stage {
            _ if speech => retries.run(host, &mut job, run_speech),
            _ if job.pipeline == Pipeline::VideoLink && video_source_stage(entry_stage) => {
                run_video(host, &mut job, &mut retries)
            }
            _ => retries.run(host, &mut job, |host, job| {
                match entry_stage {
                    Stage::Segment => run_segment(host, job),
                    Stage::RenderPages => run_render_pages(host, job),
                    Stage::ScreenKeywords => Ok(()),
                    Stage::Translate => Ok(()),
                    Stage::Export => run_export(host, job),
                    Stage::ResolveLink | Stage::ExtractWeb | Stage::FetchImages => {
                        run_web(host, job)
                    }
                    Stage::Vad | Stage::Transcribe => run_audio(host, job),
                    Stage::DetectText | Stage::Ocr | Stage::RepairImage => {
                        run_page(host, job, entry_stage)
                    }
                    _ => Err(JobFailure::invalid("job.stage").at_stage(entry_stage)),
                }
            }),
        };
        let stage_duration_ms = stage_started.elapsed().as_millis() as u64;
        log_stage_finished(
            &job,
            entry_stage,
            stage_duration_ms,
            outcome.as_ref().err().map(|failure| failure.code.as_str()),
        );
        match outcome {
            Ok(()) => {
                if job.cancel_requested {
                    finish(host, &mut job, JobState::Cancelled, None);
                } else if matches!(entry_stage, Stage::Export | Stage::RepairImage) {
                    finish(host, &mut job, JobState::Succeeded, None);
                } else {
                    // Speech stops at `transcribe` and commits subtitle cues
                    // only; T21 turns them into sentence segments so the same
                    // translate/export tail serves every transcript pipeline.
                    let segmented = if speech {
                        segments_from_speech_cues(host, &mut job)
                    } else {
                        Ok(())
                    };
                    let tail = match segmented {
                        Ok(()) => ModelRetries::new().run(host, &mut job, finish_job_tail),
                        Err(error) => Err(error),
                    };
                    match tail {
                        Ok(()) => finish(host, &mut job, JobState::Succeeded, None),
                        Err(error) => {
                            if error.code == ErrorCode::Cancelled || job.cancel_requested {
                                finish(host, &mut job, JobState::Cancelled, None);
                            } else if error.waits_for_model() || error.code == ErrorCode::LocalInferenceFailed {
                                interrupt(host, &mut job, error);
                            } else {
                                finish(host, &mut job, JobState::Failed, Some(error));
                            }
                        }
                    }
                }
            }
            Err(error) => {
                if error.code == ErrorCode::Cancelled || job.cancel_requested {
                    finish(host, &mut job, JobState::Cancelled, None);
                } else if error.waits_for_model() {
                    interrupt(host, &mut job, error);
                } else {
                    finish(host, &mut job, JobState::Failed, Some(error));
                }
            }
        }
    }
}

/// The most missing models a stage group may auto-install before the failure is
/// final. A gated license, an offline package and an unshipped runtime never
/// install; a runaway dependency chain still ends after this bound.
const MAX_MODEL_AUTO_INSTALLS: usize = 3;

/// Video stages share one budget. Retries never repeat earlier downloads or
/// tear down the engine's media, sampled frames and confirmed region.
struct ModelRetries {
    remaining: usize,
}

impl ModelRetries {
    fn new() -> Self {
        Self { remaining: MAX_MODEL_AUTO_INSTALLS }
    }

    fn run<T>(
        &mut self,
        host: &Arc<Host>,
        job: &mut Job,
        mut run: impl FnMut(&Arc<Host>, &mut Job) -> Result<T, JobFailure>,
    ) -> Result<T, JobFailure> {
        let cancel = host.token(&job.id);
        let check_cancelled = |job: &Job| {
            if job.cancel_requested || cancel.is_cancelled() {
                Err(JobFailure::new(ErrorCode::Cancelled, "stage.cancelled", false)
                    .at_stage(job.stage))
            } else {
                Ok(())
            }
        };
        loop {
            check_cancelled(job)?;
            let error = match run(host, job) {
                Ok(output) => return Ok(output),
                Err(error) => error,
            };
            if self.remaining == 0 || error.code == ErrorCode::Cancelled {
                return Err(error);
            }
            let Some(catalog_id) = host.missing_model_catalog_id(&error) else {
                return Err(error);
            };
            check_cancelled(job)?;
            let approved = job.error.as_ref()
                .and_then(|stored| stored.details.model_download.as_ref())
                .is_some_and(|consent| {
                    consent.catalog_id.as_str() == catalog_id
                        && consent.generation == job.generation
                        && consent.decision == transly_core::ModelDownloadDecision::Approved
                });
            if !approved {
                let Some(consent) = host.model_download_consent(&catalog_id, job.generation) else {
                    return Err(error);
                };
                return Err(error.model_download(consent));
            }
            let installed = host.install_catalog_model(&job.id, job.generation, &catalog_id, &cancel);
            check_cancelled(job)?;
            installed.map_err(|mut failure| {
                failure.stage = failure.stage.or(error.stage);
                if failure.code == ErrorCode::ModelUnavailable && failure.component.is_none() {
                    failure.component = error.component;
                }
                if failure.model_install_error.is_some() {
                    failure.model_download = job.error.as_mut()
                        .and_then(|stored| stored.details.model_download.take());
                }
                failure
            })?;
            job.event_seq = job.event_seq.saturating_add(1);
            job.updated_at = now();
            let _ = persist(host, job);
            self.remaining -= 1;
        }
    }
}

/// The source-language wait bound the worker re-dispatches `select_subtitle`
/// for. The engine expires its own wait into ``VL_TIMEOUT`` first; this bound
/// plus a margin is a backstop so a never-resolving wait still ends the Job.
const LANGUAGE_WAIT_BOUND: Duration = Duration::from_secs(600 + 30);
const LANGUAGE_WAIT_POLL: Duration = Duration::from_secs(1);

fn video_media_dir(workspace: &std::path::Path, job_id: &Id) -> std::path::PathBuf {
    workspace.join(format!("media-{job_id}"))
}

/// A queued cancellation or unavailable engine can skip engine cleanup entirely.
/// The host owns the region manifest even before the first media stage starts.
pub(crate) fn release_video_source(host: &Host, job_id: &Id) {
    host.forget_video_ref(job_id);
    if let Some(workspace) = &host.workspace {
        let _ = std::fs::remove_file(workspace.join(format!("region-{job_id}.json")));
        let _ = std::fs::remove_dir_all(video_media_dir(workspace, job_id));
    }
}

fn video_source_stage(stage: Stage) -> bool {
    !matches!(stage, Stage::Segment | Stage::ScreenKeywords | Stage::Translate
        | Stage::PolishTranslation | Stage::ReflowSubtitles | Stage::Export | Stage::Cleanup)
}

/// The source belongs to the whole media run, not an individual install attempt.
fn run_video(host: &Arc<Host>, job: &mut Job, retries: &mut ModelRetries) -> Result<(), JobFailure> {
    let supervisor = host
        .supervisor
        .as_ref()
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::ModelUnavailable, "error.engine_unavailable", false)
                .at_stage(job.stage)
        })?;
    let input_ref = host
        .video_ref(&job.id)
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
                .at_stage(job.stage)
        })?;
    let input_refs = [input_ref];
    let mut observer = HostObserver::new(host, job);

    // Grant the engine a stable directory for this job, including consent waits.
    if let Some(workspace) = &host.workspace {
        std::fs::create_dir_all(video_media_dir(workspace, &job.id)).map_err(|_| {
            JobFailure::new(ErrorCode::StorageError, "error.storage_error", true).at_stage(job.stage)
        })?;
    }
    let outcome = run_video_sources(host, job, supervisor, &input_refs, &mut observer, retries);
    if matches!(&outcome, Err(failure) if failure.waits_for_model()) {
        return outcome;
    }
    let cancel = host.token(&job.id);
    if !cancel.is_cancelled() && !matches!(&outcome, Err(error) if error.code == ErrorCode::Cancelled) {
        cache_playback_media(host, job);
    }
    let cleanup = run_video_stage(host, job, supervisor, &input_refs, &mut observer, Stage::Cleanup);
    if cancel.is_cancelled() {
        return Err(JobFailure::new(ErrorCode::Cancelled, "stage.cancelled", false).at_stage(job.stage));
    }
    outcome.and(cleanup)
}

fn run_video_sources(
    host: &Arc<Host>,
    job: &mut Job,
    supervisor: &EngineSupervisor,
    input_refs: &[InputRef],
    observer: &mut HostObserver,
    retries: &mut ModelRetries,
) -> Result<(), JobFailure> {
    // The engine keeps this generation's media while consent is pending. Resume
    // the failed unit, not the probe or the standalone audio pipeline.
    let entry = job.stage;
    let mut skipping = true;
    let mut required = |job: &mut Job, stage| {
        if skipping && stage != entry {
            return Ok(());
        }
        skipping = false;
        retries.run(host, job, |host, job| {
            if stage == Stage::SelectSubtitle {
                run_select_subtitle_with_wait(host, job, supervisor, input_refs, observer)
            } else {
                run_video_stage(host, job, supervisor, input_refs, observer, stage)
            }
        })
    };
    if entry == Stage::MergeCues {
        required(job, Stage::MergeCues)?;
        return ingest_merged_cues(host, job);
    }
    for stage in [
        Stage::ProbeMedia,
        Stage::SelectSubtitle,
        Stage::DownloadSubtitle,
        Stage::ParseSubtitle,
    ] {
        required(job, stage)?;
    }
    if video_cues_artifact(host, &job.id, "parse_subtitle") {
        return Ok(());
    }
    for stage in [Stage::ExtractBitmapSubtitle, Stage::OcrBitmapSubtitle] {
        required(job, stage)?;
    }
    if video_cues_artifact(host, &job.id, "ocr_bitmap_subtitle") {
        return Ok(());
    }
    let local = is_local_video(input_refs);
    let confirmed = video_region_manifest(host, &job.id);
    let mut picture = match entry {
        Stage::DownloadAudio | Stage::ExtractAudio | Stage::Vad | Stage::Transcribe => false,
        _ => confirmed || (!local && downloaded_playback(host, &job.id)),
    };
    let picture_stages = [Stage::DetectRegion, Stage::SampleFrames, Stage::OcrHardsub];
    if confirmed && picture {
        for stage in picture_stages {
            required(job, stage)?;
        }
    } else if picture {
        for stage in picture_stages {
            if let Err(error) = run_video_stage(host, job, supervisor, input_refs, observer, stage) {
                if !picture_source_is_optional(&error) {
                    return Err(error);
                }
                picture = false;
                break;
            }
        }
    }
    let audio_stage = if local { Stage::ExtractAudio } else { Stage::DownloadAudio };
    // When picture cues are available, missing ASR is optional, not an install request.
    let mut optional = ModelRetries { remaining: 0 };
    let audio = run_video_audio(
        host,
        job,
        supervisor,
        input_refs,
        observer,
        audio_stage,
        if picture { &mut optional } else { &mut *retries },
    );
    if picture {
        if let Err(error) = audio {
            if !asr_source_is_optional(&error) {
                return Err(error);
            }
        }
        retries.run(host, job, |host, job| {
            run_video_stage(host, job, supervisor, input_refs, observer, Stage::MergeCues)
        })?;
        return ingest_merged_cues(host, job);
    }
    let asr = audio?;
    if asr.cues.is_empty() {
        return Err(JobFailure::new(ErrorCode::SourceUnavailable, "error.no_audio_track", false)
            .domain_code(VideoLinkError::NoAudioTrack)
            .at_stage(Stage::Transcribe));
    }
    ingest_asr_cues(host, job, asr.cues)
}

fn run_video_audio(
    host: &Arc<Host>,
    job: &mut Job,
    supervisor: &EngineSupervisor,
    input_refs: &[InputRef],
    observer: &mut HostObserver,
    audio_stage: Stage,
    retries: &mut ModelRetries,
) -> Result<AsrOutput, JobFailure> {
    if !matches!(job.stage, Stage::Vad | Stage::Transcribe) {
        retries.run(host, job, |host, job| {
            run_video_stage(host, job, supervisor, input_refs, observer, audio_stage)
        })?;
    }
    if job.stage != Stage::Transcribe {
        retries.run(host, job, |host, job| {
            run_video_asr_stage(host, job, supervisor, input_refs, observer, Stage::Vad)
        })?;
    }
    retries.run(host, job, |host, job| {
        run_video_asr_stage(host, job, supervisor, input_refs, observer, Stage::Transcribe)
    })
}

fn picture_source_is_optional(failure: &JobFailure) -> bool {
    matches!(
        failure.code,
        ErrorCode::ModelUnavailable | ErrorCode::DependencyMissing
    ) || matches!(failure.domain_code, Some(transly_core::DomainCode::VideoLink(
        VideoLinkError::HardsubRegionInvalid | VideoLinkError::ExtractionFailed
    )))
}

fn asr_source_is_optional(failure: &JobFailure) -> bool {
    if matches!(
        failure.code,
        ErrorCode::ModelUnavailable | ErrorCode::DependencyMissing | ErrorCode::LocalInferenceFailed
    ) {
        return true;
    }
    matches!(
        failure.domain_code,
        Some(transly_core::DomainCode::VideoLink(
            VideoLinkError::NoAudioTrack
                | VideoLinkError::NoAudioFormat
                | VideoLinkError::ExtractionFailed
        ))
    )
}

/// Cache the picture the engine downloaded during `probe_media`.
///
/// The engine writes `probe_media-<job>.json` with one of `local` (the granted
/// file is already playable), `link` (a file name in the workspace) or
/// `unavailable` (no format, over budget, download failed). Only a link file is
/// adopted as a persistent `video/*` asset so the result player can serve it by
/// document id. This is best-effort: a missing or unwritable picture never
/// fails the subtitle Job.
fn cache_playback_media(host: &Arc<Host>, job: &Job) {
    if let Err(error) = adopt_playback_media(host, job) {
        eprintln!(
            "transly-app warn playback_media_unavailable job={} key={}",
            job.id.as_str(),
            error.message_key
        );
    }
}

fn adopt_playback_media(host: &Arc<Host>, job: &Job) -> Result<(), JobFailure> {
    let Some(workspace) = host.workspace.as_ref() else {
        return Ok(());
    };
    let artifact = workspace.join(format!("probe_media-{}.json", job.id));
    let Ok(bytes) = std::fs::read(&artifact) else {
        return Ok(());
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Ok(());
    };
    if value.get("kind").and_then(serde_json::Value::as_str) != Some("link") {
        return Ok(());
    }
    let Some(file) = value.get("file").and_then(serde_json::Value::as_str) else {
        return Ok(());
    };
    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file == "."
        || file == ".."
    {
        return Ok(());
    }
    let source = video_media_dir(workspace, &job.id).join(file);
    if !source.is_file() {
        return Ok(());
    }
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let mime = value
        .get("mime_type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("video/mp4")
        .to_owned();
    let width = value
        .get("width")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let height = value
        .get("height")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    // Asset validation pairs width and height; a lone dimension is no geometry.
    let (width, height) = match (width, height) {
        (Some(width), Some(height)) => (Some(width), Some(height)),
        _ => (None, None),
    };
    let duration = value.get("duration_ms").and_then(serde_json::Value::as_u64);
    let extension = source
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| matches!(value.as_str(), "mp4" | "webm" | "mkv"))
        .unwrap_or_else(|| {
            if mime.eq_ignore_ascii_case("video/webm") {
                "webm".to_owned()
            } else if mime.eq_ignore_ascii_case("video/x-matroska") {
                "mkv".to_owned()
            } else {
                "mp4".to_owned()
            }
        });
    let scratch_dir = host
        .assets
        .create_job_directory(&job.id, job.generation)
        .map_err(JobFailure::from)?;
    let scratch_name = format!("playback-source.{extension}");
    let scratch = scratch_dir.join(&scratch_name);
    if std::fs::rename(&source, &scratch).is_err() {
        std::fs::copy(&source, &scratch).map_err(|_| {
            JobFailure::new(ErrorCode::StorageError, "error.storage_error", false)
        })?;
        let _ = std::fs::remove_file(&source);
    }
    let asset_id = new_id();
    let relative = transly_store::Assets::asset_relative_path(
        &asset_id,
        &format!("source.{extension}"),
    )
    .map_err(JobFailure::from)?;
    let prepared = host
        .assets
        .prepare_job_scratch(&job.id, job.generation, &scratch_name, &relative)
        .map_err(JobFailure::from)?;
    let sha = prepared.sha256().clone();
    let size = prepared.byte_size();
    let published = prepared.rename().map_err(JobFailure::from)?;
    let asset = transly_core::Asset {
        id: asset_id,
        document_id: Some(document_id),
        job_id: Some(job.id.clone()),
        parent_asset_id: None,
        kind: transly_core::AssetKind::Source,
        retention: transly_core::Retention::Persistent,
        relative_path: published.relative_path().to_owned(),
        sha256: Some(sha),
        mime_type: mime,
        byte_size: size,
        page_index: None,
        width_px: width,
        height_px: height,
        duration_ms: duration,
        metadata: transly_core::AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: now(),
    };
    host.db
        .write(move |tx| tx.insert_asset(&asset))
        .map_err(JobFailure::from)
}

/// Re-dispatch `select_subtitle` while the engine reports a retryable
/// source-language wait, so the 10-minute ``VL_TIMEOUT`` is reachable instead of
/// the Job failing on the first refusal.
fn run_select_subtitle_with_wait(
    host: &Arc<Host>,
    job: &mut Job,
    supervisor: &EngineSupervisor,
    input_refs: &[InputRef],
    observer: &mut HostObserver,
) -> Result<(), JobFailure> {
    let deadline = std::time::Instant::now() + LANGUAGE_WAIT_BOUND;
    loop {
        if host.token(&job.id).is_cancelled() {
            return Err(JobFailure::new(ErrorCode::Cancelled, "stage.cancelled", false)
                .at_stage(Stage::SelectSubtitle));
        }
        match run_video_stage(host, job, supervisor, input_refs, observer, Stage::SelectSubtitle) {
            Ok(()) => return Ok(()),
            Err(failure)
                if language_wait_retryable(&failure) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(LANGUAGE_WAIT_POLL);
            }
            Err(failure) => return Err(failure),
        }
    }
}

/// A retryable, domain-less `select_subtitle` failure is the source-language
/// wait (the engine asks for a choice before falling through); every ``VL_*``
/// rejection and non-retryable failure ends the wait.
fn language_wait_retryable(failure: &JobFailure) -> bool {
    failure.retryable && failure.domain_code.is_none()
}

fn is_local_video(input_refs: &[InputRef]) -> bool {
    input_refs
        .first()
        .and_then(|reference| match reference {
            InputRef::Video(video) => video.media_path.as_deref(),
            _ => None,
        })
        .filter(|path| !path.is_empty())
        .is_some()
}

/// The unit a stage's progress counts in. A download counts bytes, page OCR
/// counts pages, audio stages count media milliseconds and text stages count
/// segments. The unit changes with the stage, so the UI never reads "12 bytes"
/// on a translate step.
fn stage_progress_unit(stage: Stage) -> ProgressUnit {
    match stage {
        Stage::DownloadSubtitle | Stage::DownloadAudio | Stage::FetchImages => ProgressUnit::Byte,
        Stage::ProbeMedia | Stage::ExtractAudio | Stage::Export | Stage::Cleanup => ProgressUnit::Step,
        Stage::RenderPages | Stage::DetectText | Stage::Ocr => ProgressUnit::Page,
        Stage::Vad | Stage::Transcribe => ProgressUnit::Millisecond,
        _ => ProgressUnit::Segment,
    }
}

fn publish_progress(host: &Host, job: &mut Job, progress: Progress) {
    job.progress = progress;
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    let mut event = public_event(job);
    event.event = transly_core::JobEventKind::Progress;
    let _ = host.publish(JobHostEvent::Job(event));
}

/// Move the Job onto `stage` and reset its progress before the stage runs.
///
/// A Job event for a stage change is how the UI knows a step started; without
/// it the video pipeline looked stuck on `probe_media` for the whole run. A
/// repeat entry (the source-language wait) keeps the existing event.
fn enter_stage(host: &Host, job: &mut Job, stage: Stage) -> Result<(), JobFailure> {
    let unit = stage_progress_unit(stage);
    if job.stage == stage && job.progress.unit == unit {
        return Ok(());
    }
    job.stage = stage;
    job.checkpoint.stage = stage;
    job.progress = Progress {
        completed: 0,
        total: matches!(stage, Stage::DetectText | Stage::Ocr | Stage::Export).then_some(1),
        unit,
    };
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)
}

fn engine_model_lease(host: &Host) -> Result<std::sync::MutexGuard<'_, ()>, JobFailure> {
    let lease = host.worker_transition();
    host.unload_local_runtime().map_err(JobFailure::from)?;
    Ok(lease)
}

/// Forward one video ASR unit (vad/transcribe) through the frozen dispatcher.
fn run_video_asr_stage(
    host: &Arc<Host>,
    job: &mut Job,
    supervisor: &EngineSupervisor,
    input_refs: &[InputRef],
    observer: &mut HostObserver,
    stage: Stage,
) -> Result<AsrOutput, JobFailure> {
    enter_stage(host, job, stage)?;
    let unit = UnitSpec {
        stage,
        unit_key: sha256_str(&format!("video.v1:{}:{}", job.id, stage.as_str())),
        input_fingerprint: job.input_fingerprint.clone(),
        execution_fingerprint: job.execution_fingerprint.clone(),
        payload: UnitPayload::Asr(AsrUnit {
            media_path: video_asr_media_path(input_refs),
            source_lang: job
                .options
                .source_lang
                .clone()
                .unwrap_or_else(und_lang),
            resume_from_ms: 0,
        }),
    };
    let call = StageCall {
        pipeline: Pipeline::VideoLink,
        input_subtype: InputSubtype::Audio,
        stage,
        job_id: &job.id,
        generation: job.generation,
        unit: &unit,
        options: &job.options,
        input_refs,
        supervisor,
        translation: None,
        observer,
        progress: None,
    };
    let _lease = engine_model_lease(host)?;
    match host.dispatcher.dispatch(call) {
        Ok(UnitOutput::Asr(output)) => Ok(output),
        Ok(_) => Err(JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(stage)),
        Err(failure) => Err(job_failure_from_stage(failure, stage)),
    }
}

/// The media path hint for the ASR unit. The engine resolves the actual
/// downloaded/extracted audio from the Job's workspace state, so this only
/// carries a non-empty routing identity; a local-file input names its path.
fn video_asr_media_path(input_refs: &[InputRef]) -> String {
    match input_refs.first() {
        Some(InputRef::Video(video)) => video
            .media_path
            .clone()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| video.url.clone()),
        _ => String::from("media"),
    }
}

fn und_lang() -> Lang {
    Lang::try_from("und".to_owned()).expect("und is a valid language tag")
}

/// Ingest transcribed ASR cues as ordered sentence segments (keyword-screened),
/// the same shape `run_segment` persists for the text pipelines.
fn ingest_asr_cues(
    host: &Arc<Host>,
    job: &mut Job,
    cues: Vec<AsrCue>,
) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let source_lang = document.source_lang.clone();
    let at = now();
    let segments: Vec<Segment> = cues
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let blocked = screen(&cue.text);
            Segment {
                id: deterministic_id(
                    "transly.segment.v1",
                    &[document_id.as_str(), &cue.locator],
                ),
                document_id: document_id.clone(),
                ordinal: u32::try_from(index).unwrap_or(u32::MAX),
                kind: SegmentKind::Sentence,
                source_text: cue.text.clone(),
                source_lang: source_lang.clone(),
                source_revision: 1,
                origin_key: origin_key("asr.v1", &cue.locator),
                translatable: !blocked.blocked,
                flags: SegmentFlags {
                    keyword_blocked: blocked.blocked,
                    matched_rule_ids: blocked.rule_ids,
                    keyword_rules_version: keyword_rules_version(),
                    needs_review: false,
                },
                created_at: at.clone(),
                updated_at: at.clone(),
            }
        })
        .collect();
    commit_segments(host, job, &document_id, segments)
}

fn ingest_merged_cues(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let source_lang = document.source_lang.clone();
    let cues = read_merge_cues(host, &job.id)?;
    let at = now();
    let segments: Vec<Segment> = cues
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let locator = format!("{}:v1:{}-{}", cue.source, cue.start_ms, cue.end_ms);
            let blocked = screen(&cue.text);
            Segment {
                id: deterministic_id(
                    "transly.segment.v1",
                    &[document_id.as_str(), &locator],
                ),
                document_id: document_id.clone(),
                ordinal: u32::try_from(index).unwrap_or(u32::MAX),
                kind: SegmentKind::Sentence,
                source_text: cue.text.clone(),
                source_lang: source_lang.clone(),
                source_revision: 1,
                origin_key: origin_key(cue.origin_prefix, &locator),
                translatable: !blocked.blocked,
                flags: SegmentFlags {
                    keyword_blocked: blocked.blocked,
                    matched_rule_ids: blocked.rule_ids,
                    keyword_rules_version: keyword_rules_version(),
                    needs_review: cue.needs_review,
                },
                created_at: at.clone(),
                updated_at: at.clone(),
            }
        })
        .collect();
    commit_segments(host, job, &document_id, segments)
}

struct MergedCue {
    text: String,
    start_ms: u64,
    end_ms: u64,
    source: &'static str,
    origin_prefix: &'static str,
    needs_review: bool,
}

fn merged_track(source: &str) -> Option<(&'static str, &'static str)> {
    match source {
        "hardsub" => Some(("hardsub", "hardsub.v1")),
        "asr" => Some(("asr", "asr.v1")),
        "both" => Some(("both", "both.v1")),
        _ => None,
    }
}

fn read_merge_cues(host: &Host, job_id: &Id) -> Result<Vec<MergedCue>, JobFailure> {
    let workspace = host
        .workspace
        .as_ref()
        .ok_or_else(|| JobFailure::new(ErrorCode::InternalError, "error.workspace_unavailable", false))?;
    let path = workspace.join(format!("merge_cues-{job_id}.json"));
    let invalid = || {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::MergeCues)
    };
    let bytes = std::fs::read(&path).map_err(|_| invalid())?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let cues = value
        .get("cues")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(invalid)?;
    let mut parsed = Vec::with_capacity(cues.len());
    for cue in cues {
        let text = cue
            .get("text")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(invalid)?;
        let start_ms = cue
            .get("start_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(invalid)?;
        let end_ms = cue
            .get("end_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(invalid)?;
        let source = cue
            .get("source")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(invalid)?;
        let (source, origin_prefix) = merged_track(source).ok_or_else(invalid)?;
        let needs_review = cue
            .get("needs_review")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if text.trim().is_empty() || end_ms <= start_ms {
            return Err(invalid());
        }
        parsed.push(MergedCue {
            text: text.to_owned(),
            start_ms,
            end_ms,
            source,
            origin_prefix,
            needs_review,
        });
    }
    if parsed.is_empty() { return Err(invalid()); }
    Ok(parsed)
}

/// Persist ordered sentence segments and update the document flags, keyword
/// warnings and progress. Shared by the ASR and hardsub ingests.
fn commit_segments(
    host: &Arc<Host>,
    job: &mut Job,
    document_id: &Id,
    segments: Vec<Segment>,
) -> Result<(), JobFailure> {
    enter_stage(host, job, Stage::Segment)?;
    let count = u64::try_from(segments.len()).unwrap_or(0);
    let blocked_ids: Vec<Id> = segments
        .iter()
        .filter(|segment| segment.flags.keyword_blocked)
        .map(|segment| segment.id.clone())
        .collect();
    let flags = transly_core::DocumentFlags {
        keyword_blocked: !blocked_ids.is_empty(),
        blocked_count: u32::try_from(blocked_ids.len()).unwrap_or(u32::MAX),
        keyword_rules_version: keyword_rules_version(),
    };
    let flags_json = serde_json::to_string(&flags).unwrap_or_else(|_| "{}".to_owned());
    let document_for_tx = document_id.clone();
    let at_for_tx = now();
    host.db
        .write(move |mut tx| {
            for segment in &segments {
                tx.insert_segment(segment)?;
            }
            tx.set_document_flags(&document_for_tx, &flags_json, &at_for_tx)?;
            Ok(())
        })
        .map_err(JobFailure::from)?;
    if !blocked_ids.is_empty()
        && !job
            .warnings
            .iter()
            .any(|warning| warning.code == transly_core::WarningCode::KeywordBlocked)
    {
        job.warnings.push(transly_core::Warning {
            code: transly_core::WarningCode::KeywordBlocked,
            stage: Stage::ScreenKeywords,
            segment_ids: blocked_ids.iter().take(100).cloned().collect(),
            asset_ids: Vec::new(),
            message_key: label("warning.keyword_blocked"),
        });
    }
    job.stage = Stage::ScreenKeywords;
    job.checkpoint.stage = Stage::ScreenKeywords;
    job.progress.completed = count;
    job.progress.total = Some(count);
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)
}

fn run_video_stage(
    host: &Host,
    job: &mut Job,
    supervisor: &EngineSupervisor,
    input_refs: &[InputRef],
    observer: &mut HostObserver,
    stage: Stage,
) -> Result<(), JobFailure> {
    if stage != Stage::Cleanup {
        enter_stage(host, job, stage)?;
    }
    let unit = UnitSpec {
        stage,
        unit_key: sha256_str(&format!("video.v1:{}:{}", job.id, stage.as_str())),
        input_fingerprint: job.input_fingerprint.clone(),
        execution_fingerprint: job.execution_fingerprint.clone(),
        payload: UnitPayload::Empty(EmptyPayload {}),
    };
    // Own the call's borrowed fields so the progress closure can hold the Job:
    // the engine reports bytes while the stage runs, and every report must reach
    // the UI before the stage returns.
    let job_id_for_call = job.id.clone();
    let options_for_call = job.options.clone();
    let generation = job.generation;
    let mut report = |event_stage: Stage, completed: u64, total: Option<u64>| {
        if event_stage != stage {
            return;
        }
        let unit = match stage {
            Stage::ProbeMedia | Stage::ParseSubtitle => ProgressUnit::Byte,
            _ => stage_progress_unit(stage),
        };
        publish_progress(host, job, Progress { completed, total, unit });
    };
    let call = StageCall {
        pipeline: Pipeline::VideoLink,
        input_subtype: InputSubtype::Video,
        stage,
        job_id: &job_id_for_call,
        generation,
        unit: &unit,
        options: &options_for_call,
        input_refs,
        supervisor,
        translation: None,
        observer,
        progress: Some(&mut report),
    };
    let _lease = if matches!(
        stage,
        Stage::OcrBitmapSubtitle | Stage::SampleFrames | Stage::Ocr | Stage::DetectText
    ) {
        Some(engine_model_lease(host)?)
    } else {
        None
    };
    match host.dispatcher.dispatch(call) {
        Ok(_) => Ok(()),
        Err(failure) => Err(job_failure_from_stage(failure, stage)),
    }
}

fn downloaded_playback(host: &Host, job_id: &Id) -> bool {
    let Some(workspace) = host.workspace.as_ref() else { return false; };
    std::fs::read(workspace.join(format!("probe_media-{job_id}.json")))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|probe| probe["kind"] == "link")
}

fn video_cues_artifact(host: &Host, job_id: &Id, stage: &str) -> bool {
    match &host.workspace {
        Some(directory) => directory.join(format!("{stage}-{job_id}.json")).is_file(),
        None => false,
    }
}

/// The user-confirmed region manifest (written by the subtitle-bar/T21 path).
/// Only a local file ever carries one; its presence arms the picture branch.
fn video_region_manifest(host: &Host, job_id: &Id) -> bool {
    match &host.workspace {
        Some(directory) => directory.join(format!("region-{job_id}.json")).is_file(),
        None => false,
    }
}

/// Run the delivered `speech` stages: `vad` then `transcribe`, committing the
/// complete transcribed cues (no partial events) as `asr` source cues. The
/// recording WAV is the Job's `job_temp` audio Asset.
fn run_speech(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let (asset_id, relative_path) = store_ext::job_temp_assets(host.db.as_ref(), &job.id)?
        .into_iter()
        .next()
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::SourceUnavailable, "speech.asset_missing", false)
        })?;
    let media_path = host
        .assets
        .absolute(&relative_path)
        .map_err(JobFailure::from)?;
    let source_lang = document.source_lang.clone();
    let committed_until_ms = job
        .checkpoint
        .asr
        .as_ref()
        .map(|checkpoint| checkpoint.committed_until_ms)
        .unwrap_or(0);

    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(ErrorCode::ModelUnavailable, "error.engine_unavailable", false)
            .at_stage(Stage::Vad)
    })?;

    // `vad` returns no cues; it persists the chunk boundaries to the workspace.
    enter_stage(host, job, Stage::Vad)?;
    let _vad = dispatch_speech_asr(
        host,
        job,
        &media_path,
        &source_lang,
        committed_until_ms,
        supervisor,
        Stage::Vad,
    )?;
    enter_stage(host, job, Stage::Transcribe)?;
    let transcribed = dispatch_speech_asr(
        host,
        job,
        &media_path,
        &source_lang,
        committed_until_ms,
        supervisor,
        Stage::Transcribe,
    )?;

    commit_speech_cues(host, &document_id, &transcribed, &source_lang)?;

    let committed_until_ms = transcribed
        .cues
        .iter()
        .map(|cue| cue.end_ms)
        .max()
        .unwrap_or(committed_until_ms);
    job.stage = Stage::Transcribe;
    job.checkpoint.stage = Stage::Transcribe;
    job.checkpoint.asr = Some(AsrCheckpoint {
        asset_id,
        committed_until_ms,
        overlap_ms: 0,
    });
    job.progress.unit = ProgressUnit::Segment;
    job.progress.completed = u64::try_from(transcribed.cues.len()).unwrap_or(0);
    job.progress.total = Some(job.progress.completed);
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)
}

/// Drive one audio-file Job: read the stored source media, run VAD and the
/// real ASR adapter, commit cues, then segment them for the shared tail.
fn run_audio(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let asset_id =
        source_asset_id(&document).ok_or_else(|| JobFailure::invalid("job.source"))?;
    let asset = host.db.get_asset(&asset_id).map_err(JobFailure::from)?;
    let media_path = host
        .assets
        .absolute(&asset.relative_path)
        .map_err(JobFailure::from)?;
    let source_lang = document.source_lang.clone();
    let committed_until_ms = job
        .checkpoint
        .asr
        .as_ref()
        .map(|checkpoint| checkpoint.committed_until_ms)
        .unwrap_or(0);
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(ErrorCode::ModelUnavailable, "error.engine_unavailable", false)
            .at_stage(Stage::Vad)
    })?;
    enter_stage(host, job, Stage::Vad)?;
    let _vad = dispatch_speech_asr(
        host,
        job,
        &media_path,
        &source_lang,
        committed_until_ms,
        supervisor,
        Stage::Vad,
    )?;
    enter_stage(host, job, Stage::Transcribe)?;
    let transcribed = dispatch_speech_asr(
        host,
        job,
        &media_path,
        &source_lang,
        committed_until_ms,
        supervisor,
        Stage::Transcribe,
    )?;
    if transcribed.cues.is_empty() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.no_audio_track",
            false,
        )
        .at_stage(Stage::Transcribe));
    }
    commit_speech_cues(host, &document_id, &transcribed, &source_lang)?;
    let committed_until_ms = transcribed
        .cues
        .iter()
        .map(|cue| cue.end_ms)
        .max()
        .unwrap_or(committed_until_ms);
    job.progress.unit = ProgressUnit::Segment;
    job.checkpoint.asr = Some(AsrCheckpoint {
        asset_id,
        committed_until_ms,
        overlap_ms: 0,
    });
    job.progress.completed = u64::try_from(transcribed.cues.len()).unwrap_or(0);
    job.progress.total = Some(job.progress.completed);
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)?;
    segments_from_speech_cues(host, job)
}

/// Dispatch one ASR stage for the speech pipeline through the fixed dispatcher.
fn dispatch_speech_asr(
    host: &Arc<Host>,
    job: &Job,
    media_path: &std::path::Path,
    source_lang: &Lang,
    resume_from_ms: u64,
    supervisor: &transly_runtime::engine::EngineSupervisor,
    stage: Stage,
) -> Result<AsrOutput, JobFailure> {
    let unit = UnitSpec {
        stage,
        unit_key: sha256_str(&format!("speech.{:?}.{}:{}", stage, job.id, job.generation)),
        input_fingerprint: job.input_fingerprint.clone(),
        execution_fingerprint: job.execution_fingerprint.clone(),
        payload: UnitPayload::Asr(AsrUnit {
            media_path: media_path.to_string_lossy().into_owned(),
            source_lang: source_lang.clone(),
            resume_from_ms,
        }),
    };
    let input_refs = vec![InputRef::Speech(InputSpeechRef {
        kind: InputSpeechTag::Speech,
        capture_token: label("speech"),
    })];
    let mut observer = HostObserver::new(host, job);
    let call = StageCall {
        pipeline: job.pipeline,
        input_subtype: InputSubtype::Audio,
        stage,
        job_id: &job.id,
        generation: job.generation,
        unit: &unit,
        options: &job.options,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: None,
    };
    let _lease = engine_model_lease(host)?;
    match host.dispatcher.dispatch(call) {
        Ok(UnitOutput::Asr(output)) => Ok(output),
        Ok(_) => Err(JobFailure::new(
            ErrorCode::InternalError,
            "stage.invalid_output",
            false,
        )
        .at_stage(stage)),
        Err(failure) => Err(job_failure_from_stage(failure, stage)),
    }
}

/// Commit the complete transcribed cues as `asr` source SubtitleCues. A cue is
/// a whole chunk; no partial event is ever written.
fn commit_speech_cues(
    host: &Arc<Host>,
    document_id: &Id,
    transcribed: &AsrOutput,
    source_lang: &Lang,
) -> Result<(), JobFailure> {
    let track_key = label(&format!("speech:{}", document_id.as_str()));
    let document_id_for_cue = document_id.clone();
    let cues: Vec<SubtitleCue> = transcribed
        .cues
        .iter()
        .enumerate()
        .map(|(index, cue)| SubtitleCue {
            id: deterministic_id(
                "transly.speech.cue.v1",
                &[document_id_for_cue.as_str(), &cue.locator],
            ),
            document_id: document_id_for_cue.clone(),
            track_key: track_key.clone(),
            role: SubtitleRole::Source,
            source: Some(SubtitleSource::Asr),
            ordinal: u32::try_from(index).unwrap_or(u32::MAX),
            start_ms: cue.start_ms,
            end_ms: cue.end_ms,
            lines: vec![cue.text.clone()],
            speaker: None,
            alignment: SubtitleAlignment::VadWord,
            fingerprint: sha256_str(&format!("speech.cue.v1:{}:{}", cue.locator, cue.text)),
            settings: SubtitleCueSettings {
                language: source_lang.clone(),
                bilingual: false,
                cps_limit: 20.0,
                max_line_chars: 42,
                min_duration_ms: 834,
                max_duration_ms: 7_000,
                gap_ms: 0,
                qa_flags: Vec::new(),
            },
        })
        .collect();
    host.db
        .write(move |tx| {
            for cue in &cues {
                tx.insert_subtitle_cue(cue)?;
            }
            Ok(())
        })
        .map_err(JobFailure::from)?;
    Ok(())
}

fn run_segment(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let asset_id =
        source_asset_id(&document).ok_or_else(|| JobFailure::invalid("job.source"))?;
    let asset = host.db.get_asset(&asset_id).map_err(JobFailure::from)?;
    let path = host
        .assets
        .absolute(&asset.relative_path)
        .map_err(JobFailure::from)?;
    let bytes = std::fs::read(&path).map_err(|_| {
        JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        )
    })?;
    let text = String::from_utf8(bytes).map_err(|_| JobFailure::invalid("text.encoding"))?;

    let unit = UnitSpec {
        stage: Stage::Segment,
        unit_key: sha256_str(&format!("segment.v1:{}", document.id)),
        input_fingerprint: job.input_fingerprint.clone(),
        execution_fingerprint: job.execution_fingerprint.clone(),
        payload: UnitPayload::Segment(SegmentUnit {
            source_text: text,
            source_lang: document.source_lang.clone(),
        }),
    };
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let mut observer = HostObserver::new(host, job);
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::ModelUnavailable,
            "error.engine_unavailable",
            false,
        )
        .at_stage(Stage::Segment)
    })?;
    let call = StageCall {
        pipeline: job.pipeline,
        input_subtype: InputSubtype::Text,
        stage: Stage::Segment,
        job_id: &job.id,
        generation: job.generation,
        unit: &unit,
        options: &job.options,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: None,
    };
    let output = match host.dispatcher.dispatch(call) {
        Ok(UnitOutput::Segment(output)) => output,
        Ok(_) => {
            return Err(JobFailure::new(
                ErrorCode::InternalError,
                "stage.invalid_output",
                false,
            )
            .at_stage(Stage::Segment))
        }
        Err(failure) => {
            return Err(job_failure_from_stage(failure, Stage::Segment))
        }
    };

    let at = now();
    let document_id = document.id.clone();
    let source_lang = document.source_lang.clone();
    let segments: Vec<Segment> = output
        .segments
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let blocked = screen(&candidate.source_text);
            Segment {
                id: deterministic_id(
                    "transly.segment.v1",
                    &[document_id.as_str(), &candidate.origin_locator],
                ),
                document_id: document_id.clone(),
                ordinal: u32::try_from(index).unwrap_or(u32::MAX),
                kind: SegmentKind::Sentence,
                source_text: candidate.source_text.clone(),
                source_lang: source_lang.clone(),
                source_revision: 1,
                origin_key: origin_key(segment_extractor(job.pipeline), &candidate.origin_locator),
                translatable: !blocked.blocked,
                flags: SegmentFlags {
                    keyword_blocked: blocked.blocked,
                    matched_rule_ids: blocked.rule_ids,
                    keyword_rules_version: keyword_rules_version(),
                    needs_review: false,
                },
                created_at: at.clone(),
                updated_at: at.clone(),
            }
        })
        .collect();
    let count = u64::try_from(segments.len()).unwrap_or(0);
    let blocked_ids: Vec<Id> = segments
        .iter()
        .filter(|segment| segment.flags.keyword_blocked)
        .map(|segment| segment.id.clone())
        .collect();
    let flags = transly_core::DocumentFlags {
        keyword_blocked: !blocked_ids.is_empty(),
        blocked_count: u32::try_from(blocked_ids.len()).unwrap_or(u32::MAX),
        keyword_rules_version: keyword_rules_version(),
    };
    let flags_json = serde_json::to_string(&flags).unwrap_or_else(|_| "{}".to_owned());
    let document_for_tx = document.id.clone();
    let at_for_tx = at.clone();
    host.db
        .write(move |mut tx| {
            for segment in &segments {
                tx.insert_segment(segment)?;
            }
            tx.set_document_flags(&document_for_tx, &flags_json, &at_for_tx)?;
            Ok(())
        })
        .map_err(|error| {
            JobFailure::from(error)
        })?;

    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    if !blocked_ids.is_empty() && !job.warnings.iter().any(|warning| {
        warning.code == transly_core::WarningCode::KeywordBlocked
    }) {
        job.warnings.push(transly_core::Warning {
            code: transly_core::WarningCode::KeywordBlocked,
            stage: Stage::ScreenKeywords,
            segment_ids: blocked_ids.iter().take(100).cloned().collect(),
            asset_ids: Vec::new(),
            message_key: label("warning.keyword_blocked"),
        });
    }
    job.stage = Stage::ScreenKeywords;
    job.checkpoint.document_revision = Some(document.revision);
    job.checkpoint.stage = Stage::ScreenKeywords;
    job.progress.completed = count;
    job.progress.total = Some(count);
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)
}

/// Drive one web-link Job through resolve, extract and image fetch, then
/// commit the ordered body units as sentence segments.
///
/// The URL never touches disk: the engine reads it from `web-<job>.json` in the
/// per-Job workspace and the Rust side drops the transient input ref after the
/// terminal path. A login wall, private target or missing browser is the
/// engine's classified pause, never an empty body.
fn run_web(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(ErrorCode::ModelUnavailable, "error.engine_unavailable", false)
    })?;
    let input_ref = host
        .video_ref(&job.id)
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
        })?;
    if !matches!(input_ref, InputRef::Web(_)) {
        return Err(JobFailure::invalid("input_ref.web"));
    }
    let input_refs = vec![input_ref];
    let workspace = host.workspace.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.workspace_unavailable",
            false,
        )
    })?;
    crate::pipeline_handlers::web::produce_web_manifest(workspace, &job.id, &input_refs)
        .map_err(web_manifest_failure)?;
    let mut observer = HostObserver::new(host, job);
    for (stage, next) in [
        (Stage::ResolveLink, Stage::ExtractWeb),
        (Stage::ExtractWeb, Stage::FetchImages),
        (Stage::FetchImages, Stage::Segment),
    ] {
        run_web_stage(host, job, supervisor, &input_refs, &mut observer, stage)?;
        if stage == Stage::FetchImages {
            if let Ok(outcome) =
                crate::pipeline_handlers::web::read_fetch_images_outcome(workspace, &job.id)
            {
                if !outcome.asset_missing.is_empty() {
                    job.warnings.push(transly_core::Warning {
                        code: transly_core::WarningCode::AssetMissing,
                        stage: Stage::FetchImages,
                        segment_ids: Vec::new(),
                        asset_ids: Vec::new(),
                        message_key: label("warning.asset_missing"),
                    });
                }
            }
        }
        job.stage = next;
        job.updated_at = now();
        job.event_seq = job.event_seq.saturating_add(1);
        persist(host, job)?;
    }
    let units = read_web_units(workspace, &job.id)?;
    commit_web_segments(host, job, units)
}

fn run_web_stage(
    host: &Arc<Host>,
    job: &mut Job,
    supervisor: &EngineSupervisor,
    input_refs: &[InputRef],
    observer: &mut HostObserver,
    stage: Stage,
) -> Result<(), JobFailure> {
    let unit = UnitSpec {
        stage,
        unit_key: sha256_str(&format!("web.v1:{}:{}", job.id, stage.as_str())),
        input_fingerprint: job.input_fingerprint.clone(),
        execution_fingerprint: job.execution_fingerprint.clone(),
        payload: UnitPayload::Empty(EmptyPayload {}),
    };
    let call = StageCall {
        pipeline: Pipeline::WebLink,
        input_subtype: InputSubtype::Web,
        stage,
        job_id: &job.id,
        generation: job.generation,
        unit: &unit,
        options: &job.options,
        input_refs,
        supervisor,
        translation: None,
        observer,
        progress: None,
    };
    match host.dispatcher.dispatch(call) {
        Ok(UnitOutput::Empty(_)) => Ok(()),
        Ok(_) => Err(JobFailure::new(
            ErrorCode::InternalError,
            "stage.invalid_output",
            false,
        )
        .at_stage(stage)),
        Err(failure) => Err(job_failure_from_stage(failure, stage)),
    }
}

fn web_manifest_failure(
    error: crate::pipeline_handlers::web::WebManifestError,
) -> JobFailure {
    match error {
        crate::pipeline_handlers::web::WebManifestError::Missing => JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        ),
        crate::pipeline_handlers::web::WebManifestError::Malformed(_) => {
            JobFailure::invalid("input_ref.web")
        }
        crate::pipeline_handlers::web::WebManifestError::Io(_) => JobFailure::new(
            ErrorCode::StorageError,
            "error.storage_error",
            true,
        ),
    }
    .at_stage(Stage::ResolveLink)
}

struct WebUnit {
    text: String,
    kind: SegmentKind,
    locator: String,
}

/// Read `extract_web-<job>.json` into ordered text units. Image units carry no
/// text and are left for the image capability; they never become empty rows.
fn read_web_units(workspace: &std::path::Path, job_id: &Id) -> Result<Vec<WebUnit>, JobFailure> {
    let path = workspace.join(format!("extract_web-{job_id}.json"));
    let bytes = std::fs::read(&path).map_err(|_| {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::ExtractWeb)
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::ExtractWeb)
    })?;
    let units = value
        .get("units")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
                .at_stage(Stage::ExtractWeb)
        })?;
    let mut parsed = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        let Some(text) = unit.get("text").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let kind = match unit.get("kind").and_then(serde_json::Value::as_str) {
            Some("heading") => SegmentKind::Heading,
            Some("list_item") => SegmentKind::ListItem,
            Some("quote") => SegmentKind::Quote,
            Some("code") => SegmentKind::Code,
            Some("table_cell") => SegmentKind::TableCell,
            _ => SegmentKind::Sentence,
        };
        let dom = unit
            .get("dom_path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("body");
        parsed.push(WebUnit {
            text: text.to_owned(),
            kind,
            locator: format!("u{index}:{dom}"),
        });
    }
    if parsed.is_empty() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.web_empty",
            false,
        )
        .at_stage(Stage::ExtractWeb));
    }
    Ok(parsed)
}

fn commit_web_segments(
    host: &Arc<Host>,
    job: &mut Job,
    units: Vec<WebUnit>,
) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let at = now();
    let source_lang = document.source_lang.clone();
    let segments: Vec<Segment> = units
        .iter()
        .enumerate()
        .map(|(index, unit)| {
            let blocked = screen(&unit.text);
            Segment {
                id: deterministic_id(
                    "transly.segment.v1",
                    &[document_id.as_str(), &unit.locator],
                ),
                document_id: document_id.clone(),
                ordinal: u32::try_from(index).unwrap_or(u32::MAX),
                kind: unit.kind.clone(),
                source_text: unit.text.clone(),
                source_lang: source_lang.clone(),
                source_revision: 1,
                origin_key: origin_key("web.v1", &unit.locator),
                translatable: !blocked.blocked,
                flags: SegmentFlags {
                    keyword_blocked: blocked.blocked,
                    matched_rule_ids: blocked.rule_ids,
                    keyword_rules_version: keyword_rules_version(),
                    needs_review: false,
                },
                created_at: at.clone(),
                updated_at: at.clone(),
            }
        })
        .collect();
    commit_segments(host, job, &document_id, segments)
}

fn run_page(host: &Arc<Host>, job: &mut Job, entry_stage: Stage) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let asset_id =
        source_asset_id(&document).ok_or_else(|| JobFailure::invalid("job.source"))?;
    let asset = host.db.get_asset(&asset_id).map_err(JobFailure::from)?;
    let image_path = host
        .assets
        .absolute(&asset.relative_path)
        .map_err(JobFailure::from)?;
    // Validation seam: replace the local OCR adapter with the selected cloud
    // provider's vision model so the rest of the Job runs on real text without
    // downloading local OCR weights. Off unless the operator sets the env.
    if entry_stage != Stage::RepairImage && std::env::var_os("TRANSLY_VISION_OCR").is_some() {
        return run_vision_ocr(host, job, &document, &asset_id, &image_path);
    }
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(ErrorCode::ModelUnavailable, "error.engine_unavailable", false)
            .at_stage(entry_stage)
    })?;
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let mut observer = HostObserver::new(host, job);
    let stages: &[Stage] = if entry_stage == Stage::RepairImage {
        &[Stage::RepairImage]
    } else {
        &[Stage::DetectText, Stage::Ocr]
    };
    for &stage in stages {
        enter_stage(host, job, stage)?;
        let unit = UnitSpec {
            stage,
            unit_key: sha256_str(&format!("ocr.v1:{}:{}", job.id, stage.as_str())),
            input_fingerprint: job.input_fingerprint.clone(),
            execution_fingerprint: job.execution_fingerprint.clone(),
            payload: if stage == Stage::RepairImage {
                UnitPayload::Empty(EmptyPayload {})
            } else {
                UnitPayload::Ocr(OcrUnit {
                    image_path: image_path.to_string_lossy().into_owned(),
                })
            },
        };
        let call = StageCall {
            pipeline: Pipeline::Capture,
            input_subtype: InputSubtype::Page,
            stage,
            job_id: &job.id,
            generation: job.generation,
            unit: &unit,
            options: &job.options,
            input_refs: &input_refs,
            supervisor,
            translation: None,
            observer: &mut observer,
            progress: None,
        };
        let _lease = engine_model_lease(host)?;
        match host.dispatcher.dispatch(call) {
            Ok(UnitOutput::Empty(_)) if stage == Stage::RepairImage => return Ok(()),
            Ok(UnitOutput::Ocr(output)) if stage != Stage::RepairImage => {
                for warning in output.warnings {
                    job.warnings.push(transly_core::Warning {
                        code: warning.code,
                        stage,
                        segment_ids: Vec::new(),
                        asset_ids: vec![asset_id.clone()],
                        message_key: label("warning.ocr"),
                    });
                }
            }
            Ok(_) => {
                return Err(JobFailure::new(
                    ErrorCode::InternalError,
                    "stage.invalid_output",
                    false,
                )
                .at_stage(stage))
            }
            Err(failure) => {
                return Err(job_failure_from_stage(failure, stage));
            }
        }
        job.progress.completed = 1;
        job.updated_at = now();
        job.event_seq = job.event_seq.saturating_add(1);
        persist(host, job)?;
    }
    let workspace = host.workspace.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.workspace_unavailable",
            false,
        )
    })?;
    let blocks = read_ocr_blocks(workspace, &job.id)?;
    commit_page_blocks(host, job, &document, &asset_id, blocks)
}

/// Prompt for the validation vision OCR.
///
/// Naming the page language and asking for the exact JSON shape is what makes
/// the upstream model stop deliberating and answer: a generic "you are an OCR
/// engine" prompt can spend the whole token budget in the thinking block and
/// return no text. One JSON array keeps the block mapping deterministic.
fn vision_ocr_prompt(source_lang: &str) -> String {
    let language = match source_lang.split('-').next().unwrap_or_default() {
        "ja" => "Japanese",
        "zh" => "Chinese",
        "en" => "English",
        "ko" => "Korean",
        _ => "text",
    };
    format!(
        "Transcribe the {language} text in this page. Merge every line that belongs to one \
         speech bubble or one vertical text column into ONE region. Output at most 80 regions, \
         as a compact JSON array of {{\"text\": \"...\", \"bbox\": [x0, y0, x1, y1]}} objects, \
         bbox normalized to 0..1 from the top-left corner. No indentation, no comments."
    )
}

/// Replace the local detector/recognizer with the selected cloud provider's
/// vision model. The text lands in the same `ocr-<job>.json` the local adapter
/// writes, so segmentation, translation and persistence are the real path.
fn run_vision_ocr(
    host: &Arc<Host>,
    job: &mut Job,
    document: &transly_core::Document,
    asset_id: &Id,
    image_path: &std::path::Path,
) -> Result<(), JobFailure> {
    enter_stage(host, job, Stage::Ocr)?;
    let bytes = std::fs::read(image_path).map_err(|_| {
        JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
            .at_stage(Stage::Ocr)
    })?;
    let profile = profile_for_job(host, job)?;
    if profile.kind != transly_core::ProviderKind::Cloud {
        return Err(JobFailure::new(
            ErrorCode::ModelUnavailable,
            "error.model_unavailable",
            false,
        )
        .at_stage(Stage::Ocr));
    }
    let credential = host.resolve_credential(&profile);
    let raw = match transly_runtime::llm::vision_text(
        &profile,
        credential.as_ref(),
        vision_media_type(&bytes),
        &bytes,
        &vision_ocr_prompt(document.source_lang.as_str()),
    ) {
        Ok(text) => text,
        Err(error) => return Err(JobFailure::from(error).at_stage(Stage::Ocr)),
    };
    let blocks_in = parse_vision_blocks(&raw);
    if blocks_in.is_empty() {
        return Err(JobFailure::new(ErrorCode::SourceUnavailable, "error.ocr_empty", false)
            .at_stage(Stage::Ocr));
    }
    let workspace = host.workspace.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.workspace_unavailable",
            false,
        )
        .at_stage(Stage::Ocr)
    })?;
    let blocks: Vec<serde_json::Value> = blocks_in
        .iter()
        .enumerate()
        .map(|(index, block)| {
            let [x0, y0, x1, y1] = block.bbox;
            // A tall region reads as a manga bubble in vertical writing; a wide
            // one is horizontal. This is a layout hint from the returned
            // geometry, not a fabricated position.
            let writing_mode = if (y1 - y0) > (x1 - x0) * 1.15 {
                "vertical_rl"
            } else {
                "horizontal_ltr"
            };
            serde_json::json!({
                "source_text": block.text,
                "bbox": [x0, y0, x1, y1],
                "polygon": [[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
                "locator": format!("vision.v1:{index}"),
                "confidence": 1.0,
                "writing_mode": writing_mode,
                "order_source": "extractor",
                "ordinal": index,
            })
        })
        .collect();
    let path = workspace.join(format!("ocr-{}.json", job.id));
    std::fs::write(
        &path,
        serde_json::json!({ "blocks": blocks }).to_string(),
    )
    .map_err(|_| {
        JobFailure::new(ErrorCode::StorageError, "error.storage_error", false)
            .at_stage(Stage::Ocr)
    })?;
    // The local adapter returns through the same block reader and commit; the
    // vision path must do it too or the Job succeeds with no segments.
    let blocks = read_ocr_blocks(workspace, &job.id)?;
    commit_page_blocks(host, job, document, asset_id, blocks)
}

/// The profile the Job runs under, or the current default profile.
fn profile_for_job(
    host: &Arc<Host>,
    job: &Job,
) -> Result<transly_core::ProviderProfile, JobFailure> {
    let profile_id = job
        .provider_profile_id
        .clone()
        .or_else(|| host.profile.as_ref().map(|profile| profile.id.clone()))
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::ProviderDisabled, "error.provider_disabled", false)
        })?;
    match host.profile.as_ref() {
        Some(profile) if profile.id == profile_id => Ok(profile.clone()),
        _ => host
            .db
            .get_provider_profile(&profile_id)
            .map_err(JobFailure::from),
    }
}

/// Media type from the file signature; the vision API needs the real type.
fn vision_media_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/png"
    }
}

/// One text region from the validation vision OCR.
struct VisionBlock {
    text: String,
    /// Normalized `[x0, y0, x1, y1]`; the whole page when the reply had none.
    bbox: [f64; 4],
}

const FULL_PAGE_BBOX: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

/// Read the vision reply as ordered regions with normalized boxes.
///
/// The prompt asks for a JSON array of `{text, bbox}`; a model may wrap it in a
/// fence or omit the box. A fenced array wins, a missing or invalid box falls
/// back to the full page (the WebView then draws no bubble outline instead of a
/// fabricated position), and a plain line list keeps working.
fn parse_vision_blocks(raw: &str) -> Vec<VisionBlock> {
    let trimmed = raw.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim_end_matches("```")
        .trim();
    if let Some(start) = unfenced.find('[') {
        if let Some(end) = unfenced.rfind(']') {
            if end > start {
                if let Ok(values) =
                    serde_json::from_str::<Vec<serde_json::Value>>(&unfenced[start..=end])
                {
                    let blocks = vision_blocks_from(values);
                    if !blocks.is_empty() {
                        return blocks;
                    }
                }
            }
        }
    }
    // A reply cut off at the token budget is still useful: every complete
    // object in it is a real region. Salvage those before deciding the reply
    // was not JSON at all.
    let salvaged = vision_blocks_from(salvage_json_objects(unfenced));
    if !salvaged.is_empty() {
        return salvaged;
    }
    // A JSON-looking reply that yielded no object is malformed, not a line
    // list. Falling back to lines here is what turned one truncated array into
    // hundreds of full-page blocks.
    if unfenced.contains('[') || unfenced.contains('{') {
        return Vec::new();
    }
    trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| VisionBlock {
            text: line.to_owned(),
            bbox: FULL_PAGE_BBOX,
        })
        .collect()
}

fn vision_blocks_from(values: Vec<serde_json::Value>) -> Vec<VisionBlock> {
    values
        .into_iter()
        .filter_map(|value| match value {
            serde_json::Value::String(text) => {
                let text = text.trim().to_owned();
                (!text.is_empty()).then_some(VisionBlock {
                    text,
                    bbox: FULL_PAGE_BBOX,
                })
            }
            serde_json::Value::Object(object) => {
                let text = object
                    .get("text")
                    .and_then(serde_json::Value::as_str)?
                    .trim()
                    .to_owned();
                if text.is_empty() {
                    return None;
                }
                Some(VisionBlock {
                    text,
                    bbox: object
                        .get("bbox")
                        .and_then(normalized_bbox)
                        .unwrap_or(FULL_PAGE_BBOX),
                })
            }
            _ => None,
        })
        .collect()
}

/// Every complete top-level `{...}` object in a possibly truncated array.
///
/// Tracks string state so a `}` inside a text value cannot close an object
/// early. An object cut in half is skipped; its neighbours are kept.
fn salvage_json_objects(text: &str) -> Vec<serde_json::Value> {
    let bytes = text.as_bytes();
    let mut objects = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, byte) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = index;
                }
                depth += 1;
            }
            b'}' => {
                if depth == 0 {
                    continue;
                }
                depth -= 1;
                if depth == 0 {
                    if let Ok(value) = serde_json::from_str(&text[start..=index]) {
                        objects.push(value);
                    }
                }
            }
            _ => {}
        }
    }
    objects
}

/// A four-number box clamped to the page and ordered x0<x1, y0<y1.
fn normalized_bbox(value: &serde_json::Value) -> Option<[f64; 4]> {
    let values = value.as_array()?;
    if values.len() != 4 {
        return None;
    }
    let mut numbers = [0.0f64; 4];
    for (index, value) in values.iter().enumerate() {
        let number = value.as_f64()?;
        if !number.is_finite() {
            return None;
        }
        numbers[index] = number.clamp(0.0, 1.0);
    }
    let [ax, ay, bx, by] = numbers;
    let (x0, x1) = if ax <= bx { (ax, bx) } else { (bx, ax) };
    let (y0, y1) = if ay <= by { (ay, by) } else { (by, ay) };
    if x1 - x0 < 1e-4 || y1 - y0 < 1e-4 {
        return None;
    }
    Some([x0, y0, x1, y1])
}

struct OcrBlock {
    source_text: String,
    polygon: Vec<Point>,
    bbox: [f64; 4],
    writing_mode: WritingMode,
    confidence: f64,
    locator: String,
    order_source: OrderSource,
    container_path: Vec<u32>,
}

fn read_ocr_blocks(
    workspace: &std::path::Path,
    job_id: &Id,
) -> Result<Vec<OcrBlock>, JobFailure> {
    let path = workspace.join(format!("ocr-{job_id}.json"));
    let bytes = std::fs::read(&path).map_err(|_| {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::Ocr)
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::Ocr)
    })?;
    let entries = value
        .get("blocks")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
                .at_stage(Stage::Ocr)
        })?;
    let mut blocks = Vec::with_capacity(entries.len());
    for (index, block) in entries.iter().enumerate() {
        let Some(source_text) = block.get("source_text").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if source_text.trim().is_empty() {
            continue;
        }
        let writing_mode = match block
            .get("writing_mode")
            .and_then(serde_json::Value::as_str)
        {
            Some("horizontal_rtl") => WritingMode::HorizontalRtl,
            Some("vertical_rl") => WritingMode::VerticalRl,
            Some("vertical_lr") => WritingMode::VerticalLr,
            _ => WritingMode::HorizontalLtr,
        };
        let order_source = match block
            .get("order_source")
            .and_then(serde_json::Value::as_str)
        {
            Some("extractor") => OrderSource::Extractor,
            Some("user") => OrderSource::User,
            _ => OrderSource::RtlSort,
        };
        let bbox = block
            .get("bbox")
            .and_then(serde_json::Value::as_array)
            .filter(|values| values.len() == 4)
            .and_then(|values| {
                Some([
                    values[0].as_f64()?,
                    values[1].as_f64()?,
                    values[2].as_f64()?,
                    values[3].as_f64()?,
                ])
            })
            .ok_or_else(|| {
                JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
                    .at_stage(Stage::Ocr)
            })?;
        let polygon = block
            .get("polygon")
            .and_then(serde_json::Value::as_array)
            .map(|points| {
                points
                    .iter()
                    .filter_map(|point| {
                        let pair = point.as_array()?;
                        Point::new(pair.first()?.as_f64()?, pair.get(1)?.as_f64()?).ok()
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let locator = block
            .get("locator")
            .and_then(serde_json::Value::as_str)
            .filter(|locator| !locator.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("ocr:v1:{index}"));
        let container_path = block
            .get("container_path")
            .and_then(serde_json::Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(serde_json::Value::as_u64)
                    .map(|value| u32::try_from(value).unwrap_or(u32::MAX))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        blocks.push(OcrBlock {
            source_text: source_text.to_owned(),
            polygon,
            bbox,
            writing_mode,
            confidence: block
                .get("confidence")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
            locator,
            order_source,
            container_path,
        });
    }
    if blocks.is_empty() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.ocr_empty",
            false,
        )
        .at_stage(Stage::Ocr));
    }
    Ok(blocks)
}

/// The `(panel, bubble)` address an engine OCR block carries, when it has one.
fn container_bubble(block: &OcrBlock) -> Option<(u32, u32)> {
    let path = &block.container_path;
    if path.len() >= 4 {
        return Some((path[1], path[2]));
    }
    None
}

/// Two fragments are consecutive lines of the same text block.
///
/// The vision OCR adapter returns one region per line or per vertical column and
/// no container path, so the block has to be rebuilt from layout: the next region
/// overlaps the previous one horizontally and sits directly below it, within one
/// line height. A region pair that fails either test starts a new block, which is
/// what keeps two adjacent bubbles or two stacked bubbles apart.
fn same_text_block(previous: &OcrBlock, next: &OcrBlock) -> bool {
    if previous.writing_mode != next.writing_mode {
        return false;
    }
    let [px0, py0, px1, py1] = previous.bbox;
    let [nx0, ny0, nx1, ny1] = next.bbox;
    let narrower = (px1 - px0).min(nx1 - nx0);
    if narrower <= 0.0 {
        return false;
    }
    let overlap = (px1.min(nx1) - px0.max(nx0)).max(0.0);
    if overlap / narrower < 0.6 {
        return false;
    }
    let height = (py1 - py0).min(ny1 - ny0);
    if height <= 0.0 {
        return false;
    }
    let gap = ny0 - py1;
    (-0.5 * height..=height).contains(&gap)
}

/// Group ordered OCR fragments into page text blocks.
///
/// One Segment is one text block, never one line: a manga bubble holds several
/// vertical columns, a caption holds several lines, and each becomes a translation
/// unit. The engine's `[page, panel, bubble, line]` path is authoritative when it
/// is present; the vision adapter supplies no path, so its regions are grouped by
/// layout instead.
fn group_page_blocks(blocks: &[OcrBlock]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let key = container_bubble(block);
        let joins = groups.last().and_then(|group| {
            let previous = &blocks[*group.last()?];
            match (container_bubble(previous), key) {
                (Some(previous_key), Some(key)) => Some(previous_key == key),
                (None, None) => Some(same_text_block(previous, block)),
                _ => Some(false),
            }
        });
        match (joins, groups.last_mut()) {
            (Some(true), Some(group)) => group.push(index),
            _ => groups.push(vec![index]),
        }
    }
    groups
}

/// One text block's source text and the scalar range each fragment occupies.
///
/// The fragments are in reading order. A newline keeps them distinct for the
/// translator and the reader without inventing punctuation between two lines of
/// the same speech, and the ranges stay within the joined text so `text_block`
/// can address its own fragment.
fn block_source_text(group: &[usize], blocks: &[OcrBlock]) -> (String, Vec<(u32, u32)>) {
    let mut source_text = String::new();
    let mut ranges: Vec<(u32, u32)> = Vec::with_capacity(group.len());
    let mut scalars: u32 = 0;
    for (position, member) in group.iter().enumerate() {
        let block = &blocks[*member];
        if position > 0 {
            source_text.push('\n');
            scalars = scalars.saturating_add(1);
        }
        let start = scalars;
        source_text.push_str(&block.source_text);
        scalars = scalars
            .saturating_add(u32::try_from(block.source_text.chars().count()).unwrap_or(u32::MAX));
        ranges.push((start, scalars));
    }
    (source_text, ranges)
}

fn commit_page_blocks(
    host: &Arc<Host>,
    job: &mut Job,
    document: &transly_core::Document,
    asset_id: &Id,
    blocks: Vec<OcrBlock>,
) -> Result<(), JobFailure> {
    enter_stage(host, job, Stage::Segment)?;
    let at = now();
    let groups = group_page_blocks(&blocks);
    let mut segments = Vec::with_capacity(groups.len());
    let mut text_blocks = Vec::with_capacity(blocks.len());
    for (index, group) in groups.iter().enumerate() {
        let (source_text, ranges) = block_source_text(group, &blocks);
        let first = &blocks[group[0]];
        let vertical = group.iter().any(|member| {
            matches!(
                blocks[*member].writing_mode,
                WritingMode::VerticalRl | WritingMode::VerticalLr
            )
        });
        let blocked = screen(&source_text);
        let segment = Segment {
            id: deterministic_id(
                "transly.segment.v1",
                &[document.id.as_str(), &first.locator],
            ),
            document_id: document.id.clone(),
            ordinal: u32::try_from(index).unwrap_or(u32::MAX),
            kind: if vertical {
                SegmentKind::Bubble
            } else {
                SegmentKind::Sentence
            },
            source_text,
            source_lang: document.source_lang.clone(),
            source_revision: 1,
            origin_key: origin_key("ocr.v1", &first.locator),
            translatable: !blocked.blocked,
            flags: SegmentFlags {
                keyword_blocked: blocked.blocked,
                matched_rule_ids: blocked.rule_ids,
                keyword_rules_version: keyword_rules_version(),
                needs_review: group
                    .iter()
                    .any(|member| blocks[*member].confidence < 0.6),
            },
            created_at: at.clone(),
            updated_at: at.clone(),
        };
        for (position, member) in group.iter().enumerate() {
            let block = &blocks[*member];
            let (source_start, source_end) = ranges[position];
            text_blocks.push(TextBlock {
                id: deterministic_id(
                    "transly.text_block.v1",
                    &[segment.id.as_str(), &block.locator],
                ),
                segment_id: segment.id.clone(),
                asset_id: Some(asset_id.clone()),
                page_index: Some(0),
                ordinal: u32::try_from(position).unwrap_or(u32::MAX),
                container_path: ContainerPath::new(block.container_path.clone())
                    .unwrap_or_else(|_| ContainerPath::new(Vec::new()).expect("empty path")),
                source_start,
                source_end,
                bbox: BBox::new(block.bbox[0], block.bbox[1], block.bbox[2], block.bbox[3]).ok(),
                polygon: Polygon::try_from(block.polygon.clone()).ok(),
                writing_mode: block.writing_mode,
                order_source: block.order_source,
                confidence: Some(block.confidence),
                style: TextBlockStyle {
                    font_family: None,
                    font_size_norm: None,
                    foreground: None,
                    background: None,
                    stroke_color: None,
                    stroke_width_norm: None,
                    rotation_deg: 0.0,
                    align: TextAlign::Start,
                    bubble_polygon: None,
                    mask_asset_id: None,
                },
                structure: TextBlockStructure {
                    block_type: BlockType::Text,
                    heading_level: None,
                    list_ordered: None,
                    list_index: None,
                    row: None,
                    column: None,
                    language: Some(label(document.source_lang.as_str())),
                    links: Vec::new(),
                    alt: None,
                    title: None,
                },
            });
        }
        segments.push(segment);
    }
    let at_for_tx = at.clone();
    let document_id = document.id.clone();
    let document_for_tx = document.id.clone();
    let blocked_count = segments
        .iter()
        .filter(|segment| segment.flags.keyword_blocked)
        .count();
    let flags = transly_core::DocumentFlags {
        keyword_blocked: blocked_count > 0,
        blocked_count: u32::try_from(blocked_count).unwrap_or(u32::MAX),
        keyword_rules_version: keyword_rules_version(),
    };
    let flags_json = serde_json::to_string(&flags).unwrap_or_else(|_| "{}".to_owned());
    let count = u64::try_from(segments.len()).unwrap_or(0);
    host.db
        .write(move |mut tx| {
            for segment in &segments {
                tx.insert_segment(segment)?;
            }
            for block in &text_blocks {
                tx.insert_text_block(block)?;
            }
            tx.set_document_flags(&document_for_tx, &flags_json, &at_for_tx)?;
            Ok(())
        })
        .map_err(JobFailure::from)?;
    job.stage = Stage::ScreenKeywords;
    job.checkpoint.stage = Stage::ScreenKeywords;
    job.checkpoint.document_revision = Some(document.revision);
    job.progress.completed = count;
    job.progress.total = Some(count);
    job.updated_at = at;
    job.event_seq = job.event_seq.saturating_add(1);
    let _ = document_id;
    persist(host, job)
}

/// Run the PDF `render_pages` stage for a page-input Job.
///
/// The source asset is a PDF, so the stage cannot carry it inline: the worker
/// resolves the granted source path, materializes the `pdf-<job>.json` manifest
/// and forwards the empty unit envelope through the dispatcher. A missing or
/// malformed source is a classified failure before the engine is reached.
fn run_render_pages(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let asset_id =
        source_asset_id(&document).ok_or_else(|| JobFailure::invalid("job.source"))?;
    let asset = host.db.get_asset(&asset_id).map_err(JobFailure::from)?;
    let path = host
        .assets
        .absolute(&asset.relative_path)
        .map_err(JobFailure::from)?;
    let workspace = host.workspace.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.workspace_unavailable",
            false,
        )
        .at_stage(Stage::RenderPages)
    })?;
    let pdf_path = path.to_string_lossy().into_owned();
    let translations = crate::pipeline_handlers::pdf::read_workspace_translations(workspace)
        .map_err(pdf_manifest_failure)?;
    crate::pipeline_handlers::pdf::produce_pdf_manifest(
        workspace,
        &job.id,
        &pdf_path,
        translations.as_ref(),
    )
    .map_err(pdf_manifest_failure)?;
    enter_stage(host, job, Stage::RenderPages)?;

    let unit = UnitSpec {
        stage: Stage::RenderPages,
        unit_key: sha256_str(&format!("render_pages.v1:{}", job.id)),
        input_fingerprint: job.input_fingerprint.clone(),
        execution_fingerprint: job.execution_fingerprint.clone(),
        payload: UnitPayload::Empty(EmptyPayload {}),
    };
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let mut observer = HostObserver::new(host, job);
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::ModelUnavailable,
            "error.engine_unavailable",
            false,
        )
        .at_stage(Stage::RenderPages)
    })?;
    let job_id_for_call = job.id.clone();
    let options_for_call = job.options.clone();
    let pipeline = job.pipeline;
    let generation = job.generation;
    let mut report = |event_stage: Stage, completed: u64, total: Option<u64>| {
        if event_stage != Stage::RenderPages {
            return;
        }
        publish_progress(host, job, Progress { completed, total, unit: ProgressUnit::Page });
    };
    let call = StageCall {
        pipeline,
        input_subtype: InputSubtype::Page,
        stage: Stage::RenderPages,
        job_id: &job_id_for_call,
        generation,
        unit: &unit,
        options: &options_for_call,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: Some(&mut report),
    };
    match host.dispatcher.dispatch(call) {
        Ok(UnitOutput::Empty(_)) => {}
        Ok(_) => {
            return Err(JobFailure::new(
                ErrorCode::InternalError,
                "stage.invalid_output",
                false,
            )
            .at_stage(Stage::RenderPages))
        }
        Err(failure) => {
            return Err(job_failure_from_stage(failure, Stage::RenderPages))
        }
    }

    // `render_pages` already assembled cross-page sentences; commit them so the
    // shared translate/export tail runs. The artifact is the only source of
    // page geometry; a missing one is a classified failure, never success.
    let segments = read_pdf_segments(workspace, &job.id, &document, &asset_id)?;
    commit_segments(host, job, &document_id, segments)
}

/// Read `render_pages-<job>.json` into ordered sentence segments.
///
/// The engine's cross-page assembly is authoritative: one segment per
/// `segments[]` entry, with the engine's stable origin key. A segment with no
/// text is a malformed artifact, not an empty success.
fn read_pdf_segments(
    workspace: &std::path::Path,
    job_id: &Id,
    document: &transly_core::Document,
    asset_id: &Id,
) -> Result<Vec<Segment>, JobFailure> {
    let _ = asset_id;
    let path = workspace.join(format!("render_pages-{job_id}.json"));
    let bytes = std::fs::read(&path).map_err(|_| {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::RenderPages)
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
        JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
            .at_stage(Stage::RenderPages)
    })?;
    let entries = value
        .get("segments")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
                .at_stage(Stage::RenderPages)
        })?;
    let at = now();
    let mut segments = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let source_text = entry
            .get("source_text")
            .and_then(serde_json::Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
                    .at_stage(Stage::RenderPages)
            })?;
        let locator = entry
            .get("origin_key")
            .and_then(serde_json::Value::as_str)
            .filter(|key| !key.is_empty())
            .ok_or_else(|| {
                JobFailure::new(ErrorCode::InternalError, "stage.invalid_output", false)
                    .at_stage(Stage::RenderPages)
            })?;
        let blocked = screen(source_text);
        segments.push(Segment {
            id: deterministic_id("transly.segment.v1", &[document.id.as_str(), locator]),
            document_id: document.id.clone(),
            ordinal: u32::try_from(index).unwrap_or(u32::MAX),
            kind: SegmentKind::Sentence,
            source_text: source_text.to_owned(),
            source_lang: document.source_lang.clone(),
            source_revision: 1,
            origin_key: origin_key("pdf.v1", locator),
            translatable: !blocked.blocked,
            flags: SegmentFlags {
                keyword_blocked: blocked.blocked,
                matched_rule_ids: blocked.rule_ids,
                keyword_rules_version: keyword_rules_version(),
                needs_review: false,
            },
            created_at: at.clone(),
            updated_at: at.clone(),
        });
    }
    if segments.is_empty() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        )
        .at_stage(Stage::RenderPages));
    }
    Ok(segments)
}

fn pdf_manifest_failure(
    error: crate::pipeline_handlers::pdf::PdfManifestError,
) -> JobFailure {
    match error {
        crate::pipeline_handlers::pdf::PdfManifestError::Missing => JobFailure::new(
            ErrorCode::SourceUnavailable,
            "stage.pdf_manifest_unavailable",
            false,
        ),
        crate::pipeline_handlers::pdf::PdfManifestError::Malformed(_) => JobFailure::new(
            ErrorCode::InvalidArgument,
            "stage.pdf_manifest_malformed",
            false,
        ),
        crate::pipeline_handlers::pdf::PdfManifestError::Io(_) => JobFailure::new(
            ErrorCode::StorageError,
            "stage.pdf_manifest_io",
            true,
        ),
    }
    .at_stage(Stage::RenderPages)
}

/// Run the translate stage when the Job has translatable segments left. A Job
/// with every segment keyword-blocked finishes after screening.
fn translate_if_needed(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    if job.cancel_requested {
        return Err(JobFailure::new(ErrorCode::Cancelled, "stage.cancelled", false));
    }
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let segments = store_ext::segment_entities(host.db.as_ref(), &document_id)
        .map_err(|error| {
            JobFailure::from(error)
        })?;
    let target_lang = job.options.target_lang.clone();
    let ordered = segments.clone();
    let total_segments = segments.len();
    // A resumed Job keeps every chunk it already committed: only a matching
    // selected model version counts as done. A fresh Job still re-runs a
    // segment that carries an older model version, which is how retranslate
    // and a changed context produce a new version.
    let resume = job.attempt > 1;
    let pending: Vec<Segment> = segments
        .into_iter()
        .filter(|segment| segment.translatable)
        .filter(|segment| {
            match store_ext::translations_for_segment(host.db.as_ref(), &segment.id, &target_lang) {
                Ok(versions) => {
                    if resume {
                        let expected = job_input_for(
                            &segment.source_text,
                            &document.source_lang,
                            &target_lang,
                        );
                        !versions.iter().any(|version| {
                            version.is_selected
                                && (version.origin == TranslationOrigin::User
                                    || version.input_fingerprint == expected)
                        })
                    } else {
                        !versions.iter().any(|version| {
                            version.is_selected && version.origin == TranslationOrigin::User
                        })
                    }
                }
                Err(_) => true,
            }
        })
        .collect();
    let already_done = u64::try_from(total_segments.saturating_sub(pending.len())).unwrap_or(0);
    job.progress = Progress {
        completed: already_done,
        total: Some(u64::try_from(total_segments).unwrap_or(0)),
        unit: ProgressUnit::Segment,
    };
    if pending.is_empty() {
        job.stage = Stage::Translate;
        job.checkpoint.stage = Stage::Translate;
        job.updated_at = now();
        job.event_seq = job.event_seq.saturating_add(1);
        return persist(host, job);
    }

    let profile =
        profile_for_job(host, job).map_err(|failure| failure.at_stage(Stage::Translate))?;
    let gate = ProviderGate {
        cloud_enabled: host.cloud_enabled_effective(),
        selected_profile_id: profile.id.clone(),
    };
    let input_refs = match source_asset_id(&document) {
        Some(asset_id) => vec![InputRef::Asset(InputAssetRef {
            kind: InputAssetTag::Asset,
            asset_id,
        })],
        None => Vec::new(),
    };
    let empty_glossary: Vec<transly_runtime::llm::GlossaryEntry> = Vec::new();
    let credential = host.resolve_credential(&profile);
    let token = host.token(&job.id);
    let supervisor = host.supervisor.as_ref().ok_or_else(|| {
        JobFailure::new(
            ErrorCode::ModelUnavailable,
            "error.engine_unavailable",
            false,
        )
        .at_stage(Stage::Translate)
    })?;

    // One model request carries at most `MAX_SEGMENTS` units. A page whose OCR
    // produced more than that (or a long PDF/transcript) is translated in
    // chunks, and each chunk is committed before the next one starts. A resume
    // therefore keeps every translated chunk and only re-runs the rest.
    job.stage = Stage::Translate;
    job.checkpoint.stage = Stage::Translate;
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)?;
    let local_lease = match profile.kind {
        transly_core::ProviderKind::Local => Some(LocalRuntimeLease::acquire(host, &profile)?),
        transly_core::ProviderKind::Cloud => None,
    };

    // `MAX_SEGMENTS` is the contract ceiling, not a good prompt size. A 256-unit
    // batch made the cloud reply truncate and fail output validation; 128 keeps
    // one request well inside the model's answer budget while still amortising
    // the round trip.
    const TRANSLATE_CHUNK: usize = 128;
    for (chunk_index, chunk) in pending.chunks(TRANSLATE_CHUNK.min(MAX_SEGMENTS)).enumerate() {
        let request = TranslationRequest {
            job_id: job.id.clone(),
            generation: job.generation,
            source_lang: document.source_lang.clone(),
            target_lang: job.options.target_lang.clone(),
            quality: job.options.quality,
            context_mode: TEXT_CONTEXT_MODE,
            segments: chunk
                .iter()
                .map(|segment| TranslationSegment {
                    segment_id: segment.id.clone(),
                    source_text: segment.source_text.clone(),
                    source_revision: segment.source_revision,
                    context: context_for(&ordered, segment),
                })
                .collect(),
            glossary: Vec::new(),
        };
        request
            .check()
            .map_err(|error| JobFailure::from(error).at_stage(Stage::Translate))?;
        let unit = UnitSpec {
            stage: Stage::Translate,
            unit_key: sha256_str(&format!("translate.v1:{}:{}", job.id, chunk_index)),
            input_fingerprint: job.input_fingerprint.clone(),
            execution_fingerprint: job.execution_fingerprint.clone(),
            payload: UnitPayload::Translate(TranslateUnit {
                segments: chunk
                    .iter()
                    .map(|segment| TranslateInputSegment {
                        segment_id: segment.id.clone(),
                        source_text: segment.source_text.clone(),
                        source_lang: segment.source_lang.clone(),
                        source_revision: segment.source_revision,
                    })
                    .collect(),
            }),
        };
        let mut context_ids: Vec<Id> = Vec::new();
        let mut redacted_ids: Vec<Id> = Vec::new();
        for segment in chunk {
            for context in context_for(&ordered, segment) {
                if !context_ids.iter().any(|id| id == &context.segment_id) {
                    context_ids.push(context.segment_id.clone());
                }
            }
            if let Some(index) = ordered.iter().position(|candidate| candidate.id == segment.id) {
                for neighbour in index.saturating_sub(1)..=(index + 1).min(ordered.len().saturating_sub(1)) {
                    if neighbour == index {
                        continue;
                    }
                    let candidate = &ordered[neighbour];
                    if candidate.flags.keyword_blocked && !redacted_ids.iter().any(|id| id == &candidate.id) {
                        redacted_ids.push(candidate.id.clone());
                    }
                }
            }
        }
        let mut observer = HostObserver {
            host,
            job_id: job.id.clone(),
            generation: job.generation,
            profile_id: job.provider_profile_id.clone(),
            context_ids,
            redacted_ids,
        };
        let run = crate::jobs::dispatch::TranslationRun {
            profile: &profile,
            gate: &gate,
            credential: credential.as_ref(),
            local: local_lease
                .as_ref()
                .and_then(|lease| lease.runtime.as_ref()),
            glossary: &empty_glossary,
            request: &request,
            cancel: &token,
        };
        let call = StageCall {
            pipeline: job.pipeline,
            input_subtype: InputSubtype::Text,
            stage: Stage::Translate,
            job_id: &job.id,
            generation: job.generation,
            unit: &unit,
            options: &job.options,
            input_refs: &input_refs,
            supervisor,
            translation: Some(&run),
            observer: &mut observer,
            progress: None,
        };
        let output = match host.dispatcher.dispatch(call) {
            Ok(UnitOutput::Translate(output)) => output,
            Ok(_) => {
                return Err(JobFailure::new(
                    ErrorCode::InternalError,
                    "stage.invalid_output",
                    false,
                )
                .at_stage(Stage::Translate))
            }
            Err(failure) => {
                return Err(job_failure_from_stage(failure, Stage::Translate))
            }
        };
        persist_translations(host, job, &profile, &document, chunk, output)?;
        job.progress.completed = job
            .progress
            .completed
            .saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
        job.updated_at = now();
        job.event_seq = job.event_seq.saturating_add(1);
        persist(host, job)?;
    }
    drop(local_lease);
    job.progress.completed = job.progress.total.unwrap_or(0);
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)
}

struct LocalRuntimeLease<'a> {
    host: &'a Host,
    profile_id: Id,
    runtime: Option<LocalLlmRuntime>,
}

impl<'a> LocalRuntimeLease<'a> {
    fn acquire(host: &'a Host, profile: &ProviderProfile) -> Result<Self, JobFailure> {
        let _transition = host.worker_transition();
        let asset_id = profile.model_ref.as_ref().ok_or_else(|| {
            JobFailure::new(ErrorCode::ModelUnavailable, "error.model_unavailable", false)
        })?;
        let asset = host.db.get_asset(asset_id).map_err(JobFailure::from)?;
        host.load_local_runtime(profile, &asset, false).map_err(|error| {
            let missing_weights = matches!(error, LlmError::Local(LocalFailure::MissingModel));
            let failure = JobFailure::from(error).at_stage(Stage::Translate);
            if missing_weights {
                if let Some(model) = &asset.metadata.model {
                    return failure.missing_component(model.catalog_id.clone());
                }
            }
            failure
        })?;
        let runtime = host.take_local_runtime(&profile.id).ok_or_else(|| {
            JobFailure::from(LlmError::Local(LocalFailure::Busy)).at_stage(Stage::Translate)
        })?;
        Ok(Self {
            host,
            profile_id: profile.id.clone(),
            runtime: Some(runtime),
        })
    }
}

impl Drop for LocalRuntimeLease<'_> {
    fn drop(&mut self) {
        let Some(mut runtime) = self.runtime.take() else {
            return;
        };
        if self.host.shutting_down() {
            return;
        }
        let _transition = self.host.worker_transition();
        if runtime.probe() == Liveness::Crashed {
            self.host.discard_crashed_local_runtime(&self.profile_id, runtime);
        } else {
            self.host.restore_local_runtime(&self.profile_id, runtime);
        }
    }
}

fn context_for(ordered: &[Segment], segment: &Segment) -> Vec<transly_runtime::llm::ContextSegment> {
    let Some(index) = ordered.iter().position(|candidate| candidate.id == segment.id) else {
        return Vec::new();
    };
    let mut context = Vec::new();
    for neighbour in index.saturating_sub(1)..=(index + 1).min(ordered.len().saturating_sub(1)) {
        if neighbour == index {
            continue;
        }
        let candidate = &ordered[neighbour];
        let blocked = candidate.flags.keyword_blocked || !candidate.translatable;
        context.push(transly_runtime::llm::ContextSegment {
            segment_id: candidate.id.clone(),
            source_text: if blocked {
                "[blocked]".to_owned()
            } else {
                candidate.source_text.clone()
            },
            source_revision: candidate.source_revision,
        });
    }
    context
}

fn run_export(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    enter_stage(host, job, Stage::Export)?;
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let ordered = store_ext::segment_entities(host.db.as_ref(), &document_id)
        .map_err(JobFailure::from)?;
    let target_lang = job.options.target_lang.clone();
    let mut items = Vec::new();
    for (index, segment) in ordered.iter().enumerate() {
        let times = transly_core::origin_time_range(segment.origin_key.as_str());
        let versions = store_ext::translations_for_segment(
            host.db.as_ref(),
            &segment.id,
            &target_lang,
        )
        .map_err(JobFailure::from)?;
        let selected = versions.iter().find(|version| version.is_selected);
        let target_text = match selected {
            Some(version) => {
                let mut offset = 0u32;
                let mut text = String::new();
                loop {
                    let range = host
                        .db
                        .read_text_range(
                            transly_core::TextEntityKind::Translation,
                            &version.id,
                            "text",
                            version.version,
                            offset,
                            262_144,
                        )
                        .map_err(JobFailure::from)?;
                    text.push_str(&range.text);
                    match range.next_offset {
                        Some(next) => offset = next,
                        None => break,
                    }
                }
                Some(text)
            }
            None => None,
        };
        let expected_input =
            job_input_for(&segment.source_text, &document.source_lang, &target_lang);
        let stale = selected
            .map(|version| version.input_fingerprint != expected_input)
            .unwrap_or(false);
        items.push(transly_core::DocumentExportItem {
            ordinal: u32::try_from(index).unwrap_or(u32::MAX),
            kind: document.kind.clone(),
            source_text: segment.source_text.clone(),
            target_text,
            start_ms: times.map(|(start, _)| start),
            end_ms: times.map(|(_, end)| end),
            source: subtitle_source_for(segment.origin_key.as_str()),
            keyword_blocked: segment.flags.keyword_blocked,
            stale,
            page: None,
            bbox: None,
        });
    }
    let export = transly_core::DocumentExport {
        schema_version: 1,
        kind: transly_core::ExportKindDocument::DocumentExport,
        document_id: document.id.clone(),
        source_lang: document.source_lang.clone(),
        target_lang: target_lang.clone(),
        quality: job.options.quality,
        title: document.title.clone(),
        reading_direction: document.metadata.reading_direction,
        items,
    };
    export
        .validate()
        .map_err(|_| JobFailure::invalid("export.document"))?;
    let output_format = job.options.output_format;
    let bytes = crate::jobs::export::render_export(&export, output_format).map_err(|error| {
        JobFailure::invalid(error.message_key()).at_stage(Stage::Export)
    })?;
    let relative = crate::jobs::export::export_relative_path(
        &document.id,
        document.revision,
        job.options.output_format,
        job.options.rerun_nonce.as_deref(),
    );
    let asset_id = crate::jobs::export::export_asset_id(
        &document.id,
        document.revision,
        job.options.output_format,
        job.options.rerun_nonce.as_deref(),
    );
    // Export identity is deterministic per (document, revision, format,
    // nonce). A second request for the same artifact — the Job's own tail plus
    // an explicit export, for example — reuses the committed file instead of
    // inserting a duplicate Asset row.
    match host.db.get_asset(&asset_id) {
        Ok(_existing) => {
            job.progress.completed = 1;
            job.updated_at = now();
            job.event_seq = job.event_seq.saturating_add(1);
            return persist(host, job);
        }
        Err(StoreError::NotFound(_)) => {}
        Err(error) => return Err(JobFailure::from(error).at_stage(Stage::Export)),
    }
    let final_path = host.assets.absolute(&relative).map_err(JobFailure::from)?;
    if final_path.exists() && !final_path.is_file() {
        return Err(JobFailure::new(
            ErrorCode::StorageError,
            "error.storage_error",
            true,
        )
        .at_stage(Stage::Export));
    }
    let staged = host.assets.prepare_bytes(&relative, &bytes).map_err(JobFailure::from)?;
    let sha = staged.sha256().clone();
    let size = staged.byte_size();
    let published = staged.rename().map_err(JobFailure::from)?;
    let created_at = now();
    let asset = transly_core::Asset {
        id: asset_id,
        document_id: Some(document.id.clone()),
        job_id: Some(job.id.clone()),
        parent_asset_id: None,
        kind: transly_core::AssetKind::Export,
        retention: transly_core::Retention::Persistent,
        relative_path: published.relative_path().to_owned(),
        sha256: Some(sha),
        mime_type: export_mime_type(output_format).to_owned(),
        byte_size: size,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: transly_core::AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: created_at.clone(),
    };
    host.db
        .write(move |tx| tx.insert_asset(&asset))
        .map_err(JobFailure::from)?;
    job.progress.completed = 1;
    job.updated_at = created_at;
    job.event_seq = job.event_seq.saturating_add(1);
    persist(host, job)
}

/// The origin-key prefix for a `segment` stage result, so a later export can
/// tell a subtitle cue from a plain text sentence without guessing.
fn segment_extractor(pipeline: Pipeline) -> &'static str {
    match pipeline {
        Pipeline::Subtitle => "subtitle.v1",
        _ => "text.v1",
    }
}

/// The source label a subtitle-format export carries for this segment.
fn subtitle_source_for(origin_key: &str) -> Option<transly_core::SubtitleSource> {
    if origin_key.starts_with("asr.v1:") {
        Some(transly_core::SubtitleSource::Asr)
    } else if origin_key.starts_with("hardsub.v1:") {
        Some(transly_core::SubtitleSource::Hardsub)
    } else if origin_key.starts_with("both.v1:") {
        Some(transly_core::SubtitleSource::Both)
    } else if origin_key.starts_with("subtitle.v1:") {
        Some(transly_core::SubtitleSource::Srt)
    } else {
        None
    }
}

fn export_mime_type(output_format: transly_core::OutputFormat) -> &'static str {
    match output_format {
        transly_core::OutputFormat::Json => "application/json",
        transly_core::OutputFormat::Srt => "application/x-subrip",
        transly_core::OutputFormat::Ass => "text/x-ssa",
        transly_core::OutputFormat::Vtt => "text/vtt",
        transly_core::OutputFormat::Png => "image/png",
        transly_core::OutputFormat::Webp => "image/webp",
        transly_core::OutputFormat::Pdf => "application/pdf",
        transly_core::OutputFormat::None => "application/octet-stream",
    }
}

/// Run the shared tail of every source pipeline: translate the committed
/// segments, then export when this Job asked for a file. A Job created only to
/// view its result leaves `output_format = none`, so it never writes an export
/// it did not request.
fn finish_job_tail(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    translate_if_needed(host, job)?;
    if job.options.output_format == OutputFormat::None {
        return Ok(());
    }
    run_export(host, job)
}

/// Turn the committed speech cues into ordered sentence segments.
///
/// The speech pipeline stops at `transcribe`; the subtitle cue rows are the
/// canonical transcription. Segments keep the cue's absolute time in their
/// origin locator so the same SRT export renders them without a second pass.
fn segments_from_speech_cues(host: &Arc<Host>, job: &mut Job) -> Result<(), JobFailure> {
    let document_id = job
        .document_id
        .clone()
        .ok_or_else(|| JobFailure::invalid("job.document"))?;
    let document = host
        .db
        .get_document_entity(&document_id)
        .map_err(JobFailure::from)?;
    let cues = host
        .db
        .get_document_subtitle_cues(&document_id)
        .map_err(JobFailure::from)?;
    let source: Vec<SubtitleCue> = cues
        .into_iter()
        .filter(|cue| cue.role == SubtitleRole::Source)
        .collect();
    if source.is_empty() {
        return Err(JobFailure::invalid("job.segments"));
    }
    let at = now();
    let segments: Vec<Segment> = source
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let locator = format!("asr.v1:{}-{}", cue.start_ms, cue.end_ms);
            let text = cue.lines.join("\n");
            let blocked = screen(&text);
            Segment {
                id: deterministic_id(
                    "transly.segment.v1",
                    &[document_id.as_str(), &locator],
                ),
                document_id: document_id.clone(),
                ordinal: u32::try_from(index).unwrap_or(u32::MAX),
                kind: SegmentKind::Sentence,
                source_text: text,
                source_lang: document.source_lang.clone(),
                source_revision: 1,
                origin_key: label(&locator),
                translatable: !blocked.blocked,
                flags: SegmentFlags {
                    keyword_blocked: blocked.blocked,
                    matched_rule_ids: blocked.rule_ids,
                    keyword_rules_version: keyword_rules_version(),
                    needs_review: false,
                },
                created_at: at.clone(),
                updated_at: at.clone(),
            }
        })
        .collect();
    commit_segments(host, job, &document_id, segments)
}

fn persist_translations(
    host: &Arc<Host>,
    job: &Job,
    profile: &transly_core::ProviderProfile,
    document: &transly_core::Document,
    sources: &[Segment],
    output: TranslateOutput,
) -> Result<(), JobFailure> {
    let at = now();
    let parameters = execution_parameters(&profile.defaults);
    let template = transly_runtime::llm::TEMPLATE_VERSION;
    let glossary_fingerprint = host
        .db
        .glossary_fingerprint(&document.source_lang, &document.target_lang)
        .map_err(JobFailure::from)?;
    let job_id = job.id.clone();
    let generation = job.generation;
    let requested = job.execution_fingerprint.clone();
    let target_lang = job.options.target_lang.clone();
    let quality = job.options.quality;
    let template_version = label(template);
    let template_hash = transly_runtime::llm::prompt_template_sha256();
    let source_lang = document.source_lang.clone();
    let source_map: std::collections::BTreeMap<String, Segment> = sources
        .iter()
        .map(|segment| (segment.id.as_str().to_owned(), segment.clone()))
        .collect();
    let items: Vec<(Id, String, Segment)> = output
        .segments
        .iter()
        .filter_map(|translated| {
            source_map
                .get(translated.segment_id.as_str())
                .map(|source| {
                    (
                        crate::jobs::util::new_id(),
                        translated.text.clone(),
                        source.clone(),
                    )
                })
        })
        .collect();
    if items.len() != output.segments.len() {
        return Err(JobFailure::new(
            ErrorCode::InternalError,
            "stage.invalid_output",
            false,
        ));
    }

    host.db
        .write(move |tx| {
            let current = tx.job(&job_id)?.ok_or(StoreError::NotFound("job"))?;
            if current.generation != generation
                || current.cancel_requested
                || current.state != JobState::Running
            {
                return Err(StoreError::RevisionConflict);
            }
            for (translation_id, text, source) in items {
                let version = max_version_in(&tx, &source.id, &target_lang)? + 1;
                let translation = Translation {
                    id: translation_id,
                    segment_id: source.id.clone(),
                    target_lang: target_lang.clone(),
                    version,
                    text: text.clone(),
                    origin: TranslationOrigin::Model,
                    quality,
                    provider_profile_id: current.provider_profile_id.clone(),
                    provider_profile_revision: current.provider_profile_revision,
                    job_id: Some(job_id.clone()),
                    source_revision: source.source_revision,
                    input_fingerprint: job_input_for(&source.source_text, &source_lang, &target_lang),
                    execution_fingerprint: requested.clone(),
                    glossary_fingerprint: glossary_fingerprint.clone(),
                    context: TranslationContext {
                        mode: ContextMode::SentenceWindow,
                        segment_ids: Vec::new(),
                        source_revisions: Vec::new(),
                        context_hash: sha256_str(&format!("context.v1:{}", source.id)),
                        prompt_template_version: template_version.clone(),
                    },
                    provenance: TranslationProvenance {
                        model_label: label(&current
                            .execution
                            .attempts
                            .last()
                            .map(|attempt| attempt.effective_fingerprint.as_str().to_owned())
                            .unwrap_or_else(|| "model".to_owned())),
                        model_sha256: None,
                        runtime_version: None,
                        model_files: Vec::new(),
                        template_hash: Some(template_hash.clone()),
                        requested_execution_fingerprint: requested.clone(),
                        parameters: parameters.clone(),
                        usage: TranslationUsage {
                            input_tokens: None,
                            output_tokens: None,
                        },
                        provider_kind: transly_core::ProvenanceKind::Cloud,
                        source_text_hash: sha256_str(&source.source_text),
                    },
                    qa: TranslationQa {
                        back_translation: None,
                        flags: Vec::new(),
                        reviewed: false,
                    },
                    is_selected: false,
                    created_at: at.clone(),
                };
                tx.insert_translation(&translation)?;
                tx.select_translation(
                    &source.id,
                    &translation.id,
                    source.source_revision,
                )?;
            }
            Ok(())
        })
        .map_err(|error| {
            JobFailure::from(error)
        })
}

fn max_version_in(
    tx: &transly_store::WriterTx<'_>,
    segment_id: &Id,
    target_lang: &transly_core::Lang,
) -> Result<u32, StoreError> {
    let value: Option<i64> = tx.connection().query_row(
        "SELECT MAX(version) FROM translation WHERE segment_id = ?1 AND target_lang = ?2",
        [segment_id.as_str(), target_lang.as_str()],
        |row| row.get(0),
    )?;
    Ok(value
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0))
}

fn job_input_for(source_text: &str, source_lang: &transly_core::Lang, target_lang: &transly_core::Lang) -> transly_core::Digest {
    sha256_str(&format!(
        "input.v1:{}:{}:{}",
        source_lang.as_str(),
        target_lang.as_str(),
        source_text
    ))
}

pub(crate) fn interrupt(host: &Host, job: &mut Job, failure: JobFailure) {
    job.state = JobState::Interrupted;
    job.error = Some(job_error(&failure));
    job.updated_at = now();
    job.event_seq = job.event_seq.saturating_add(1);
    if persist_transition(host, job) {
        host.forget_token(&job.id);
    }
}

pub(crate) fn finish(host: &Host, job: &mut Job, state: JobState, error: Option<JobFailure>) {
    if job.pipeline == Pipeline::VideoLink
        && job.state != JobState::Running
        && video_source_stage(job.stage)
        && job.error.as_ref().is_some_and(|error| error.details.model_download.is_some())
    {
        if let (Some(supervisor), Some(input)) = (&host.supervisor, host.video_ref(&job.id)) {
            let mut observer = HostObserver::new(host, job);
            let _ = run_video_stage(host, job, supervisor, &[input], &mut observer, Stage::Cleanup);
        }
    }
    set_terminal(job, state, error.as_ref());
    if persist_transition(host, job) {
        cleanup_finished(host, job, error.as_ref());
    }
}

fn set_terminal(job: &mut Job, state: JobState, error: Option<&JobFailure>) {
    let at = now();
    job.state = state;
    job.stage = Stage::Cleanup;
    if state != JobState::Cancelled {
        job.cancel_requested = false;
    }
    job.finished_at = Some(at.clone());
    job.updated_at = at;
    job.event_seq = job.event_seq.saturating_add(1);
    job.terminal_outcome = match state {
        JobState::Succeeded => Some(TerminalOutcome::Succeeded),
        JobState::Failed => Some(TerminalOutcome::Failed),
        JobState::Cancelled => Some(TerminalOutcome::Cancelled),
        _ => None,
    };
    job.error = error.map(job_error);
}

fn cleanup_finished(host: &Host, job: &Job, error: Option<&JobFailure>) {
    if job.pipeline == Pipeline::VideoLink {
        release_video_source(host, &job.id);
    }
    log_job_finished(job, job.state, error);
    if let Some(failure) = error {
        log_missing_component(&job.id, failure);
    }
    host.forget_token(&job.id);
    // An unsaved recording is deleted with its Job generation; an explicit
    // `retain_recording` already promoted the Asset to `persistent`, so it is
    // left untouched by this sweep.
    let _ = host.delete_job_temp_assets(&job.id);
}

/// One `stage_started` entry: the Job, its generation and the stage it is
/// about to run. The viewer pairs it with the matching `stage_finished`.
fn log_stage_started(job: &Job, stage: Stage) {
    let mut event = crate::logging::LogEvent::new("info", "jobs", "stage_started");
    event.job_id = Some(job.id.as_str().to_owned());
    event.generation = Some(job.generation);
    event.stage = Some(stage.as_str());
    crate::logging::log_event(event);
}

/// One `stage_finished` entry. A failed stage is `error` level and names its
/// classified code; a success is `info` and carries the wall time only.
fn log_stage_finished(
    job: &Job,
    stage: Stage,
    duration_ms: u64,
    error_code: Option<&'static str>,
) {
    let level = if error_code.is_some() { "error" } else { "info" };
    let mut event = crate::logging::LogEvent::new(level, "jobs", "stage_finished");
    event.job_id = Some(job.id.as_str().to_owned());
    event.generation = Some(job.generation);
    event.stage = Some(stage.as_str());
    event.duration_ms = Some(duration_ms);
    event.error_code = error_code.map(str::to_owned);
    crate::logging::log_event(event);
}

/// The terminal entry: one line per Job outcome. A failed Job names the
/// classified code; a successful or cancelled Job carries no error.
fn log_job_finished(job: &Job, state: JobState, error: Option<&JobFailure>) {
    let (code, level) = match state {
        JobState::Succeeded => ("job_succeeded", "info"),
        JobState::Failed => ("job_failed", "error"),
        JobState::Cancelled => ("job_cancelled", "info"),
        _ => return,
    };
    let mut event = crate::logging::LogEvent::new(level, "jobs", code);
    event.job_id = Some(job.id.as_str().to_owned());
    event.generation = Some(job.generation);
    event.stage = Some(error.and_then(|failure| failure.stage).unwrap_or(job.stage).as_str());
    event.message_key = error.map(|failure| failure.message_key);
    event.error_code = error.map(|failure| failure.code.as_str().to_owned());
    crate::logging::log_event(event);
}

/// The one diagnostic line a deterministic install problem writes: the Job, the
/// stage and the absent component.
///
/// A dependency failure is the only Job failure that is diagnosable at all
/// without the user opening the engine stderr: it names the missing install and
/// never retries itself, so the log answers "why did this stop" directly. Every
/// other failure stays out of the file because its classification text is
/// already on stderr. No URL, path, cookie or secret can reach the entry: the
/// component is a stable name and the log sink drops anything wider.
fn log_missing_component(job_id: &Id, failure: &JobFailure) {
    let Some(component) = failure.component.as_ref() else {
        return;
    };
    let mut event = crate::logging::LogEvent::new("warn", "jobs", "dependency_missing");
    event.job_id = Some(job_id.as_str().to_owned());
    event.stage = failure.stage.map(Stage::as_str);
    event.missing_component = Some(component.as_str().to_owned());
    crate::logging::log_event(event);
}

/// Convert a dispatcher `StageFailure` into the job-layer failure on the stage it
/// failed, keeping any video-link domain code and missing-dependency component so
/// `Job.error` names the exact rule and the absent install.
fn job_failure_from_stage(
    failure: crate::jobs::dispatch::StageFailure,
    stage: Stage,
) -> JobFailure {
    let mut job =
        JobFailure::new(failure.code, failure.message_key, failure.retryable).at_stage(stage);
    if let Some(code) = failure.domain_code {
        job = job.domain_code(code);
    }
    if let Some(component) = failure.component {
        job = job.missing_component(component);
    }
    job
}

fn job_error(failure: &JobFailure) -> JobError {
    let (domain, domain_code) = match failure.domain_code {
        Some(code) => (Some(code.domain()), Some(code)),
        None => (None, None),
    };
    JobError {
        code: failure.code,
        domain,
        domain_code,
        stage: failure.stage.unwrap_or(Stage::Segment),
        retryable: failure.retryable,
        message_key: label(failure.message_key),
        details: JobErrorDetails {
            segment_id: None,
            asset_id: None,
            component: failure.component.clone(),
            model_download: failure.model_download.clone(),
            model_install_error: failure.model_install_error.clone(),
        },
    }
}

fn public_event(job: &Job) -> transly_core::JobEvent {
    transly_core::JobEvent {
        schema_version: 1,
        event: transly_core::JobEventKind::State,
        job_id: job.id.clone(),
        document_id: job.document_id.clone(),
        generation: job.generation,
        event_seq: job.event_seq,
        state: job.state,
        stage: job.stage,
        progress: job.progress.clone(),
        warnings: job.warnings.iter().take(10).cloned().collect(),
        warnings_count: u32::try_from(job.warnings.len()).unwrap_or(u32::MAX),
        error: job.error.clone(),
        updated_at: job.updated_at.clone(),
    }
}

/// A rejected start, interruption or finish must not strand a pending cancellation.
fn persist_transition(host: &Host, job: &Job) -> bool {
    match persist(host, job) {
        Ok(()) => return true,
        Err(error) if error.code == ErrorCode::RevisionConflict => {}
        Err(_) => return false,
    }
    let id = job.id.clone();
    let generation = job.generation;
    let cancelled = host.db.write(move |tx| {
        let mut current = tx.job(&id)?.ok_or(StoreError::NotFound("job"))?;
        if current.generation != generation || current.state != JobState::Cancelling || !current.cancel_requested {
            return Err(StoreError::RevisionConflict);
        }
        set_terminal(&mut current, JobState::Cancelled, None);
        tx.update_job(&current, generation)?;
        Ok(current)
    });
    if let Ok(current) = cancelled {
        let _ = host.publish(JobHostEvent::Job(public_event(&current)));
        cleanup_finished(host, &current, None);
    }
    false
}

fn persist(host: &Host, job: &Job) -> Result<(), JobFailure> {
    host.db.update_job(job.clone(), job.generation).map_err(|error| {
        JobFailure::from(error)
    })?;
    let _ = host.publish(JobHostEvent::Job(public_event(job)));
    Ok(())
}

struct HostObserver<'a> {
    host: &'a Host,
    job_id: Id,
    generation: u32,
    profile_id: Option<Id>,
    context_ids: Vec<Id>,
    redacted_ids: Vec<Id>,
}

impl<'a> HostObserver<'a> {
    fn new(host: &'a Host, job: &Job) -> Self {
        Self {
            host,
            job_id: job.id.clone(),
            generation: job.generation,
            profile_id: job.provider_profile_id.clone(),
            context_ids: Vec::new(),
            redacted_ids: Vec::new(),
        }
    }
}

impl StageObserver for HostObserver<'_> {
    fn model_request_started(&mut self, stage: Stage, segment_ids: &[Id], profile_id: &Id) {
        self.profile_id = Some(profile_id.clone());
        self.host.record_observation(ModelCallObservation {
            job_id: self.job_id.clone(),
            generation: self.generation,
            stage,
            segment_ids: segment_ids.to_vec(),
            context_segment_ids: self.context_ids.clone(),
            redacted_context_segment_ids: self.redacted_ids.clone(),
            provider_profile_id: profile_id.clone(),
            model_label: String::new(),
            outcome: ModelCallOutcome::Started,
        });
        let _ = self.host.publish(JobHostEvent::ModelRequestStarted {
            job_id: self.job_id.clone(),
            generation: self.generation,
            stage,
            segment_ids: segment_ids.to_vec(),
        });
    }

    fn model_request_finished(
        &mut self,
        stage: Stage,
        outcome: ModelCallOutcome,
        model_label: Option<&str>,
    ) {
        self.host.record_observation(ModelCallObservation {
            job_id: self.job_id.clone(),
            generation: self.generation,
            stage,
            segment_ids: Vec::new(),
            context_segment_ids: Vec::new(),
            redacted_context_segment_ids: Vec::new(),
            provider_profile_id: self
                .profile_id
                .clone()
                .unwrap_or_else(|| {
                    Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f60")
                        .expect("static id")
                }),
            model_label: model_label.unwrap_or_default().to_owned(),
            outcome,
        });
        let _ = self.host.publish(JobHostEvent::ModelRequestFinished {
            job_id: self.job_id.clone(),
            generation: self.generation,
            stage,
            outcome,
        });
    }
}

#[allow(dead_code)]
fn unused_marker(_: Time, _: JobOptions, _: Database) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::dispatch::StageFailure;
    use crate::jobs::host::{JobHost, JobHostConfig, ModelAutoInstaller};
    use transly_core::VideoLinkError;

    #[test]
    fn vision_blocks_keep_json_bboxes_and_fall_back_to_lines() {
        let fenced = "```json\n[{\"text\":\"こんにちは\",\"bbox\":[0.1,0.2,0.3,0.4]},{\"text\":\"世界\"}]\n```";
        let blocks = parse_vision_blocks(fenced);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "こんにちは");
        assert_eq!(blocks[0].bbox, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(blocks[1].text, "世界");
        assert_eq!(blocks[1].bbox, FULL_PAGE_BBOX);
        let bare = "[\"一行目\",\"二行目\"]";
        assert_eq!(
            parse_vision_blocks(bare)
                .iter()
                .map(|block| block.text.as_str())
                .collect::<Vec<_>>(),
            vec!["一行目", "二行目"]
        );
        assert_eq!(parse_vision_blocks("一行目\n\n二行目").len(), 2);
        assert!(parse_vision_blocks("   \n  ").is_empty());
    }

    #[test]
    fn truncated_vision_json_keeps_every_complete_object() {
        let text = "[{\"text\":\"一\",\"bbox\":[0.1,0.1,0.2,0.2]},{\"text\":\"二\",\"bbox\":[0.3,0.3,0.4,0.4]},{\"text\":\"三\",\"bbox\":[0.";
        let blocks = parse_vision_blocks(text);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "一");
        assert_eq!(blocks[0].bbox, [0.1, 0.1, 0.2, 0.2]);
        assert_eq!(blocks[1].text, "二");
    }

    #[test]
    fn json_looking_garbage_is_not_read_as_a_line_list() {
        assert!(parse_vision_blocks("[\n{\"text\": \"未闭合\"\n").is_empty());
        assert!(parse_vision_blocks("{\"text\": \"未闭合\"").is_empty());
    }

    #[test]
    fn vision_bbox_is_clamped_ordered_and_rejects_degenerate_boxes() {
        use serde_json::json;
        assert_eq!(
            normalized_bbox(&json!([0.3, 0.4, 0.1, 0.2])),
            Some([0.1, 0.2, 0.3, 0.4])
        );
        assert_eq!(
            normalized_bbox(&json!([-0.2, 0.5, 1.4, 0.9])),
            Some([0.0, 0.5, 1.0, 0.9])
        );
        assert_eq!(normalized_bbox(&json!([0.5, 0.5, 0.5, 0.7])), None);
        assert_eq!(normalized_bbox(&json!([0, 0, 1])), None);
    }

    #[test]
    fn vision_lines_group_into_their_text_block() {
        // The real shape the vision adapter returns for one manga page: one
        // region per vertical column, no container path, each box as wide as the
        // bubble and as tall as one line.
        let mut blocks = Vec::new();
        for (index, text) in [
            "1卿室の第2王妃兵は6人全員",
            "念能力者ではないと判断したが…",
            "オレはヒュリコフ程の目利きではない",
            "手練れであれば非能力者を装い",
            "オレを欺く事は可能…!!",
        ]
        .iter()
        .enumerate()
        {
            let top = 0.028 + 0.019 * index as f64;
            blocks.push(ocr_block(
                text,
                [0.755, top, 0.907, top + 0.016],
                WritingMode::HorizontalLtr,
                Vec::new(),
            ));
        }
        // A second bubble of the same panel, then the same column band again one
        // panel lower: neither may join the first block.
        blocks.push(ocr_block(
            "だとするとな機中だった4人にオレが尋問",
            [0.573, 0.028, 0.725, 0.044],
            WritingMode::HorizontalLtr,
            Vec::new(),
        ));
        blocks.push(ocr_block(
            "まあオレはそんな動きは",
            [0.755, 0.379, 0.907, 0.395],
            WritingMode::HorizontalLtr,
            Vec::new(),
        ));

        assert_eq!(
            group_page_blocks(&blocks),
            vec![vec![0, 1, 2, 3, 4], vec![5], vec![6]]
        );
    }

    #[test]
    fn a_gap_or_a_new_column_band_starts_another_block() {
        let blocks = vec![
            ocr_block("上", [0.2, 0.2, 0.4, 0.216], WritingMode::HorizontalLtr, Vec::new()),
            ocr_block("下", [0.2, 0.32, 0.4, 0.336], WritingMode::HorizontalLtr, Vec::new()),
            ocr_block("横", [0.5, 0.32, 0.7, 0.336], WritingMode::HorizontalLtr, Vec::new()),
        ];
        assert_eq!(group_page_blocks(&blocks), vec![vec![0], vec![1], vec![2]]);
    }

    #[test]
    fn container_path_is_the_bubble_address_when_the_engine_supplies_it() {
        let blocks = vec![
            ocr_block("一", [0.7, 0.1, 0.74, 0.3], WritingMode::VerticalRl, vec![0, 0, 0, 0]),
            ocr_block("二", [0.7, 0.32, 0.74, 0.5], WritingMode::VerticalRl, vec![0, 0, 0, 1]),
            ocr_block("三", [0.6, 0.1, 0.64, 0.3], WritingMode::VerticalRl, vec![0, 0, 1, 0]),
        ];
        assert_eq!(group_page_blocks(&blocks), vec![vec![0, 1], vec![2]]);
    }

    #[test]
    fn a_block_text_keeps_fragment_scalar_ranges_within_it() {
        let blocks = vec![
            ocr_block(
                "こんにちは",
                [0.2, 0.2, 0.4, 0.216],
                WritingMode::HorizontalLtr,
                Vec::new(),
            ),
            ocr_block(
                "世界",
                [0.2, 0.22, 0.4, 0.236],
                WritingMode::HorizontalLtr,
                Vec::new(),
            ),
        ];
        let (text, ranges) = block_source_text(&[0, 1], &blocks);
        assert_eq!(text, "こんにちは\n世界");
        assert_eq!(ranges, vec![(0, 5), (6, 8)]);
        for (start, end) in ranges {
            let slice: String = text
                .chars()
                .skip(start as usize)
                .take((end - start) as usize)
                .collect();
            assert!(slice.chars().all(|character| character != '\n'));
        }
    }

    fn ocr_block(
        text: &str,
        bbox: [f64; 4],
        writing_mode: WritingMode,
        container_path: Vec<u32>,
    ) -> OcrBlock {
        OcrBlock {
            source_text: text.to_owned(),
            polygon: Vec::new(),
            bbox,
            writing_mode,
            confidence: 1.0,
            locator: format!("test:{text}"),
            order_source: OrderSource::Extractor,
            container_path,
        }
    }

    #[test]
    fn optional_picture_does_not_swallow_link_restrictions() {
        let region = JobFailure::new(ErrorCode::InvalidArgument, "stage.video_hardsub_region_invalid", false)
            .domain_code(VideoLinkError::HardsubRegionInvalid);
        assert!(picture_source_is_optional(&region));
        let restricted = JobFailure::new(ErrorCode::SourceUnavailable, "stage.video_region_restricted", false)
            .domain_code(VideoLinkError::RegionRestricted);
        assert!(!picture_source_is_optional(&restricted));
        assert!(!asr_source_is_optional(&restricted));
        let silent = JobFailure::new(ErrorCode::SourceUnavailable, "error.no_audio_track", false)
            .domain_code(VideoLinkError::NoAudioTrack);
        assert!(asr_source_is_optional(&silent));
        assert_eq!(subtitle_source_for("both.v1:both:v1:0-500"), Some(transly_core::SubtitleSource::Both));
    }

    #[test]
    fn a_video_stage_failure_keeps_its_domain_code_in_job_error() {
        let failure = StageFailure::new(
            ErrorCode::LocalInferenceFailed,
            "error.local_inference_failed",
        )
        .domain_code(VideoLinkError::RegionRestricted);
        let job = job_failure_from_stage(failure, Stage::ProbeMedia);
        let error = job_error(&job);
        assert_eq!(error.domain, Some(ErrorDomain::VideoLink));
        assert_eq!(
            error.domain_code,
            Some(transly_core::DomainCode::VideoLink(
                VideoLinkError::RegionRestricted
            ))
        );
        assert_eq!(error.stage, Stage::ProbeMedia);
        assert_eq!(error.code, ErrorCode::LocalInferenceFailed);
    }

    #[test]
    fn a_web_url_rejection_keeps_its_web_domain_code_in_job_error() {
        let failure = StageFailure::new(ErrorCode::InvalidArgument, "stage.web_query_not_durable")
            .domain_code(transly_core::WebLinkError::QueryNotDurable);
        let job = job_failure_from_stage(failure, Stage::ResolveLink);
        let error = job_error(&job);
        assert_eq!(error.domain, Some(ErrorDomain::WebLink));
        assert_eq!(
            error.domain_code,
            Some(transly_core::DomainCode::WebLink(
                transly_core::WebLinkError::QueryNotDurable
            ))
        );
        assert!(!error.retryable);
    }

    #[test]
    fn a_stage_failure_without_a_domain_code_stays_unqualified() {
        let failure = StageFailure::new(ErrorCode::InternalError, "stage.engine_failed");
        let job = job_failure_from_stage(failure, Stage::Segment);
        let error = job_error(&job);
        assert_eq!(error.domain, None);
        assert_eq!(error.domain_code, None);
        assert_eq!(error.details.component, None);
    }

    #[test]
    fn a_missing_dependency_component_reaches_job_error_details() {
        let component = label("onnxruntime");
        let failure = StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
            .missing_component(component.clone());
        let job = job_failure_from_stage(failure, Stage::Segment);
        let error = job_error(&job);
        assert_eq!(error.code, ErrorCode::DependencyMissing);
        assert_eq!(error.message_key.as_str(), "stage.dependency_missing");
        assert!(!error.retryable);
        assert_eq!(error.details.component, Some(component));
        error.validate().expect("the component detail is valid");
    }

    /// Every `dependency_missing` entry the log sink wrote under `root/logs`.
    fn dependency_entries(root: &std::path::Path) -> Vec<serde_json::Value> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(root.join("logs")).expect("read logs") {
            let path = entry.expect("log entry").path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("log") {
                continue;
            }
            let raw = std::fs::read_to_string(&path).expect("read log file");
            for line in raw.lines() {
                let value: serde_json::Value = serde_json::from_str(line).expect("json log line");
                if value["code"] == "dependency_missing" {
                    entries.push(value);
                }
            }
        }
        entries
    }

    #[test]
    fn an_asr_stage_failure_keeps_its_missing_component_and_writes_one_log_entry() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::logging::install(Some(root.path()), "test-build");
        let job_id = Id::try_from("00000000-0000-7000-8000-000000000070".to_owned())
            .expect("job id");
        // The exact mapping `dispatch_speech_asr` performs on a real audio Job.
        let failure = StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
            .missing_component(label("ffprobe"));
        let dependency = job_failure_from_stage(failure, Stage::Transcribe);
        let error = job_error(&dependency);
        assert_eq!(error.code, ErrorCode::DependencyMissing);
        assert_eq!(error.stage, Stage::Transcribe);
        assert!(!error.retryable);
        assert_eq!(error.details.component, Some(label("ffprobe")));
        log_missing_component(&job_id, &dependency);
        // A failure that names no component must not write the line.
        let other = JobFailure::new(ErrorCode::InternalError, "stage.engine_failed", false)
            .at_stage(Stage::Transcribe);
        log_missing_component(&job_id, &other);

        let entries = dependency_entries(root.path());
        assert_eq!(entries.len(), 1, "expected exactly one entry: {entries:?}");
        let entry = &entries[0];
        assert_eq!(entry["level"], "warn");
        assert_eq!(entry["component"], "jobs");
        assert_eq!(entry["job_id"], "00000000-0000-7000-8000-000000000070");
        assert_eq!(entry["stage"], "transcribe");
        assert_eq!(entry["missing_component"], "ffprobe");
    }

    #[test]
    fn only_a_retryable_domainless_failure_is_a_language_wait() {
        // The first select_subtitle refusal: engine asks for a source language.
        let wait = JobFailure::new(ErrorCode::ModelUnavailable, "stage.engine_transport", true);
        assert!(language_wait_retryable(&wait));

        // A VL_TIMEOUT still carries its domain code: the wait expired.
        let timeout = JobFailure::new(ErrorCode::InternalError, "stage.engine_transport", true)
            .domain_code(VideoLinkError::Timeout);
        assert!(!language_wait_retryable(&timeout));

        // A deterministic refusal never waits.
        let login = JobFailure::new(ErrorCode::SourceUnavailable, "stage.engine_transport", false)
            .domain_code(VideoLinkError::LoginRequired);
        assert!(!language_wait_retryable(&login));
    }

    /// A Job fixture deserialized from the shared contract shape, so the retry
    /// wrapper reads a real `id`/`generation`/`event_seq`/`updated_at`.
    fn job_fixture() -> Job {
        serde_json::from_value(serde_json::json!({
            "attempt": 1,
            "cancel_requested": false,
            "checkpoint": {
                "asr": null,
                "committed_units": [],
                "document_revision": 1,
                "input_fingerprint": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
                "options_fingerprint": "sha256:2222222222222222222222222222222222222222222222222222222222222222",
                "stage": "translate",
                "version": 1,
                "volatile_input_required": false
            },
            "client_request_id": "019ba100-0000-7000-8000-000000000004",
            "created_at": "2026-12-04T00:00:00.000Z",
            "document_id": "019ba100-0000-7000-8000-000000000001",
            "error": null,
            "event_seq": 3,
            "execution": {
                "attempts": [],
                "requested_fingerprint": "sha256:3333333333333333333333333333333333333333333333333333333333333333"
            },
            "execution_fingerprint": "sha256:3333333333333333333333333333333333333333333333333333333333333333",
            "finished_at": null,
            "generation": 1,
            "id": "019ba100-0000-7000-8000-000000000003",
            "idempotency_key": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "input_fingerprint": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "options": {
                "allow_stale_user": false,
                "bilingual": false,
                "keyword_rules_version": "1",
                "output_format": "srt",
                "pipeline_schema_version": 1,
                "polish": false,
                "provider_profile_id": null,
                "quality": "standard",
                "rerun_nonce": null,
                "selected_segment_ids": [],
                "source_lang": null,
                "target_lang": "zh-Hans"
            },
            "options_fingerprint": "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "pipeline": "subtitle",
            "progress": { "completed": 1, "total": 2, "unit": "segment" },
            "provider_profile_id": null,
            "provider_profile_revision": null,
            "stage": "translate",
            "state": "running",
            "terminal_outcome": null,
            "updated_at": "2026-12-04T00:00:01.000Z",
            "warnings": []
        }))
        .expect("valid job fixture")
    }

    /// A hermetic host whose `run` closure stands in for the translate-stage
    /// dispatch: it maps a scripted `StageFailure` through the exact
    /// `job_failure_from_stage` conversion the worker performs, then succeeds.
    /// A real `StageCall` needs a live `EngineSupervisor`, which hermetic
    /// hosts do not start.
    fn retry_host(
        models_root: &std::path::Path,
        installer: ModelAutoInstaller,
    ) -> JobHost {
        let config = JobHostConfig::new(
            models_root.to_path_buf(),
            transly_runtime::engine::EngineLaunch::new("python3"),
        )
        .with_models_root(models_root.join("models"))
        .with_model_installer(installer)
        .without_worker();
        JobHost::open_hermetic(config).expect("hermetic host")
    }

    #[test]
    fn live_progress_preserves_unknown_bytes_and_page_totals_without_changing_stage() {
        let root = tempfile::tempdir().expect("data root");
        let host = retry_host(root.path(), Arc::new(|_, _, _| Ok(())));
        let receiver = host.subscribe();
        let mut job = job_fixture();
        for (stage, unit, completed, total) in [
            (Stage::ProbeMedia, ProgressUnit::Byte, 4096, None),
            (Stage::RenderPages, ProgressUnit::Page, 2, Some(12)),
        ] {
            job.stage = stage;
            let previous = job.event_seq;
            publish_progress(host.host(), &mut job, Progress { completed, total, unit });
            let JobHostEvent::Job(event) = receiver.try_recv().expect("live event") else {
                panic!("expected a Job event");
            };
            assert_eq!(event.event, transly_core::JobEventKind::Progress);
            assert_eq!(event.stage, stage);
            assert_eq!(event.event_seq, previous + 1);
            assert_eq!(event.progress.completed, completed);
            assert_eq!(event.progress.total, total);
            assert_eq!(event.progress.unit, unit);
        }
    }

    fn approve_fixture(host: &Host, job: &mut Job, catalog_id: &str) {
        let mut consent = host.model_download_consent(catalog_id, job.generation).unwrap();
        consent.decision = transly_core::ModelDownloadDecision::Approved;
        job.error = Some(job_error(&JobFailure::new(
            ErrorCode::DependencyMissing, "stage.dependency_missing", false,
        ).at_stage(job.stage).model_download(consent)));
    }

    #[test]
    fn a_missing_remote_catalog_model_is_installed_once_then_the_stage_retries() {
        assert_model_retry(Stage::Translate, "silero-vad-onnx");
    }

    #[test]
    fn local_origin_and_runtime_missing_never_prompt_or_install_on_retry() {
        use std::sync::Mutex;

        for catalog_id in ["lama-onnx", "whisper-turbo-ggml"] {
            let root = tempfile::tempdir().expect("data root");
            let installed = Arc::new(Mutex::new(Vec::new()));
            let installer: ModelAutoInstaller = {
                let installed = Arc::clone(&installed);
                Arc::new(move |catalog_id, _, _| {
                    installed.lock().unwrap().push(catalog_id.to_owned());
                    Ok(())
                })
            };
            let host = retry_host(root.path(), installer);
            let mut job = job_fixture();
            job.stage = Stage::Translate;
            let run_missing = |host: &Arc<Host>, job: &mut Job| {
                ModelRetries::new().run(host, job, |_, _| {
                    Err::<(), _>(job_failure_from_stage(
                        StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                            .missing_component(label(catalog_id)),
                        Stage::Translate,
                    ))
                })
            };

            let first = run_missing(host.host(), &mut job)
                .expect_err("ineligible model stays blocked");
            assert_eq!(first.code, ErrorCode::DependencyMissing);
            assert!(first.model_download.is_none(), "ineligible model must not prompt");

            // A stale/forged prior approval still re-enters the same eligibility
            // gate before installation, so a retry cannot bypass the exclusion.
            approve_fixture(host.host(), &mut job, catalog_id);
            let retry = run_missing(host.host(), &mut job).expect_err("model remains blocked");
            assert_eq!(retry.code, ErrorCode::DependencyMissing);
            assert!(retry.model_download.is_none(), "retry must not surface a prompt");
            assert!(installed.lock().unwrap().is_empty(), "no automatic install ran");
        }
    }

    #[test]
    fn qwen_and_license_required_detector_enter_the_job_consent_state() {
        for (catalog_id, requires_acceptance) in [
            ("qwen3-4b-q4_k_m", false),
            ("comic-text-detector-onnx", true),
        ] {
            let root = tempfile::tempdir().expect("data root");
            let installed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let installer: ModelAutoInstaller = {
                let installed = Arc::clone(&installed);
                Arc::new(move |_, _, _| {
                    installed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
            };
            let host = retry_host(root.path(), installer);
            let mut job = job_fixture();
            job.stage = Stage::Translate;
            let failure = ModelRetries::new()
                .run(host.host(), &mut job, |_, _| {
                    Err::<(), _>(job_failure_from_stage(
                        StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                            .missing_component(label(catalog_id)),
                        Stage::Translate,
                    ))
                })
                .expect_err("missing supported model must wait for consent");
            assert_eq!(failure.code, ErrorCode::DependencyMissing);
            let mut consent = failure.model_download.expect("consent prompt payload");
            assert_eq!(consent.catalog_id.as_str(), catalog_id);
            assert_eq!(consent.decision, transly_core::ModelDownloadDecision::Pending);
            let license = consent.license.as_ref().expect("license summary");
            assert_eq!(license.requires_acceptance, requires_acceptance);
            assert_eq!(license.accepted, !requires_acceptance);
            assert_eq!(installed.load(std::sync::atomic::Ordering::SeqCst), 0);

            if !requires_acceptance {
                consent.decision = transly_core::ModelDownloadDecision::Approved;
                job.error = Some(job_error(&JobFailure::new(
                    ErrorCode::DependencyMissing,
                    "stage.dependency_missing",
                    false,
                ).at_stage(job.stage).model_download(consent)));
                let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let attempts_for_run = Arc::clone(&attempts);
                let result = ModelRetries::new().run(host.host(), &mut job, move |_, _| {
                    let attempt = attempts_for_run.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if attempt == 0 {
                        Err(job_failure_from_stage(
                            StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                                .missing_component(label(catalog_id)),
                            Stage::Translate,
                        ))
                    } else {
                        Ok(())
                    }
                });
                assert!(result.is_ok(), "approved Qwen should retry: {result:?}");
                assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
                assert_eq!(installed.load(std::sync::atomic::Ordering::SeqCst), 1);
            }
        }
    }

    fn assert_model_retry(stage: Stage, catalog_id: &'static str) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let root = tempfile::tempdir().expect("data root");
        let attempts = Arc::new(AtomicUsize::new(0));
        let installed = Arc::new(Mutex::new(Vec::new()));
        let installer: ModelAutoInstaller = {
            let installed = Arc::clone(&installed);
            Arc::new(move |catalog_id, _intent_key, _cancel| {
                installed.lock().unwrap().push(catalog_id.to_owned());
                Ok(())
            })
        };
        let host = retry_host(root.path(), installer);
        let mut job = job_fixture();
        job.stage = stage;
        approve_fixture(host.host(), &mut job, catalog_id);

        let attempts_for_run = Arc::clone(&attempts);
        let outcome = ModelRetries::new().run(host.host(), &mut job, move |_host, _job| {
            let attempt = attempts_for_run.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                Err(job_failure_from_stage(
                    StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                        .missing_component(label(catalog_id)),
                    stage,
                ))
            } else {
                Ok(())
            }
        });

        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "the stage ran twice");
        let calls = installed.lock().unwrap();
        assert_eq!(calls.len(), 1, "the installer ran once");
        assert_eq!(calls[0], catalog_id);
        assert_eq!(job.event_seq, 4, "the retry bumped the event sequence");
    }

    #[test]
    fn model_manager_can_still_manually_download_the_hosted_lama_package() {
        if std::env::var("TRANSLY_TEST_NETWORK").as_deref() != Ok("1") {
            eprintln!("skip: TRANSLY_TEST_NETWORK=1 required to download LaMA weights");
            return;
        }
        let root = tempfile::tempdir().expect("data root");
        let config = JobHostConfig::new(
            root.path().to_path_buf(),
            transly_runtime::engine::EngineLaunch::new("python3"),
        )
        .with_models_root(root.path().join("models"))
        .without_worker();
        let host = JobHost::open_hermetic(config).expect("model service");
        let operations = host.host().model_operations().expect("model service");
        let snapshot = crate::model_operations::models_download(
            &operations,
            host.host().db.as_ref(),
            crate::model_operations::DownloadArgs {
                catalog_id: "lama-onnx".to_owned(),
                source_id: None,
                intent_key: "test-manual-lama".to_owned(),
                hardware: None,
                license_text_sha256: None,
                declaration: None,
            },
        )
        .expect("explicit model-manager download starts");
        let operation_id = snapshot.operation_id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "manual LaMa download did not finish"
            );
            let operation = operations
                .manager()
                .operation(operation_id)
                .expect("manual download operation remains available");
            if operation.phase == transly_runtime::model_install::OperationPhase::Installed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        assert!(operations
            .manager()
            .installed()
            .iter()
            .any(|model| model.catalog_id == "lama-onnx"));
    }

    #[test]
    fn a_non_model_component_never_triggers_an_auto_install() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let root = tempfile::tempdir().expect("data root");
        let attempts = Arc::new(AtomicUsize::new(0));
        let installed = Arc::new(Mutex::new(Vec::new()));
        let installer: ModelAutoInstaller = {
            let installed = Arc::clone(&installed);
            Arc::new(move |catalog_id, _intent_key, _cancel| {
                installed.lock().unwrap().push(catalog_id.to_owned());
                Ok(())
            })
        };
        let host = retry_host(root.path(), installer);
        let mut job = job_fixture();

        let attempts_for_run = Arc::clone(&attempts);
        let outcome = ModelRetries::new().run::<()>(host.host(), &mut job, move |_host, _job| {
            attempts_for_run.fetch_add(1, Ordering::SeqCst);
            Err(job_failure_from_stage(
                StageFailure::new(ErrorCode::DependencyMissing, "stage.dependency_missing")
                    .missing_component(label("onnxruntime")),
                Stage::Translate,
            ))
        });

        // `onnxruntime` is a package name, not a catalog id, so the failure is
        // returned unchanged and no install runs.
        let error = outcome.expect_err("the original failure is returned");
        assert_eq!(error.code, ErrorCode::DependencyMissing);
        assert_eq!(error.component, Some(label("onnxruntime")));
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "the stage ran once");
        assert!(installed.lock().unwrap().is_empty(), "no install ran");
    }
}
