//! Canonical Stage dispatch facade for the application layer.
//!
//! `PipelineDispatcher` implements the JobService seam (`jobs::dispatch`). It
//! resolves a route from the fixed registry and calls the actual handler owned by
//! `pipeline_handlers/<capability>.rs`; it never reimplements a stage inline.
//! Only the delivered text `capture` routes exist. Every other route is refused,
//! so a missing capability cannot look like a successful empty result.
//!
//! The dispatcher also owns the release/close contract the engine supervisor
//! expects: an idle dispatcher has nothing to release (the text route loads no
//! model), `release_gpu` succeeds only when no unit is in flight, and `close`
//! latches a closed state that refuses new work.

use std::sync::Mutex;

use transly_core::{
    transport_job_error, AsrOutput, DomainCode, EmptyPayload, ErrorCode, Id, ImageError, OcrOutput,
    RuntimeError, Stage, TranslateOutput, UnitOutput, UnitPayload, VideoLinkError, WebLinkError,
};
use transly_runtime::engine::EngineError;
use transly_runtime::llm::{Backend, LlmError};

use crate::jobs::{
    InputSubtype as JobInputSubtype, StageCall, StageDispatch, StageFailure,
};
use crate::pipeline_registry::{
    AsrDispatch, ImageDispatch, InputSubtype, OcrDispatch, PipelineDispatchError, PipelineRegistry,
    RenderPagesDispatch, RouteKey, SegmentDispatch, StageHandler, TranslateDispatch,
    VideoDispatch, WebDispatch,
};

/// Facade over one validated registry. Construction is infallible so the
/// JobService can hold it unconditionally; a broken generated table degrades to
/// `pipeline.registry_invalid` on every dispatch instead of panicking.
pub struct PipelineDispatcher {
    registry: Result<PipelineRegistry, PipelineDispatchError>,
    state: Mutex<DispatchState>,
}

#[derive(Default)]
struct DispatchState {
    active: usize,
    closed: bool,
}

struct ActiveUnit<'a> {
    dispatcher: &'a PipelineDispatcher,
}

impl Drop for ActiveUnit<'_> {
    fn drop(&mut self) {
        let mut state = self.dispatcher.lock();
        state.active = state.active.saturating_sub(1);
    }
}

impl PipelineDispatcher {
    pub fn new(registry: PipelineRegistry) -> Self {
        Self {
            registry: Ok(registry),
            state: Mutex::new(DispatchState::default()),
        }
    }

    /// The delivered registry, or the discovery error kept for diagnostics.
    pub fn builtin() -> Self {
        Self {
            registry: PipelineRegistry::builtin(),
            state: Mutex::new(DispatchState::default()),
        }
    }

    /// Same as [`Self::builtin`], but surfaces the discovery error for startup
    /// logging. Dispatch still returns a classified failure if it is ignored.
    pub fn try_builtin() -> Result<Self, PipelineDispatchError> {
        Ok(Self::new(PipelineRegistry::builtin()?))
    }

    pub fn registry_error(&self) -> Option<&PipelineDispatchError> {
        self.registry.as_ref().err()
    }

    /// Confirm real idleness before the runtime hands the GPU back. No model is
    /// loaded by this dispatcher, so success means one thing: no unit is still
    /// running. A busy dispatcher refuses instead of pretending to release.
    pub fn release_gpu(&self, _lease_id: Id) -> Result<(), PipelineDispatchError> {
        let state = self.lock();
        if state.closed {
            return Err(PipelineDispatchError::Closed);
        }
        if state.active != 0 {
            return Err(PipelineDispatchError::Busy);
        }
        Ok(())
    }

