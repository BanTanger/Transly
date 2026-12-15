//! Closed enumerations from `docs/design/15-data-model.md` §2.2–§2.7,
//! `docs/design/18-video-link.md` and `docs/design/20-desktop-integration.md` §2.
//!
//! Every enum here is a wire value. Adding a member is a contract change: the
//! SQLite `CHECK` constraints, the generated schema and the fixtures move with it.

use crate::values::Validation;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! string_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        pub enum $name {
            $(#[serde(rename = $value)] $variant),+
        }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),+
                }
            }

            /// Every declared member, in declaration order.
            ///
            /// A mapping whose completeness matters iterates this instead of
            /// naming a representative subset: a new member then fails the
            /// covering test on the same commit instead of silently taking a
            /// fallback arm.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
        }
        impl crate::values::Validate for $name {
            fn validate(&self) -> Validation {
                Ok(())
            }
        }
    };
}

string_enum!(Quality {
    Fast => "fast",
    Standard => "standard",
    Refined => "refined",
});

string_enum!(Pipeline {
    Subtitle => "subtitle",
    Audio => "audio",
    WebLink => "web_link",
    Speech => "speech",
    Capture => "capture",
    VideoLink => "video_link",
});

string_enum!(DocumentKind {
    Subtitle => "subtitle",
    Audio => "audio",
    Web => "web",
    Speech => "speech",
    Text => "text",
    Image => "image",
    Comic => "comic",
    Pdf => "pdf",
    Video => "video",
});

string_enum!(Theme {
    Quiet => "quiet",
    Liquid => "liquid",
    Paper => "paper",
    Swiss => "swiss",
    Terminal => "terminal",
    Bento => "bento",
});

string_enum!(Browser {
    None => "none",
    Firefox => "firefox",
    Chrome => "chrome",
    Edge => "edge",
    Safari => "safari",
});

string_enum!(WritingMode {
    HorizontalLtr => "horizontal_ltr",
    HorizontalRtl => "horizontal_rtl",
    VerticalRl => "vertical_rl",
    VerticalLr => "vertical_lr",
});

string_enum!(ReadingDirection {
    Ltr => "ltr",
    Rtl => "rtl",
});

string_enum!(ErrorCode {
    InvalidArgument => "INVALID_ARGUMENT",
    InvalidGeometry => "INVALID_GEOMETRY",
    NotFound => "NOT_FOUND",
    CursorStale => "CURSOR_STALE",
    InputRequired => "INPUT_REQUIRED",
    PermissionDenied => "PERMISSION_DENIED",
    SourceUnavailable => "SOURCE_UNAVAILABLE",
    ModelUnavailable => "MODEL_UNAVAILABLE",
    DependencyMissing => "DEPENDENCY_MISSING",
    ModelInUse => "MODEL_IN_USE",
    QueueFull => "QUEUE_FULL",
    ProviderDisabled => "PROVIDER_DISABLED",
    LocalInferenceFailed => "LOCAL_INFERENCE_FAILED",
    CloudRequestFailed => "CLOUD_REQUEST_FAILED",
    CheckpointIncompatible => "CHECKPOINT_INCOMPATIBLE",
    StorageFull => "STORAGE_FULL",
    StorageError => "STORAGE_ERROR",
    RevisionConflict => "REVISION_CONFLICT",
    SubtitleQaFailed => "SUBTITLE_QA_FAILED",
    Cancelled => "CANCELLED",
    InternalError => "INTERNAL_ERROR",
});

string_enum!(WarningCode {
    KeywordBlocked => "KEYWORD_BLOCKED",
    SourceFallback => "SOURCE_FALLBACK",
    OcrLowConfidence => "OCR_LOW_CONFIDENCE",
    AssetMissing => "ASSET_MISSING",
    AlignmentFallback => "ALIGNMENT_FALLBACK",
    SubtitleQaFailed => "SUBTITLE_QA_FAILED",
    CleanupFailed => "CLEANUP_FAILED",
});

