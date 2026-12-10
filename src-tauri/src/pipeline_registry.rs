//! Fixed Stage registration discovery for the delivered pipelines.
//!
//! Discovery is static and build-time generated. Each capability ticket owns one
//! file under `pipeline_handlers/` and declares its routes there with actual
//! function pointers. `scripts/generate-pipeline-registry.py` scans those fixed
//! local files, checks every symbol, and writes the module table included below.
//! No user path, plugin directory or runtime string is imported.
//!
//! A route key is `(Pipeline, Stage, input_subtype, output_format)`:
//!
//! - `Pipeline` and `Stage` come from `transly_core`, and the Stage must exist in
//!   one of that pipeline's frozen paths;
//! - `input_subtype` is the closed set of input kinds this build can produce.
//!   Only `Text` is delivered today; a later capability ticket adds its value
//!   together with its own handler file, and the generator refuses anything that
//!   is not in this set;
//! - `output_format` comes from `transly_core`.
//!
//! The same Stage may appear on several routes (for example `segment` for text
//! and, later, for cues); the whole key must be unique. Validation rejects a
//! duplicate key, a Stage outside its pipeline, and a handler registered for a
//! Stage it does not implement. An unregistered lookup is `NotImplemented`, never
//! an empty success.

use std::time::Duration;

use transly_core::{
    stage_in_pipeline, AsrOutput, Digest, EmptyPayload, Id, InputRef, JobOptions, Lang, OcrOutput,
    OutputFormat, Pipeline, ProviderProfile, SegmentOutput, Stage, TranslateOutput,
};
use transly_runtime::engine::EngineSupervisor;
use transly_runtime::llm::{Backend, CancelToken, ProviderGate, TranslationRequest};

use crate::jobs::StageObserver;

#[path = "pipeline_registry_generated.rs"]
mod generated;

/// Capability-owned handler modules. Each module exposes `ROUTES`; the
/// generated table below lists the same modules.
pub(crate) use crate::pipeline_handlers as handlers;

/// Closed input-subtype whitelist. `Text` is the `capture` pipeline's text input
/// (selected text or clipboard); `Page` is an image/comic/PDF page that runs the
/// OCR stages; `Audio` is a granted media file that runs VAD and ASR; `Web` is
/// a pasted web link that runs the `web_link` stages and `Video` is the
/// video-link input ref that runs the probe/select/download stages. Image,
/// page, cue, audio, web and video inputs arrive with their own tickets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputSubtype {
    Text,
    Page,
    Audio,
    Web,
    Video,
}

impl InputSubtype {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Page => "page",
            Self::Audio => "audio",
            Self::Web => "web",
            Self::Video => "video",
        }
    }
}

/// Fixed route key. A Stage may repeat across routes; the full key cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RouteKey {
    pub pipeline: Pipeline,
    pub stage: Stage,
    pub input_subtype: InputSubtype,
    pub output_format: OutputFormat,
}

impl RouteKey {
    pub const fn new(
        pipeline: Pipeline,
        stage: Stage,
        input_subtype: InputSubtype,
        output_format: OutputFormat,
    ) -> Self {
        Self {
            pipeline,
            stage,
            input_subtype,
            output_format,
        }
    }

    pub fn describe(self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.pipeline.as_str(),
            self.stage.as_str(),
            self.input_subtype.as_str(),
            self.output_format.as_str()
        )
    }
}

/// One `segment` unit call. The handler turns this into a typed `engine.run`
/// request; the Job owns ids, fingerprints and the options snapshot.
pub struct SegmentDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub source_text: String,
    pub source_lang: Lang,
    pub deadline: Duration,
}

/// One `translate` unit call. Provider selection, the enabled switch and the
/// credential snapshot are decided by the Job; this module never reads a secret
/// and never falls back from a failing local runtime to the cloud.
pub struct TranslateDispatch<'a> {
    pub key: RouteKey,
    pub request: &'a TranslationRequest,
    pub profile: &'a ProviderProfile,
    pub gate: &'a ProviderGate,
    pub backend: Backend<'a>,
    pub cancel: &'a CancelToken,
    pub observer: &'a mut dyn StageObserver,
}