    pub fn close(&self) {
        self.lock().closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    pub fn active_units(&self) -> usize {
        self.lock().active
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DispatchState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn enter(&self) -> Result<ActiveUnit<'_>, PipelineDispatchError> {
        let mut state = self.lock();
        if state.closed {
            return Err(PipelineDispatchError::Closed);
        }
        state.active += 1;
        drop(state);
        Ok(ActiveUnit { dispatcher: self })
    }

    fn registry(&self) -> Result<&PipelineRegistry, PipelineDispatchError> {
        self.registry
            .as_ref()
            .map_err(|_| PipelineDispatchError::RegistryInvalid)
    }
}

impl StageDispatch for PipelineDispatcher {
    fn dispatch(&self, call: StageCall<'_>) -> Result<UnitOutput, StageFailure> {
        let _active = self.enter().map_err(failure)?;
        let registry = self.registry().map_err(failure)?;
        if call.stage != call.unit.stage {
            return Err(invalid_argument("stage.mismatch"));
        }
        let key = RouteKey::new(
            call.pipeline,
            call.stage,
            registry_subtype(&call.input_subtype),
            route_output_format(call.stage, call.options),
        );
        let handler = registry
            .resolve(key)
            .ok_or(PipelineDispatchError::NotImplemented(key))
            .map_err(failure)?;
        match (handler, call.stage) {
            (StageHandler::Segment(handler), Stage::Segment) => {
                dispatch_segment(handler, call, key).map(UnitOutput::Segment)
            }
            (StageHandler::Translate(handler), Stage::Translate) => {
                dispatch_translate(handler, call, key).map(UnitOutput::Translate)
            }
            (StageHandler::DetectText(handler), Stage::DetectText) => {
                dispatch_ocr(handler, call, key).map(UnitOutput::Ocr)
            }
            (StageHandler::Ocr(handler), Stage::Ocr) => {
                dispatch_ocr(handler, call, key).map(UnitOutput::Ocr)
            }
            (StageHandler::Vad(handler), Stage::Vad) => {
                dispatch_asr(handler, call, key).map(UnitOutput::Asr)
            }
            (StageHandler::Transcribe(handler), Stage::Transcribe) => {
                dispatch_asr(handler, call, key).map(UnitOutput::Asr)
            }
            (StageHandler::RepairImage(handler), Stage::RepairImage) => {
                dispatch_image(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::Typeset(handler), Stage::Typeset) => {
                dispatch_image(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::Export(handler), Stage::Export) => {
                dispatch_image(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::ResolveLink(handler), Stage::ResolveLink) => {
                dispatch_web(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::ExtractWeb(handler), Stage::ExtractWeb) => {
                dispatch_web(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::FetchImages(handler), Stage::FetchImages) => {
                dispatch_web(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::RenderPages(handler), Stage::RenderPages) => {
                dispatch_render_pages(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::ProbeMedia(handler), Stage::ProbeMedia) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::SelectSubtitle(handler), Stage::SelectSubtitle) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::DownloadSubtitle(handler), Stage::DownloadSubtitle) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::DownloadAudio(handler), Stage::DownloadAudio) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::ParseSubtitle(handler), Stage::ParseSubtitle) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::ExtractBitmapSubtitle(handler), Stage::ExtractBitmapSubtitle) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::OcrBitmapSubtitle(handler), Stage::OcrBitmapSubtitle) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::DetectRegion(handler), Stage::DetectRegion) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::SampleFrames(handler), Stage::SampleFrames) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::OcrHardsub(handler), Stage::OcrHardsub) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::MergeCues(handler), Stage::MergeCues) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::ExtractAudio(handler), Stage::ExtractAudio) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (StageHandler::Cleanup(handler), Stage::Cleanup) => {
                dispatch_video(handler, call, key).map(UnitOutput::Empty)
            }
            (handler, _) => Err(failure(PipelineDispatchError::HandlerStageMismatch {
                key,
                handler_stage: handler.stage(),
            })),
        }
    }
}

fn dispatch_segment(
    handler: crate::pipeline_registry::SegmentHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<transly_core::SegmentOutput, StageFailure> {
    let unit = call.unit;
    let source = match (&unit.payload, unit.stage) {
        (UnitPayload::Segment(source), Stage::Segment) => source,
        _ => return Err(invalid_argument("stage.payload")),
    };
    handler(SegmentDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        source_text: source.source_text.clone(),
        source_lang: source.source_lang.clone(),
        deadline: SEGMENT_DEADLINE,
    })
    .map_err(failure)
}