string_enum!(VideoLinkError {
    LoginRequired => "VL_LOGIN_REQUIRED",
    RegionRestricted => "VL_REGION_RESTRICTED",
    CookieAbe => "VL_COOKIE_ABE",
    SafariPermission => "VL_SAFARI_PERMISSION",
    KeychainDenied => "VL_KEYCHAIN_DENIED",
    YtdlpOutdated => "VL_YTDLP_OUTDATED",
    DiskFull => "VL_DISK_FULL",
    CookieSnapshotBusy => "VL_COOKIE_SNAPSHOT_BUSY",
    CookieDatabaseTooLarge => "VL_COOKIE_DATABASE_TOO_LARGE",
    CookieFileInvalid => "VL_COOKIE_FILE_INVALID",
    CookieFileNoMatch => "VL_COOKIE_FILE_NO_MATCH",
    BrowserNotFound => "VL_BROWSER_NOT_FOUND",
    BrowserUnsupported => "VL_BROWSER_UNSUPPORTED",
    NotSingleMedia => "VL_NOT_SINGLE_MEDIA",
    NoAudioFormat => "VL_NO_AUDIO_FORMAT",
    NoAudioTrack => "VL_NO_AUDIO_TRACK",
    HardsubRegionInvalid => "VL_HARDSUB_REGION_INVALID",
    MediaTooLarge => "VL_MEDIA_TOO_LARGE",
    RateLimited => "VL_RATE_LIMITED",
    Timeout => "VL_TIMEOUT",
    Network => "VL_NETWORK",
    AsrFailed => "VL_ASR_FAILED",
    CleanupFailed => "VL_CLEANUP_FAILED",
    ExtractionFailed => "VL_EXTRACTION_FAILED",
});

string_enum!(WebLinkError {
    UrlInvalid => "WEB_URL_INVALID",
    QueryNotDurable => "WEB_QUERY_NOT_DURABLE",
    FragmentNotDurable => "WEB_FRAGMENT_NOT_DURABLE",
    HostUnresolved => "WEB_HOST_UNRESOLVED",
    PrivateTarget => "WEB_PRIVATE_TARGET",
});

string_enum!(
    /// Image failures distinguish unreadable bytes from a failed text detector.
    ImageError {
    UnsupportedFormat => "IMG_UNSUPPORTED_FORMAT",
    InferenceFailed => "IMG_INFERENCE_FAILED",
});

string_enum!(
    /// Runtime / ASR packaging pauses: missing external tools, inference runtimes,
    /// or catalog model weights. Distinct from ``VL_*`` / ``WEB_*`` / ``IMG_*``
    /// so a missing ``ffprobe`` never reads as ``MODEL_UNAVAILABLE`` (#148/#149).
    RuntimeError {
    MissingFfmpeg => "RT_MISSING_FFMPEG",
    MissingFfprobe => "RT_MISSING_FFPROBE",
    MissingFasterWhisper => "RT_MISSING_FASTER_WHISPER",
    MissingSherpaOnnx => "RT_MISSING_SHERPA_ONNX",
    MissingWhisperCli => "RT_MISSING_WHISPER_CLI",
    MissingRuntime => "RT_MISSING_RUNTIME",
    MissingSileroVadOnnx => "RT_MISSING_SILERO_VAD_ONNX",
    MissingSileroVadGgml => "RT_MISSING_SILERO_VAD_GGML",
    MissingSensevoice => "RT_MISSING_SENSEVOICE",
    MissingWhisperTurboCt2 => "RT_MISSING_WHISPER_TURBO_CT2",
    MissingWhisperTurboGgml => "RT_MISSING_WHISPER_TURBO_GGML",
    MissingModel => "RT_MISSING_MODEL",
});

string_enum!(TransportCode {
    PermissionDenied => "PERMISSION_DENIED",
    PermissionRestartRequired => "PERMISSION_RESTART_REQUIRED",
    HotkeyConflict => "HOTKEY_CONFLICT",
    CaptureCancelled => "CAPTURE_CANCELLED",
    SelectionUnavailable => "SELECTION_UNAVAILABLE",
    ClipboardChanged => "CLIPBOARD_CHANGED",
    ProtectedContent => "PROTECTED_CONTENT",
    AudioDeviceLost => "AUDIO_DEVICE_LOST",
    AudioOverrun => "AUDIO_OVERRUN",
    EngineNotReady => "ENGINE_NOT_READY",
    EngineCrashed => "ENGINE_CRASHED",
    IpcEof => "IPC_EOF",
    ProtocolMismatch => "PROTOCOL_MISMATCH",
    IpcFrameTooLarge => "IPC_FRAME_TOO_LARGE",
    EventGap => "EVENT_GAP",
    CursorStale => "CURSOR_STALE",
    PackageIncompatible => "PACKAGE_INCOMPATIBLE",
    DatabaseTooNew => "DATABASE_TOO_NEW",
});