/// One OCR unit call (`detect_text` or `ocr`). The granted page image path is
/// resolved by the caller from the per-Job file grant and carried here; the
/// engine resolves model assets from its runtime-granted resources.
pub struct OcrDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub image_path: String,
    pub deadline: Duration,
}

/// One ASR unit call (`vad` or `transcribe`). The granted media path and source
/// language are resolved by the caller from the per-Job file grant and carried
/// here; the engine resolves model assets from its runtime-granted resources.
pub struct AsrDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub media_path: String,
    pub source_lang: Lang,
    pub resume_from_ms: u64,
    pub deadline: Duration,
}

/// One image unit call (`repair_image`, `typeset` or `export`). The frozen unit
/// contract carries no image payload, so the engine resolves the page state from
/// its workspace; this dispatch carries only the frozen envelope.
pub struct ImageDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub deadline: Duration,
}

/// One web unit call (`resolve_link`, `extract_web` or `fetch_images`). The
/// frozen unit contract carries no web payload, so the engine resolves the URL
/// from the workspace manifest; this dispatch carries only the frozen envelope.
pub struct WebDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub deadline: Duration,
}

/// One video unit call (`probe_media`, `select_subtitle`, `download_subtitle`,
/// `download_audio`, `parse_subtitle`, `extract_bitmap_subtitle`,
/// `ocr_bitmap_subtitle`, `extract_audio` or `cleanup`). The frozen unit contract
/// carries no video payload, so the link identity (URL and browser) travels
/// through the ``video`` input ref; the dispatch carries only the frozen envelope
/// and the engine resolves the media state from its own workspace.
pub struct VideoDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub deadline: Duration,
    pub progress: Option<&'a mut dyn FnMut(Stage, u64, Option<u64>)>,
}

/// One PDF unit call (`render_pages`). The frozen unit contract carries no PDF
/// payload, so the engine resolves the granted source path from its workspace
/// manifest (`pdf-<job>.json`); this dispatch carries only the frozen envelope.
pub struct RenderPagesDispatch<'a> {
    pub key: RouteKey,
    pub supervisor: &'a EngineSupervisor,
    pub job_id: Id,
    pub generation: u32,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub deadline: Duration,
    pub progress: Option<&'a mut dyn FnMut(Stage, u64, Option<u64>)>,
}

pub type SegmentHandler =
    for<'a> fn(SegmentDispatch<'a>) -> Result<SegmentOutput, PipelineDispatchError>;
pub type TranslateHandler =
    for<'a> fn(TranslateDispatch<'a>) -> Result<TranslateOutput, PipelineDispatchError>;
pub type OcrHandler =
    for<'a> fn(OcrDispatch<'a>) -> Result<OcrOutput, PipelineDispatchError>;
pub type AsrHandler =
    for<'a> fn(AsrDispatch<'a>) -> Result<AsrOutput, PipelineDispatchError>;
pub type ImageHandler =
    for<'a> fn(ImageDispatch<'a>) -> Result<EmptyPayload, PipelineDispatchError>;
pub type WebHandler =
    for<'a> fn(WebDispatch<'a>) -> Result<EmptyPayload, PipelineDispatchError>;
pub type VideoHandler =
    for<'a> fn(VideoDispatch<'a>) -> Result<EmptyPayload, PipelineDispatchError>;
pub type RenderPagesHandler =
    for<'a> fn(RenderPagesDispatch<'a>) -> Result<EmptyPayload, PipelineDispatchError>;