/// The JobService seam documents 300 s for one segment stage; the handler owns
/// the final value for its own engine call.
const SEGMENT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_translate(
    handler: crate::pipeline_registry::TranslateHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<TranslateOutput, StageFailure> {
    let run = call.translation.ok_or_else(|| invalid_argument("stage.translation_missing"))?;
    let backend = match run.profile.kind {
        transly_core::ProviderKind::Local => match run.local {
            Some(runtime) => Backend::Local(runtime),
            None => {
                return Err(StageFailure {
                    code: ErrorCode::LocalInferenceFailed,
                    message_key: "stage.local_runtime_missing",
                    retryable: false,
                    domain_code: None,
                    component: None,
                })
            }
        },
        transly_core::ProviderKind::Cloud => Backend::Cloud {
            credential: run.credential,
        },
    };
    handler(TranslateDispatch {
        key,
        request: run.request,
        profile: run.profile,
        gate: run.gate,
        backend,
        cancel: run.cancel,
        observer: call.observer,
    })
    .map_err(failure)
}

/// The OCR stages run the Python adapter; 300 s matches the segment budget so a
/// slow first inference does not time out a page mid-run.
const OCR_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_ocr(
    handler: crate::pipeline_registry::OcrHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<OcrOutput, StageFailure> {
    let unit = call.unit;
    let image_path = match &unit.payload {
        UnitPayload::Ocr(payload) => payload.image_path.clone(),
        _ => return Err(invalid_argument("stage.payload")),
    };
    handler(OcrDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        image_path,
        deadline: OCR_DEADLINE,
    })
    .map_err(failure)
}

/// The ASR stages run the Python adapter; 300 s matches the segment budget so a
/// slow first inference does not time out a long media file mid-run.
const ASR_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_asr(
    handler: crate::pipeline_registry::AsrHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<AsrOutput, StageFailure> {
    let unit = call.unit;
    let payload = match &unit.payload {
        UnitPayload::Asr(payload) => payload,
        _ => return Err(invalid_argument("stage.payload")),
    };
    handler(AsrDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        media_path: payload.media_path.clone(),
        source_lang: payload.source_lang.clone(),
        resume_from_ms: payload.resume_from_ms,
        deadline: ASR_DEADLINE,
    })
    .map_err(failure)
}

/// The image stages run the Python adapter on the workspace page state; 300 s
/// matches the segment budget so a slow repair does not time out a page mid-run.
const IMAGE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_image(
    handler: crate::pipeline_registry::ImageHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<EmptyPayload, StageFailure> {
    let unit = call.unit;
    if !matches!(unit.payload, UnitPayload::Empty(_)) {
        return Err(invalid_argument("stage.payload"));
    }
    handler(ImageDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        deadline: IMAGE_DEADLINE,
    })
    .map_err(failure)
}

/// The web stages run the Python adapter on the workspace URL state; 300 s
/// matches the segment budget so a slow render does not time out a page mid-run.
const WEB_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_web(
    handler: crate::pipeline_registry::WebHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<EmptyPayload, StageFailure> {
    let unit = call.unit;
    if !matches!(unit.payload, UnitPayload::Empty(_)) {
        return Err(invalid_argument("stage.payload"));
    }
    handler(WebDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        deadline: WEB_DEADLINE,
    })
    .map_err(failure)
}

/// The PDF stage runs the Python adapter on the workspace page state; 300 s
/// matches the segment budget so a slow render does not time out a document.
const RENDER_PAGES_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_render_pages(
    handler: crate::pipeline_registry::RenderPagesHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<EmptyPayload, StageFailure> {
    let unit = call.unit;
    if !matches!(unit.payload, UnitPayload::Empty(_)) {
        return Err(invalid_argument("stage.payload"));
    }
    handler(RenderPagesDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        deadline: RENDER_PAGES_DEADLINE,
        progress: call.progress,
    })
    .map_err(failure)
}

fn registry_subtype(subtype: &JobInputSubtype) -> InputSubtype {
    match subtype {
        JobInputSubtype::Text => InputSubtype::Text,
        JobInputSubtype::Page => InputSubtype::Page,
        JobInputSubtype::Audio => InputSubtype::Audio,
        JobInputSubtype::Web => InputSubtype::Web,
        JobInputSubtype::Video => InputSubtype::Video,
    }
}

/// The video stages run the Python adapter on the workspace media state; 300 s
/// matches the segment budget so a slow first probe does not time out a media
/// item mid-run.
const VIDEO_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

fn dispatch_video(
    handler: crate::pipeline_registry::VideoHandler,
    call: StageCall<'_>,
    key: RouteKey,
) -> Result<EmptyPayload, StageFailure> {
    let unit = call.unit;
    if !matches!(unit.payload, UnitPayload::Empty(_)) {
        return Err(invalid_argument("stage.payload"));
    }
    handler(VideoDispatch {
        key,
        supervisor: call.supervisor,
        job_id: call.job_id.clone(),
        generation: call.generation,
        unit_key: unit.unit_key.clone(),
        input_fingerprint: unit.input_fingerprint.clone(),
        execution_fingerprint: unit.execution_fingerprint.clone(),
        input_refs: call.input_refs.to_vec(),
        options: call.options.clone(),
        deadline: if unit.stage == Stage::SampleFrames {
            std::time::Duration::from_secs(4 * 60 * 60)
        } else {
            VIDEO_DEADLINE
        },
        progress: call.progress,
    })
    .map_err(failure)
}

/// Only the export stage selects a file format; every other stage has one
/// structured output, so the Job's export format must not pick a route.
fn route_output_format(stage: Stage, options: &transly_core::JobOptions) -> transly_core::OutputFormat {
    if stage == Stage::Export {
        options.output_format
    } else {
        transly_core::OutputFormat::None
    }
}

fn failure(error: PipelineDispatchError) -> StageFailure {
    match error {
        PipelineDispatchError::DuplicateRoute(_)
        | PipelineDispatchError::StageNotInPipeline(_)
        | PipelineDispatchError::HandlerStageMismatch { .. } => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "pipeline.registry_invalid",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::NotImplemented(_) => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "pipeline.not_implemented",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::RegistryInvalid => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "pipeline.registry_invalid",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::Busy => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "pipeline.busy",
            retryable: true,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::Closed => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "pipeline.closed",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::Engine(error) => engine_failure(error),
        PipelineDispatchError::Llm(error) => translation_failure(error),
        PipelineDispatchError::InvalidOutput(_) => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "stage.invalid_output",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::PageManifest(_) => StageFailure {
            code: ErrorCode::SourceUnavailable,
            message_key: "stage.page_manifest_unavailable",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::WebManifest(_) => StageFailure {
            code: ErrorCode::SourceUnavailable,
            message_key: "stage.web_manifest_unavailable",
            retryable: false,
            domain_code: None,
            component: None,
        },
        PipelineDispatchError::PdfManifest(_) => StageFailure {
            code: ErrorCode::SourceUnavailable,
            message_key: "stage.pdf_manifest_unavailable",
            retryable: false,
            domain_code: None,
            component: None,
        },
    }
}

/// The coarse `ErrorCode` a closed domain rejection maps to. `domain_code`
/// already names the precise reason; this only stops every domain failure from
/// collapsing into `MODEL_UNAVAILABLE`. Genuine model absence stays the
/// component-less `EngineError::NotReady` case (no domain code).
fn domain_error_code(code: DomainCode) -> ErrorCode {
    match code {
        DomainCode::VideoLink(code) => video_link_error_code(code),
        DomainCode::WebLink(code) => web_link_error_code(code),
        DomainCode::Runtime(code) => runtime_error_code(code),
        DomainCode::Image(code) => image_error_code(code),
    }
}

/// The user-facing reason for a domain rejection. Every classified code names
/// the exact rule; the generic transport copy is reserved for a transport fault
/// that carries no domain code at all.
fn domain_message_key(code: DomainCode) -> &'static str {
    match code {
        DomainCode::VideoLink(code) => video_link_message_key(code),
        DomainCode::WebLink(code) => web_link_message_key(code),
        DomainCode::Runtime(code) => runtime_message_key(code),
        DomainCode::Image(code) => image_message_key(code),
    }
}

/// The user-facing reason for a video-link rejection.
///
/// `docs/design/18-video-link.md` §"错误表" gives every `VL_*` code its own
/// sentence and action. Collapsing them to `stage.engine_transport` told the
/// user "引擎通信失败" whether they had to log in, wait out a rate limit, free
/// disk space, or pick another source. The match has no wildcard, so a new
/// code is a compile error until it gets copy.
fn video_link_message_key(code: VideoLinkError) -> &'static str {
    use VideoLinkError::*;
    match code {
        LoginRequired => "stage.video_login_required",
        RegionRestricted => "stage.video_region_restricted",
        CookieAbe | SafariPermission | KeychainDenied => "stage.video_permission_denied",
        YtdlpOutdated => "stage.video_ytdlp_outdated",
        DiskFull => "stage.video_disk_full",
        CookieSnapshotBusy | CookieDatabaseTooLarge => "stage.video_cookie_unavailable",
        CookieFileInvalid | CookieFileNoMatch => "stage.video_cookie_file_invalid",
        BrowserNotFound | BrowserUnsupported => "stage.video_browser_unavailable",
        NotSingleMedia => "stage.video_not_single_media",
        NoAudioFormat | NoAudioTrack => "stage.video_no_audio",
        HardsubRegionInvalid => "stage.video_hardsub_region_invalid",
        MediaTooLarge => "stage.video_media_too_large",
        RateLimited => "stage.video_rate_limited",
        Timeout | Network => "stage.video_network_unavailable",
        AsrFailed => "stage.video_asr_failed",
        CleanupFailed => "stage.video_cleanup_failed",
        ExtractionFailed => "stage.video_extraction_failed",
    }
}