string_enum!(ErrorDomain {
    VideoLink => "video_link",
    WebLink => "web_link",
    Runtime => "runtime",
    Image => "image",
});

/// A classified capability failure's closed domain code.
///
/// Each family names one pipeline's deterministic rejections: ``VL_*`` for
/// video-link resolution, ``WEB_*`` for web-link URL validation, ``RT_*``
/// for runtime/ASR packaging pauses (ffmpeg, inference deps, model weights),
/// and ``IMG_*`` for image decoding or text detection failures.
/// The variant fixes the `Job.error.domain` the code pairs with, so a code from
/// one family can never be reported under another domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DomainCode {
    VideoLink(VideoLinkError),
    WebLink(WebLinkError),
    Runtime(RuntimeError),
    Image(ImageError),
}

impl DomainCode {
    pub fn domain(self) -> ErrorDomain {
        match self {
            Self::VideoLink(_) => ErrorDomain::VideoLink,
            Self::WebLink(_) => ErrorDomain::WebLink,
            Self::Runtime(_) => ErrorDomain::Runtime,
            Self::Image(_) => ErrorDomain::Image,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::VideoLink(code) => code.as_str(),
            Self::WebLink(code) => code.as_str(),
            Self::Runtime(code) => code.as_str(),
            Self::Image(code) => code.as_str(),
        }
    }
}

impl From<VideoLinkError> for DomainCode {
    fn from(code: VideoLinkError) -> Self {
        Self::VideoLink(code)
    }
}

impl From<WebLinkError> for DomainCode {
    fn from(code: WebLinkError) -> Self {
        Self::WebLink(code)
    }
}

impl From<RuntimeError> for DomainCode {
    fn from(code: RuntimeError) -> Self {
        Self::Runtime(code)
    }
}

impl From<ImageError> for DomainCode {
    fn from(code: ImageError) -> Self {
        Self::Image(code)
    }
}

impl crate::values::Validate for DomainCode {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

string_enum!(JobState {
    Queued => "queued",
    Running => "running",
    WaitingResource => "waiting_resource",
    WaitingInput => "waiting_input",
    Interrupted => "interrupted",
    Cancelling => "cancelling",
    Succeeded => "succeeded",
    Failed => "failed",
    Cancelled => "cancelled",
});

impl JobState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobState::Succeeded | JobState::Failed | JobState::Cancelled
        )
    }
}

string_enum!(Stage {
    Ingest => "ingest",
    ResolveLink => "resolve_link",
    ExtractWeb => "extract_web",
    FetchImages => "fetch_images",
    SelectSubtitle => "select_subtitle",
    DownloadSubtitle => "download_subtitle",
    DownloadAudio => "download_audio",
    ParseSubtitle => "parse_subtitle",
    ProbeMedia => "probe_media",
    ExtractBitmapSubtitle => "extract_bitmap_subtitle",
    OcrBitmapSubtitle => "ocr_bitmap_subtitle",
    DetectRegion => "detect_region",
    SampleFrames => "sample_frames",
    OcrHardsub => "ocr_hardsub",
    ExtractAudio => "extract_audio",
    MergeCues => "merge_cues",
    CaptureInput => "capture_input",
    CaptureAudio => "capture_audio",
    Vad => "vad",
    Transcribe => "transcribe",
    RenderPages => "render_pages",
    DetectText => "detect_text",
    Ocr => "ocr",
    Segment => "segment",
    ScreenKeywords => "screen_keywords",
    Translate => "translate",
    PolishTranslation => "polish_translation",
    RepairImage => "repair_image",
    Typeset => "typeset",
    ReflowSubtitles => "reflow_subtitles",
    Export => "export",
    Cleanup => "cleanup",
});

string_enum!(SegmentKind {
    Sentence => "sentence",
    Bubble => "bubble",
    Heading => "heading",
    ListItem => "list_item",
    Quote => "quote",
    Code => "code",
    TableCell => "table_cell",
    Image => "image",
});

string_enum!(OrderSource {
    Extractor => "extractor",
    RtlSort => "rtl_sort",
    User => "user",
});

string_enum!(BlockType {
    Text => "text",
    Heading => "heading",
    ListItem => "list_item",
    Quote => "quote",
    Code => "code",
    TableCell => "table_cell",
    Image => "image",
});