#[derive(Clone, Copy)]
pub enum StageHandler {
    Segment(SegmentHandler),
    Translate(TranslateHandler),
    DetectText(OcrHandler),
    Ocr(OcrHandler),
    Vad(AsrHandler),
    Transcribe(AsrHandler),
    RepairImage(ImageHandler),
    Typeset(ImageHandler),
    Export(ImageHandler),
    ResolveLink(WebHandler),
    ExtractWeb(WebHandler),
    FetchImages(WebHandler),
    RenderPages(RenderPagesHandler),
    ProbeMedia(VideoHandler),
    SelectSubtitle(VideoHandler),
    DownloadSubtitle(VideoHandler),
    DownloadAudio(VideoHandler),
    ParseSubtitle(VideoHandler),
    ExtractBitmapSubtitle(VideoHandler),
    OcrBitmapSubtitle(VideoHandler),
    DetectRegion(VideoHandler),
    SampleFrames(VideoHandler),
    OcrHardsub(VideoHandler),
    MergeCues(VideoHandler),
    ExtractAudio(VideoHandler),
    Cleanup(VideoHandler),
}

impl StageHandler {
    pub const fn stage(self) -> Stage {
        match self {
            Self::Segment(_) => Stage::Segment,
            Self::Translate(_) => Stage::Translate,
            Self::DetectText(_) => Stage::DetectText,
            Self::Ocr(_) => Stage::Ocr,
            Self::Vad(_) => Stage::Vad,
            Self::Transcribe(_) => Stage::Transcribe,
            Self::RepairImage(_) => Stage::RepairImage,
            Self::Typeset(_) => Stage::Typeset,
            Self::Export(_) => Stage::Export,
            Self::ResolveLink(_) => Stage::ResolveLink,
            Self::ExtractWeb(_) => Stage::ExtractWeb,
            Self::FetchImages(_) => Stage::FetchImages,
            Self::RenderPages(_) => Stage::RenderPages,
            Self::ProbeMedia(_) => Stage::ProbeMedia,
            Self::SelectSubtitle(_) => Stage::SelectSubtitle,
            Self::DownloadSubtitle(_) => Stage::DownloadSubtitle,
            Self::DownloadAudio(_) => Stage::DownloadAudio,
            Self::ParseSubtitle(_) => Stage::ParseSubtitle,
            Self::ExtractBitmapSubtitle(_) => Stage::ExtractBitmapSubtitle,
            Self::OcrBitmapSubtitle(_) => Stage::OcrBitmapSubtitle,
            Self::DetectRegion(_) => Stage::DetectRegion,
            Self::SampleFrames(_) => Stage::SampleFrames,
            Self::OcrHardsub(_) => Stage::OcrHardsub,
            Self::MergeCues(_) => Stage::MergeCues,
            Self::ExtractAudio(_) => Stage::ExtractAudio,
            Self::Cleanup(_) => Stage::Cleanup,
        }
    }
}

/// One capability-owned route: the key it answers and the actual function.
#[derive(Clone, Copy)]
pub struct RouteDescriptor {
    pub key: RouteKey,
    pub handler: StageHandler,
}

#[derive(Debug)]
pub enum PipelineDispatchError {
    DuplicateRoute(RouteKey),
    StageNotInPipeline(RouteKey),
    HandlerStageMismatch {
        key: RouteKey,
        handler_stage: Stage,
    },
    NotImplemented(RouteKey),
    RegistryInvalid,
    Busy,
    Closed,
    Engine(transly_runtime::engine::EngineError),
    Llm(transly_runtime::llm::LlmError),
    InvalidOutput(&'static str),
    PageManifest(crate::pipeline_handlers::image::PageManifestError),
    WebManifest(crate::pipeline_handlers::web::WebManifestError),
    PdfManifest(crate::pipeline_handlers::pdf::PdfManifestError),
}

impl std::fmt::Display for PipelineDispatchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateRoute(key) => {
                write!(formatter, "duplicate pipeline route {}", key.describe())
            }
            Self::StageNotInPipeline(key) => write!(
                formatter,
                "stage {} is not in pipeline {}",
                key.stage.as_str(),
                key.pipeline.as_str()
            ),
            Self::HandlerStageMismatch { key, handler_stage } => write!(
                formatter,
                "handler for {} implements {}",
                key.describe(),
                handler_stage.as_str()
            ),
            Self::NotImplemented(key) => {
                write!(formatter, "pipeline route {} is not implemented", key.describe())
            }
            Self::RegistryInvalid => formatter.write_str("pipeline registry discovery failed"),
            Self::Busy => formatter.write_str("a pipeline unit is still running"),
            Self::Closed => formatter.write_str("pipeline dispatcher is closed"),
            Self::Engine(error) => write!(formatter, "engine segment failed: {error}"),
            Self::Llm(error) => write!(formatter, "translation failed: {error}"),
            Self::InvalidOutput(reason) => write!(formatter, "invalid stage output: {reason}"),
            Self::PageManifest(error) => write!(formatter, "page manifest unavailable: {error}"),
            Self::WebManifest(error) => write!(formatter, "web manifest unavailable: {error}"),
            Self::PdfManifest(error) => write!(formatter, "pdf manifest unavailable: {error}"),
        }
    }
}