fn video_link_error_code(code: VideoLinkError) -> ErrorCode {
    use VideoLinkError::*;
    match code {
        LoginRequired | RegionRestricted | NoAudioFormat | NoAudioTrack => {
            ErrorCode::SourceUnavailable
        }
        CookieAbe | SafariPermission | KeychainDenied => ErrorCode::PermissionDenied,
        DiskFull => ErrorCode::StorageFull,
        CleanupFailed | CookieSnapshotBusy | CookieDatabaseTooLarge => ErrorCode::StorageError,
        AsrFailed => ErrorCode::LocalInferenceFailed,
        NotSingleMedia | MediaTooLarge | HardsubRegionInvalid | CookieFileInvalid
        | CookieFileNoMatch | BrowserNotFound | BrowserUnsupported => ErrorCode::InvalidArgument,
        YtdlpOutdated => ErrorCode::CheckpointIncompatible,
        RateLimited | Timeout | Network | ExtractionFailed => ErrorCode::InternalError,
    }
}

/// A refused web link is an input error: the user must paste a different URL.
/// The specific rule lives in `domain_code` and its message key.
fn web_link_error_code(code: WebLinkError) -> ErrorCode {
    match code {
        WebLinkError::UrlInvalid
        | WebLinkError::QueryNotDurable
        | WebLinkError::FragmentNotDurable
        | WebLinkError::HostUnresolved
        | WebLinkError::PrivateTarget => ErrorCode::InvalidArgument,
    }
}