string_enum!(TextAlign {
    Start => "start",
    Center => "center",
    End => "end",
});

string_enum!(CoordinateUnit {
    Pixel => "pixel",
    PdfPoint => "pdf_point",
});

string_enum!(AssetKind {
    Source => "source",
    Page => "page",
    Image => "image",
    Audio => "audio",
    Subtitle => "subtitle",
    Mask => "mask",
    CleanPlate => "clean_plate",
    TextLayer => "text_layer",
    Rendered => "rendered",
    Export => "export",
    Model => "model",
});

string_enum!(Retention {
    Persistent => "persistent",
    JobTemp => "job_temp",
});

string_enum!(ProviderKind {
    Local => "local",
    Cloud => "cloud",
});

string_enum!(Protocol {
    LlamaServer => "llama-server",
    OpenaiChat => "openai-chat",
    OpenaiResponses => "openai-responses",
    AnthropicMessages => "anthropic-messages",
    GeminiNative => "gemini-native",
    GoogleTranslate => "google-translate",
    AzureTranslator => "azure-translator",
    GoogleWeb => "google-web",
    MicrosoftEdge => "microsoft-edge",
});

impl Protocol {
    /// Whether this protocol needs a credential with its default auth style.
    /// The two free machine-translation endpoints take no key at all; a local
    /// runtime needs a model, not a credential.
    pub fn requires_credential(self) -> bool {
        !matches!(
            self,
            Self::LlamaServer | Self::GoogleWeb | Self::MicrosoftEdge
        )
    }

    /// OpenAI-compatible servers can explicitly opt out of authentication.
    pub fn requires_credential_for(self, auth: AuthStyle) -> bool {
        match self {
            Self::OpenaiChat | Self::OpenaiResponses => auth != AuthStyle::None,
            _ => self.requires_credential(),
        }
    }
}

string_enum!(AuthStyle {
    None => "none",
    Bearer => "bearer",
    XApiKey => "x-api-key",
    QueryKey => "query-key",
});

string_enum!(ModelFormat {
    Gguf => "gguf",
    WhisperGgml => "whisper-ggml",
    Onnx => "onnx",
    Ctranslate2 => "ctranslate2",
    Safetensors => "safetensors",
    Torchscript => "torchscript",
});

string_enum!(ModelRole {
    Translate => "translate",
    Asr => "asr",
    Ocr => "ocr",
    Detect => "detect",
    Inpaint => "inpaint",
});

string_enum!(KvCacheType {
    F16 => "f16",
    Q8_0 => "q8_0",
});

string_enum!(RuntimeBackend {
    Auto => "auto",
    Metal => "metal",
    Cuda => "cuda",
    Vulkan => "vulkan",
    Rocm => "rocm",
    Cpu => "cpu",
});

string_enum!(ResponseFormat {
    None => "none",
    JsonObject => "json_object",
    JsonSchema => "json_schema",
});

string_enum!(EffortLevel {
    None => "none",
    Low => "low",
    Medium => "medium",
    High => "high",
    Max => "max",
    Xhigh => "xhigh",
});

string_enum!(MatchMode {
    Exact => "exact",
    Word => "word",
    Substring => "substring",
});

string_enum!(SubtitleRole {
    Source => "source",
    Target => "target",
    Bilingual => "bilingual",
});

string_enum!(SubtitleSource {
    Srt => "srt",
    Manual => "manual",
    Automatic => "automatic",
    Bitmap => "bitmap",
    Hardsub => "hardsub",
    Asr => "asr",
    Both => "both",
});

string_enum!(SubtitleAlignment {
    Source => "source",
    VadWord => "vad_word",
    Proportional => "proportional",
    User => "user",
});

string_enum!(TranslationOrigin {
    Model => "model",
    User => "user",
});

string_enum!(TerminalOutcome {
    Succeeded => "succeeded",
    Failed => "failed",
    Cancelled => "cancelled",
});

string_enum!(AttemptReason {
    Initial => "initial",
    Resume => "resume",
    OomDowngrade => "oom_downgrade",
});

string_enum!(ContextMode {
    SentenceWindow => "sentence_window",
    ComicPage => "comic_page",
});

string_enum!(ProvenanceKind {
    Local => "local",
    Cloud => "cloud",
    User => "user",
});