impl std::error::Error for PipelineDispatchError {}

/// Validated route table. Construction is the only place discovery is checked;
/// lookup is a small linear scan over the delivered routes.
pub struct PipelineRegistry {
    routes: Vec<RouteDescriptor>,
}

impl PipelineRegistry {
    pub fn from_groups(
        groups: &[&[RouteDescriptor]],
    ) -> Result<Self, PipelineDispatchError> {
        let mut routes: Vec<RouteDescriptor> = Vec::new();
        for descriptor in groups.iter().flat_map(|group| group.iter()) {
            let key = descriptor.key;
            if !stage_in_pipeline(key.pipeline, key.stage) {
                return Err(PipelineDispatchError::StageNotInPipeline(key));
            }
            if descriptor.handler.stage() != key.stage {
                return Err(PipelineDispatchError::HandlerStageMismatch {
                    key,
                    handler_stage: descriptor.handler.stage(),
                });
            }
            if routes.iter().any(|existing| existing.key == key) {
                return Err(PipelineDispatchError::DuplicateRoute(key));
            }
            routes.push(*descriptor);
        }
        Ok(Self { routes })
    }

    /// The delivered registry generated from the capability handler files.
    pub fn builtin() -> Result<Self, PipelineDispatchError> {
        Self::from_groups(generated::HANDLER_ROUTES)
    }

    pub fn resolve(&self, key: RouteKey) -> Option<StageHandler> {
        self.routes
            .iter()
            .find(|descriptor| descriptor.key == key)
            .map(|descriptor| descriptor.handler)
    }

    pub fn keys(&self) -> impl Iterator<Item = RouteKey> + '_ {
        self.routes.iter().map(|descriptor| descriptor.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ocr_route(stage: Stage, subtype: InputSubtype) -> RouteDescriptor {
        RouteDescriptor {
            key: RouteKey::new(Pipeline::Capture, stage, subtype, OutputFormat::None),
            handler: match stage {
                Stage::DetectText => StageHandler::DetectText(detect_text_stub),
                Stage::Ocr => StageHandler::Ocr(detect_text_stub),
                _ => unreachable!("test route is an OCR stage"),
            },
        }
    }

    fn detect_text_stub(_call: OcrDispatch<'_>) -> Result<OcrOutput, PipelineDispatchError> {
        Ok(OcrOutput {
            warnings: Vec::new(),
        })
    }

    fn translate_stub(_call: TranslateDispatch<'_>) -> Result<TranslateOutput, PipelineDispatchError> {
        Err(PipelineDispatchError::NotImplemented(RouteKey::new(
            Pipeline::Capture,
            Stage::Translate,
            InputSubtype::Text,
            OutputFormat::None,
        )))
    }

    fn image_stub(_call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
        Ok(EmptyPayload {})
    }

    fn render_pages_stub(
        _call: RenderPagesDispatch<'_>,
    ) -> Result<EmptyPayload, PipelineDispatchError> {
        Ok(EmptyPayload {})
    }

    #[test]
    fn builtin_registry_advertises_render_pages_route() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        let render = registry
            .resolve(RouteKey::new(
                Pipeline::Capture,
                Stage::RenderPages,
                InputSubtype::Page,
                OutputFormat::None,
            ))
            .expect("render_pages page route");
        assert!(matches!(render, StageHandler::RenderPages(_)));
    }