fn web_link_message_key(code: WebLinkError) -> &'static str {
    match code {
        WebLinkError::UrlInvalid => "stage.web_url_invalid",
        WebLinkError::QueryNotDurable => "stage.web_query_not_durable",
        WebLinkError::FragmentNotDurable => "stage.web_fragment_not_durable",
        WebLinkError::HostUnresolved => "stage.web_host_unresolved",
        WebLinkError::PrivateTarget => "stage.web_private_target",
    }
}

fn image_error_code(code: ImageError) -> ErrorCode {
    match code {
        ImageError::UnsupportedFormat => ErrorCode::InvalidArgument,
        ImageError::InferenceFailed => ErrorCode::LocalInferenceFailed,
    }
}

fn image_message_key(code: ImageError) -> &'static str {
    match code {
        ImageError::UnsupportedFormat => "image.format",
        ImageError::InferenceFailed => "stage.image_inference_failed",
    }
}

fn runtime_error_code(code: RuntimeError) -> ErrorCode {
    use RuntimeError::*;
    match code {
        MissingFfmpeg | MissingFfprobe | MissingFasterWhisper | MissingSherpaOnnx
        | MissingWhisperCli | MissingRuntime => ErrorCode::LocalInferenceFailed,
        MissingSileroVadOnnx | MissingSileroVadGgml | MissingSensevoice
        | MissingWhisperTurboCt2 | MissingWhisperTurboGgml | MissingModel => ErrorCode::ModelUnavailable,
    }
}