string_enum!(StaleReason {
    SourceChanged => "source_changed",
    ContextChanged => "context_changed",
    GlossaryChanged => "glossary_changed",
    ExecutionChanged => "execution_changed",
});

string_enum!(CaptureMethod {
    Selection => "selection",
    Clipboard => "clipboard",
    Screenshot => "screenshot",
});

string_enum!(ProgressUnit {
    Segment => "segment",
    Page => "page",
    Byte => "byte",
    Millisecond => "millisecond",
    Step => "step",
});

string_enum!(OutputFormat {
    None => "none",
    Srt => "srt",
    Ass => "ass",
    Vtt => "vtt",
    Png => "png",
    Webp => "webp",
    Pdf => "pdf",
    Json => "json",
});

// Single-value tag enums make each untagged union member match exactly one
// `type`/`method` string, so `anyOf` resolves to one branch.
string_enum!(SourceAssetTag { Asset => "asset" });
string_enum!(SourceWebTag { Web => "web" });
string_enum!(SourceVideoTag { Video => "video" });
string_enum!(SourceCaptureTag { Capture => "capture" });
string_enum!(SourceSpeechTag { Speech => "speech" });

string_enum!(InputAssetTag { Asset => "asset" });
string_enum!(InputDocumentTag { Document => "document" });
string_enum!(InputWebTag { Web => "web" });
string_enum!(InputVideoTag { Video => "video" });
string_enum!(InputCaptureTag { Capture => "capture" });
string_enum!(InputSpeechTag { Speech => "speech" });

string_enum!(TextEntityKind {
    Segment => "segment",
    Translation => "translation",
    History => "history",
});

string_enum!(JobEventKind {
    Progress => "job.progress",
    State => "job.state",
});

string_enum!(ExportKindDocument {
    DocumentExport => "document_export",
});

string_enum!(ExportKindSettings {
    Settings => "settings",
});

string_enum!(ExportKindGlossary {
    Glossary => "glossary",
});

string_enum!(ExportKindHistory {
    History => "history",
});

string_enum!(UnitRequestKind {
    UnitRequest => "unit_request",
});

string_enum!(UnitResultKind {
    UnitResult => "unit_result",
});

string_enum!(FrameKind {
    Request => "request",
    Response => "response",
    Error => "error",
    Event => "event",
});

string_enum!(FrameRequest {
    Request => "request",
});

string_enum!(FrameResponse {
    Response => "response",
});

string_enum!(FrameError {
    Error => "error",
});

string_enum!(FrameEvent {
    Event => "event",
});

string_enum!(EngineEventProgress {
    JobProgress => "job.progress",
});

string_enum!(MethodHello {
    EngineHello => "engine.hello",
});

string_enum!(MethodPing {
    EnginePing => "engine.ping",
});

string_enum!(MethodRun {
    EngineRun => "engine.run",
});

string_enum!(MethodCancel {
    EngineCancel => "engine.cancel",
});

string_enum!(MethodReleaseGpu {
    EngineReleaseGpu => "engine.release_gpu",
});

string_enum!(MethodShutdown {
    EngineShutdown => "engine.shutdown",
});

string_enum!(EngineState {
    Ready => "ready",
    Busy => "busy",
    Stopping => "stopping",
});

string_enum!(SpeechBarTextColor {
    FollowTheme => "follow_theme",
    White => "white",
    Black => "black",
    WarmYellow => "warm_yellow",
});

/// Rotation applied before normalization. Serialized as a number (`0|90|180|270`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct RotationDeg(u16);

impl RotationDeg {
    pub fn degrees(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for RotationDeg {
    type Error = &'static str;
    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if matches!(value, 0 | 90 | 180 | 270) {
            Ok(Self(value))
        } else {
            Err("INVALID_GEOMETRY")
        }
    }
}

impl From<RotationDeg> for u16 {
    fn from(value: RotationDeg) -> Self {
        value.0
    }
}

impl JsonSchema for RotationDeg {
    fn schema_name() -> String {
        "RotationDeg".to_string()
    }
    fn json_schema(_: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        schemars::schema::SchemaObject {
            enum_values: Some(vec![
                serde_json::Value::from(0),
                serde_json::Value::from(90),
                serde_json::Value::from(180),
                serde_json::Value::from(270),
            ]),
            ..Default::default()
        }
        .into()
    }
}

impl crate::values::Validate for RotationDeg {
    fn validate(&self) -> Validation {
        Ok(())
    }
}