    #[test]
    fn render_pages_stage_outside_capture_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Subtitle,
                Stage::RenderPages,
                InputSubtype::Page,
                OutputFormat::None,
            ),
            handler: StageHandler::RenderPages(render_pages_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::StageNotInPipeline(_))),
            "render_pages is not in the subtitle pipeline"
        );
    }

    #[test]
    fn builtin_registry_advertises_ocr_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        let detect = registry
            .resolve(RouteKey::new(
                Pipeline::Capture,
                Stage::DetectText,
                InputSubtype::Page,
                OutputFormat::None,
            ))
            .expect("detect_text page route");
        assert!(matches!(detect, StageHandler::DetectText(_)));
        let ocr = registry
            .resolve(RouteKey::new(
                Pipeline::Capture,
                Stage::Ocr,
                InputSubtype::Page,
                OutputFormat::None,
            ))
            .expect("ocr page route");
        assert!(matches!(ocr, StageHandler::Ocr(_)));
    }

    #[test]
    fn builtin_registry_advertises_image_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        let repair = registry
            .resolve(RouteKey::new(
                Pipeline::Capture,
                Stage::RepairImage,
                InputSubtype::Page,
                OutputFormat::None,
            ))
            .expect("repair_image page route");
        assert!(matches!(repair, StageHandler::RepairImage(_)));
        let typeset = registry
            .resolve(RouteKey::new(
                Pipeline::Capture,
                Stage::Typeset,
                InputSubtype::Page,
                OutputFormat::None,
            ))
            .expect("typeset page route");
        assert!(matches!(typeset, StageHandler::Typeset(_)));
        for format in [OutputFormat::Png, OutputFormat::Webp, OutputFormat::Pdf] {
            let export = registry
                .resolve(RouteKey::new(
                    Pipeline::Capture,
                    Stage::Export,
                    InputSubtype::Page,
                    format,
                ))
                .expect("export page route");
            assert!(matches!(export, StageHandler::Export(_)));
        }
    }

    #[test]
    fn image_stage_outside_capture_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Speech,
                Stage::Typeset,
                InputSubtype::Page,
                OutputFormat::None,
            ),
            handler: StageHandler::Typeset(image_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::StageNotInPipeline(_))),
            "typeset is not in the speech pipeline"
        );
    }

    #[test]
    fn duplicate_route_is_rejected() {
        let route = ocr_route(Stage::DetectText, InputSubtype::Page);
        let error = PipelineRegistry::from_groups(&[&[route], &[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::DuplicateRoute(_))),
            "duplicate key must be rejected"
        );
    }

    #[test]
    fn ocr_stage_outside_capture_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Speech,
                Stage::Ocr,
                InputSubtype::Page,
                OutputFormat::None,
            ),
            handler: StageHandler::Ocr(detect_text_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::StageNotInPipeline(_))),
            "ocr is not in the speech pipeline"
        );
    }

    #[test]
    fn handler_stage_mismatch_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Capture,
                Stage::DetectText,
                InputSubtype::Page,
                OutputFormat::None,
            ),
            // A translate handler answering a detect_text key.
            handler: StageHandler::Translate(translate_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::HandlerStageMismatch { .. })),
            "handler/stage mismatch must be rejected"
        );
    }

    #[test]
    fn unregistered_page_route_is_not_implemented() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        let missing = registry.resolve(RouteKey::new(
            Pipeline::Capture,
            Stage::Ocr,
            InputSubtype::Page,
            OutputFormat::Png,
        ));
        assert!(missing.is_none(), "an unknown output format must not resolve");
    }

    fn asr_stub(_call: AsrDispatch<'_>) -> Result<AsrOutput, PipelineDispatchError> {
        Ok(AsrOutput { cues: Vec::new() })
    }

    #[test]
    fn builtin_registry_advertises_asr_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        let vad = registry
            .resolve(RouteKey::new(
                Pipeline::Audio,
                Stage::Vad,
                InputSubtype::Audio,
                OutputFormat::None,
            ))
            .expect("vad audio route");
        assert!(matches!(vad, StageHandler::Vad(_)));
        let transcribe = registry
            .resolve(RouteKey::new(
                Pipeline::Audio,
                Stage::Transcribe,
                InputSubtype::Audio,
                OutputFormat::None,
            ))
            .expect("transcribe audio route");
        assert!(matches!(transcribe, StageHandler::Transcribe(_)));
    }

    #[test]
    fn asr_stage_outside_audio_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Capture,
                Stage::Transcribe,
                InputSubtype::Audio,
                OutputFormat::None,
            ),
            handler: StageHandler::Transcribe(asr_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::StageNotInPipeline(_))),
            "transcribe is not in the capture pipeline"
        );
    }

    #[test]
    fn asr_handler_stage_mismatch_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Audio,
                Stage::Vad,
                InputSubtype::Audio,
                OutputFormat::None,
            ),
            // A transcribe handler answering a vad key.
            handler: StageHandler::Transcribe(asr_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::HandlerStageMismatch { .. })),
            "vad/transcribe mismatch must be rejected"
        );
    }

    fn video_stub(_call: VideoDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
        Ok(EmptyPayload {})
    }

    #[test]
    fn builtin_registry_advertises_video_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        for stage in [
            Stage::ProbeMedia,
            Stage::SelectSubtitle,
            Stage::DownloadSubtitle,
            Stage::DownloadAudio,
            Stage::ParseSubtitle,
            Stage::ExtractBitmapSubtitle,
            Stage::OcrBitmapSubtitle,
            Stage::ExtractAudio,
            Stage::Cleanup,
        ] {
            let resolved = registry
                .resolve(RouteKey::new(
                    Pipeline::VideoLink,
                    stage,
                    InputSubtype::Video,
                    OutputFormat::None,
                ))
                .unwrap_or_else(|| panic!("{stage:?} video route missing"));
            assert!(matches!(
                resolved,
                StageHandler::ProbeMedia(_)
                    | StageHandler::SelectSubtitle(_)
                    | StageHandler::DownloadSubtitle(_)
                    | StageHandler::DownloadAudio(_)
                    | StageHandler::ParseSubtitle(_)
                    | StageHandler::ExtractBitmapSubtitle(_)
                    | StageHandler::OcrBitmapSubtitle(_)
                    | StageHandler::ExtractAudio(_)
                    | StageHandler::Cleanup(_)
            ));
        }
    }

    #[test]
    fn video_stage_outside_video_link_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Capture,
                Stage::ProbeMedia,
                InputSubtype::Video,
                OutputFormat::None,
            ),
            handler: StageHandler::ProbeMedia(video_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::StageNotInPipeline(_))),
            "probe_media is not in the capture pipeline"
        );
    }

    #[test]
    fn builtin_registry_advertises_hardsub_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        for stage in [
            Stage::DetectRegion,
            Stage::SampleFrames,
            Stage::OcrHardsub,
            Stage::MergeCues,
        ] {
            let resolved = registry
                .resolve(RouteKey::new(
                    Pipeline::VideoLink,
                    stage,
                    InputSubtype::Video,
                    OutputFormat::None,
                ))
                .unwrap_or_else(|| panic!("{stage:?} hardsub route missing"));
            assert!(matches!(
                resolved,
                StageHandler::DetectRegion(_)
                    | StageHandler::SampleFrames(_)
                    | StageHandler::OcrHardsub(_)
                    | StageHandler::MergeCues(_)
            ));
        }
    }

    #[test]
    fn hardsub_stage_outside_video_link_is_rejected() {
        let route = RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Capture,
                Stage::DetectRegion,
                InputSubtype::Video,
                OutputFormat::None,
            ),
            handler: StageHandler::DetectRegion(video_stub),
        };
        let error = PipelineRegistry::from_groups(&[&[route]]);
        assert!(
            matches!(error, Err(PipelineDispatchError::StageNotInPipeline(_))),
            "detect_region is not in the capture pipeline"
        );
    }
}