fn runtime_message_key(code: RuntimeError) -> &'static str {
    use RuntimeError::*;
    match code {
        MissingFfmpeg => "stage.missing_ffmpeg",
        MissingFfprobe => "stage.missing_ffprobe",
        MissingFasterWhisper => "stage.missing_runtime_faster_whisper",
        MissingSherpaOnnx => "stage.missing_runtime_sherpa_onnx",
        MissingWhisperCli => "stage.missing_runtime_whisper_cli",
        MissingRuntime => "stage.missing_runtime",
        MissingSileroVadOnnx => "stage.missing_silero_vad_onnx",
        MissingSileroVadGgml => "stage.missing_silero_vad_ggml",
        MissingSensevoice => "stage.missing_sensevoice",
        MissingWhisperTurboCt2 => "stage.missing_whisper_turbo_ct2",
        MissingWhisperTurboGgml => "stage.missing_whisper_turbo_ggml",
        MissingModel => "stage.missing_model",
    }
}

fn engine_failure(error: EngineError) -> StageFailure {
    match error {
        EngineError::Cancelled => cancelled(),
        EngineError::NotReady {
            component: Some(component),
        } => StageFailure {
            // A named missing dependency is deterministic: reinstalling fixes
            // it, so the UI must offer the install action, never a stage retry.
            code: ErrorCode::DependencyMissing,
            message_key: "stage.dependency_missing",
            retryable: false,
            domain_code: None,
            component: Some(component),
        },
        EngineError::NotReady { component: None } => StageFailure {
            code: ErrorCode::ModelUnavailable,
            message_key: "stage.engine_not_ready",
            retryable: true,
            domain_code: None,
            component: None,
        },
        EngineError::InvalidRequest(_) | EngineError::InvalidFrame(_) => {
            invalid_argument("stage.invalid_request")
        }
        EngineError::Transport { code, retryable, domain_code } => match domain_code {
            // A classified domain rejection carries its own coarse bucket and
            // user-facing reason, so `Job.error` never reads as MODEL_UNAVAILABLE
            // for an input the engine already refused. `domain_code` keeps the
            // precise rule for the UI.
            Some(domain) => StageFailure {
                code: domain_error_code(domain),
                message_key: domain_message_key(domain),
                retryable,
                domain_code: Some(domain),
                component: None,
            },
            None => StageFailure {
                code: transport_job_error(code).unwrap_or(ErrorCode::InternalError),
                message_key: "stage.engine_transport",
                retryable,
                domain_code: None,
                component: None,
            },
        },
        EngineError::StaleGeneration => cancelled(),
        EngineError::Timeout | EngineError::HandshakeTimeout => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "stage.engine_timeout",
            retryable: false,
            domain_code: None,
            component: None,
        },
        _ => StageFailure {
            code: ErrorCode::InternalError,
            message_key: "stage.engine_failed",
            retryable: false,
            domain_code: None,
            component: None,
        },
    }
}

fn translation_failure(error: LlmError) -> StageFailure {
    if matches!(error, LlmError::Cancelled) {
        return cancelled();
    }
    if let LlmError::CloudStatus(status) = &error {
        let mut event = crate::logging::LogEvent::new("warn", "providers", "translation_http_error");
        event.http_status = Some(*status);
        crate::logging::log_event(event);
    }
    let failure = crate::jobs::JobFailure::from(error);
    StageFailure {
        code: failure.code,
        message_key: failure.message_key,
        retryable: failure.retryable,
        domain_code: None,
        component: None,
    }
}

fn cancelled() -> StageFailure {
    StageFailure {
        code: ErrorCode::Cancelled,
        message_key: "stage.cancelled",
        retryable: false,
        domain_code: None,
        component: None,
    }
}

fn invalid_argument(message_key: &'static str) -> StageFailure {
    StageFailure {
        code: ErrorCode::InvalidArgument,
        message_key,
        retryable: false,
        domain_code: None,
        component: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_stage_keeps_the_cloud_failure_reason() {
        use transly_runtime::llm::{Origin, TransportFailure};
        let origin = Origin::Cloud;
        for (error, key) in [
            (LlmError::Transport { origin, failure: TransportFailure::ConnectionRefused }, "error.cloud_connection_refused"),
            (LlmError::Transport { origin, failure: TransportFailure::Dns }, "error.cloud_dns"),
            (LlmError::Timeout { origin }, "error.cloud_timeout"),
            (LlmError::CloudStatus(503), "error.cloud_http_status"),
            (LlmError::Protocol { origin, reason: "malformed" }, "error.cloud_bad_response"),
        ] {
            let failure = translation_failure(error);
            assert_eq!(failure.code, ErrorCode::CloudRequestFailed);
            assert_eq!(failure.message_key, key);
        }
    }

    #[test]
    fn video_link_errors_map_to_specific_coarse_codes() {
        use VideoLinkError::*;
        assert_eq!(video_link_error_code(LoginRequired), ErrorCode::SourceUnavailable);
        assert_eq!(video_link_error_code(RegionRestricted), ErrorCode::SourceUnavailable);
        assert_eq!(video_link_error_code(KeychainDenied), ErrorCode::PermissionDenied);
        assert_eq!(video_link_error_code(DiskFull), ErrorCode::StorageFull);
        assert_eq!(video_link_error_code(CleanupFailed), ErrorCode::StorageError);
        assert_eq!(video_link_error_code(AsrFailed), ErrorCode::LocalInferenceFailed);
        assert_eq!(video_link_error_code(NotSingleMedia), ErrorCode::InvalidArgument);
        assert_eq!(video_link_error_code(YtdlpOutdated), ErrorCode::CheckpointIncompatible);
        assert_eq!(video_link_error_code(Timeout), ErrorCode::InternalError);
        assert_eq!(video_link_error_code(ExtractionFailed), ErrorCode::InternalError);
    }

    #[test]
    fn every_video_link_rejection_names_its_own_reason() {
        // The design table gives each `VL_*` code its own sentence and action.
        // Iterating `ALL` (not a sample) is what makes a newly added code fail
        // here instead of inheriting the generic "引擎通信失败" copy.
        assert_eq!(
            VideoLinkError::ALL.len(),
            24,
            "a new VL_* code needs its own copy in `video_link_message_key`",
        );
        for code in VideoLinkError::ALL.iter().copied() {
            let key = domain_message_key(DomainCode::VideoLink(code));
            assert_ne!(
                key, "stage.engine_transport",
                "{code:?} must not collapse to the generic transport copy",
            );
            assert_eq!(
                key,
                video_link_message_key(code),
                "{code:?} must take the video-link branch",
            );
            // A classified video rejection is never "the model is unavailable":
            // that copy sends the user to install a model the failure cannot use.
            assert_ne!(
                domain_error_code(DomainCode::VideoLink(code)),
                ErrorCode::ModelUnavailable,
                "{code:?} must not read as MODEL_UNAVAILABLE",
            );
        }
    }
}

#[cfg(test)]
mod web_domain_tests {
    use super::*;

    #[test]
    fn web_link_rejections_keep_their_reason_and_never_retry() {
        use WebLinkError::*;
        let mut keys = std::collections::HashSet::new();
        for code in WebLinkError::ALL.iter().copied() {
            let key = web_link_message_key(code);
            // A refused URL is an input error, never MODEL_UNAVAILABLE.
            assert_eq!(web_link_error_code(code), ErrorCode::InvalidArgument);
            assert_ne!(key, "stage.engine_transport", "{code:?} needs its own copy");
            assert!(keys.insert(key), "{code:?} shares copy with another rule");

            let failure = engine_failure(EngineError::Transport {
                code: transly_core::TransportCode::EngineNotReady,
                retryable: false,
                domain_code: Some(DomainCode::WebLink(code)),
            });
            assert_eq!(failure.code, ErrorCode::InvalidArgument);
            assert_eq!(failure.message_key, key);
            assert!(!failure.retryable);
            assert_eq!(failure.domain_code, Some(DomainCode::WebLink(code)));
        }
    }

    #[test]
    fn a_bare_engine_not_ready_still_reads_as_model_unavailable() {
        // The protocol layer collapses a domain-less ENGINE_NOT_READY to this
        // variant; only a classified code takes the transport branch.
        let failure = engine_failure(EngineError::NotReady { component: None });
        assert_eq!(failure.code, ErrorCode::ModelUnavailable);
        assert_eq!(failure.message_key, "stage.engine_not_ready");
        assert!(failure.retryable);
        assert_eq!(failure.domain_code, None);
        assert_eq!(failure.component, None);
    }

    #[test]
    fn a_named_missing_dependency_is_deterministic_and_not_retryable() {
        // A missing install is not transient: resetting the stage can never
        // fix it, so the UI must not offer 「从失败阶段重试」.
        let component = transly_core::Label::try_from("onnxruntime".to_owned()).expect("label");
        let failure = engine_failure(EngineError::NotReady {
            component: Some(component.clone()),
        });
        assert_eq!(failure.code, ErrorCode::DependencyMissing);
        assert_eq!(failure.message_key, "stage.dependency_missing");
        assert!(!failure.retryable);
        assert_eq!(failure.domain_code, None);
        assert_eq!(failure.component, Some(component));
    }
}

#[cfg(test)]
mod runtime_domain_tests {
    use super::*;

    #[test]
    fn missing_ffmpeg_is_not_model_unavailable() {
        let failure = engine_failure(EngineError::Transport {
            code: transly_core::TransportCode::EngineNotReady,
            retryable: false,
            domain_code: Some(DomainCode::Runtime(RuntimeError::MissingFfprobe)),
        });
        assert_eq!(failure.code, ErrorCode::LocalInferenceFailed);
        assert_eq!(failure.message_key, "stage.missing_ffprobe");
        assert!(!failure.retryable);
        assert_eq!(failure.domain_code, Some(DomainCode::Runtime(RuntimeError::MissingFfprobe)));
    }

    #[test]
    fn missing_silero_stays_model_unavailable_with_named_key() {
        let failure = engine_failure(EngineError::Transport {
            code: transly_core::TransportCode::EngineNotReady,
            retryable: true,
            domain_code: Some(DomainCode::Runtime(RuntimeError::MissingSileroVadOnnx)),
        });
        assert_eq!(failure.code, ErrorCode::ModelUnavailable);
        assert_eq!(failure.message_key, "stage.missing_silero_vad_onnx");
        assert!(failure.retryable);
    }

    #[test]
    fn missing_faster_whisper_is_a_runtime_packaging_fault() {
        let failure = engine_failure(EngineError::Transport {
            code: transly_core::TransportCode::EngineNotReady,
            retryable: false,
            domain_code: Some(DomainCode::Runtime(RuntimeError::MissingFasterWhisper)),
        });
        assert_eq!(failure.code, ErrorCode::LocalInferenceFailed);
        assert_eq!(failure.message_key, "stage.missing_runtime_faster_whisper");
        assert_ne!(failure.code, ErrorCode::ModelUnavailable);
    }
}

#[cfg(test)]
mod image_domain_tests {
    use super::*;

    #[test]
    fn an_undecodable_page_is_an_input_rejection_that_never_retries() {
        let failure = engine_failure(EngineError::Transport {
            code: transly_core::TransportCode::EngineNotReady,
            retryable: false,
            domain_code: Some(DomainCode::Image(ImageError::UnsupportedFormat)),
        });
        assert_eq!(failure.code, ErrorCode::InvalidArgument);
        assert_eq!(failure.message_key, "image.format");
        assert!(!failure.retryable);
        assert_eq!(
            failure.domain_code,
            Some(DomainCode::Image(ImageError::UnsupportedFormat))
        );
    }

    #[test]
    fn detector_failure_is_not_an_input_or_transport_error() {
        let code = ImageError::InferenceFailed;
        assert_eq!(code.as_str(), "IMG_INFERENCE_FAILED");
        let failure = engine_failure(EngineError::Transport {
            code: transly_core::TransportCode::EngineNotReady,
            retryable: false,
            domain_code: Some(DomainCode::Image(code)),
        });
        assert_eq!(failure.code, ErrorCode::LocalInferenceFailed);
        assert_eq!(failure.message_key, "stage.image_inference_failed");
        assert!(!failure.retryable);
        assert_eq!(failure.domain_code, Some(DomainCode::Image(code)));
    }

    #[test]
    fn the_image_code_serializes_to_the_frozen_wire_value() {
        assert_eq!(ImageError::UnsupportedFormat.as_str(), "IMG_UNSUPPORTED_FORMAT");
        assert_eq!(DomainCode::Image(ImageError::UnsupportedFormat).domain().as_str(), "image");
    }
}
