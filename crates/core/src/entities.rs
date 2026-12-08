//! Persistent entities and their validated JSON payloads from
//! `docs/design/15-data-model.md` §2.3–§2.5.
//!
//! JSON columns are typed here: no caller may hand a dictionary to the store.

use crate::enums::*;
use crate::values::{
    validate_relative_path, BBox, ContainerPath, Digest, Id, Label, Lang, Polygon, Range, Time,
    Validate, Validation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn known_target(lang: &Lang) -> Validation {
    if lang.is_unknown() {
        Err("INVALID_ARGUMENT")
    } else {
        Ok(())
    }
}

fn time_order(created_at: &Time, updated_at: &Time) -> Validation {
    if created_at <= updated_at {
        Ok(())
    } else {
        Err("INVALID_ARGUMENT")
    }
}

fn unique_ids(ids: &[Id]) -> Validation {
    let mut seen = std::collections::BTreeSet::new();
    if ids.iter().all(|id| seen.insert(id.as_str())) {
        Ok(())
    } else {
        Err("INVALID_ARGUMENT")
    }
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub id: Id,
    pub kind: DocumentKind,
    pub title: Label,
    pub source_lang: Lang,
    pub target_lang: Lang,
    pub source_ref: SourceRef,
    pub source_fingerprint: Digest,
    #[schemars(range(min = 1))]
    pub revision: u32,
    pub flags: DocumentFlags,
    pub metadata: DocumentMetadata,
    pub created_at: Time,
    pub updated_at: Time,
}

impl Validate for Document {
    fn validate(&self) -> Validation {
        if self.revision < 1 {
            return Err("INVALID_ARGUMENT");
        }
        known_target(&self.target_lang)?;
        time_order(&self.created_at, &self.updated_at)?;
        self.flags.validate()?;
        self.metadata.validate()?;
        self.source_ref.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentFlags {
    pub keyword_blocked: bool,
    pub blocked_count: u32,
    pub keyword_rules_version: Label,
}

impl Validate for DocumentFlags {
    fn validate(&self) -> Validation {
        if self.keyword_blocked == (self.blocked_count > 0) {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentMetadata {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub author: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub published_at: Option<Time>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub site_name: Option<Label>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub description: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub page_count: Option<u32>,
    pub reading_direction: ReadingDirection,
    pub extractor_version: Label,
    #[schemars(range(min = 1, max = 1))]
    pub pipeline_schema_version: u32,
}

impl Validate for DocumentMetadata {
    fn validate(&self) -> Validation {
        if self.pipeline_schema_version == 1 {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

/// `Document.source_ref`. The tag selects the member; unknown fields are rejected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SourceRef {
    Asset(AssetSourceRef),
    Web(WebSourceRef),
    Video(VideoSourceRef),
    Capture(CaptureSourceRef),
    Speech(SpeechSourceRef),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetSourceRef {
    #[serde(rename = "type")]
    pub kind: SourceAssetTag,
    pub asset_id: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSourceRef {
    #[serde(rename = "type")]
    pub kind: SourceWebTag,
    /// `http(s)` URL with userinfo, fragment and query removed.
    pub canonical_url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VideoSourceRef {
    #[serde(rename = "type")]
    pub kind: SourceVideoTag,
    pub origin: String,
    pub extractor: String,
    pub media_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureSourceRef {
    #[serde(rename = "type")]
    pub kind: SourceCaptureTag,
    pub method: CaptureMethod,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpeechSourceRef {
    #[serde(rename = "type")]
    pub kind: SourceSpeechTag,
    pub session_label: Label,
}

impl Validate for SourceRef {
    fn validate(&self) -> Validation {
        match self {
            SourceRef::Asset(source) => {
                if source.asset_id.as_str().is_empty() {
                    Err("INVALID_ARGUMENT")
                } else {
                    Ok(())
                }
            }
            SourceRef::Web(source) => {
                if source.canonical_url.starts_with("http://")
                    || source.canonical_url.starts_with("https://")
                {
                    Ok(())
                } else {
                    Err("INVALID_ARGUMENT")
                }
            }
            SourceRef::Video(source) => {
                if source.origin.is_empty() || source.extractor.is_empty() || source.media_id.is_empty()
                {
                    Err("INVALID_ARGUMENT")
                } else {
                    Ok(())
                }
            }
            SourceRef::Capture(_) => Ok(()),
            SourceRef::Speech(source) => {
                if source.session_label.as_str().is_empty() {
                    Err("INVALID_ARGUMENT")
                } else {
                    Ok(())
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Asset
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub id: Id,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub document_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub job_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub parent_asset_id: Option<Id>,
    pub kind: AssetKind,
    pub retention: Retention,
    #[schemars(regex(pattern = "^(?!/)(?!.*[\\\\:\\x00-\\x1f])(?!.*(?:^|/)\\.\\.?(?:/|$))(?!.*//)[^/]+(?:/[^/]+)*$"))]
    pub relative_path: String,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub sha256: Option<Digest>,
    pub mime_type: String,
    pub byte_size: u64,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub page_index: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub width_px: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub height_px: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub duration_ms: Option<u64>,
    pub metadata: AssetMetadata,
    pub created_at: Time,
}

impl Validate for Asset {
    fn validate(&self) -> Validation {
        validate_relative_path(&self.relative_path)?;
        if self.mime_type.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        if self.retention == Retention::Persistent && self.sha256.is_none() {
            return Err("INVALID_ARGUMENT");
        }
        if self.width_px.is_some() != self.height_px.is_some() {
            return Err("INVALID_ARGUMENT");
        }
        if self.kind == AssetKind::Model
            && (self.document_id.is_some() || self.retention != Retention::Persistent)
        {
            return Err("INVALID_ARGUMENT");
        }
        self.metadata.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetMetadata {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub coordinate_space: Option<CoordinateSpace>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub derivation: Option<AssetDerivation>,
    pub translation_ids: Vec<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub model: Option<ModelMetadata>,
}

impl Validate for AssetMetadata {
    fn validate(&self) -> Validation {
        unique_ids(&self.translation_ids)?;
        if let Some(space) = &self.coordinate_space {
            space.validate()?;
        }
        if let Some(model) = &self.model {
            model.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoordinateSpace {
    pub unit: CoordinateUnit,
    pub width: f64,
    pub height: f64,
    pub crop_box: [f64; 4],
    pub rotation_deg: RotationDeg,
    pub source_to_upright: [f64; 6],
}

impl Validate for CoordinateSpace {
    fn validate(&self) -> Validation {
        if self.width.is_finite()
            && self.width > 0.0
            && self.height.is_finite()
            && self.height > 0.0
            && self.crop_box.iter().all(|v| v.is_finite())
            && self.source_to_upright.iter().all(|v| v.is_finite())
        {
            Ok(())
        } else {
            Err("INVALID_GEOMETRY")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetDerivation {
    pub tool: Label,
    pub version: Label,
    pub input_hash: Digest,
    pub options_hash: Digest,
}

impl Validate for AssetDerivation {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelMetadata {
    pub catalog_id: Label,
    pub format: ModelFormat,
    pub role: ModelRole,
    pub verified: bool,
    pub manifest_hash: Digest,
    pub files: Vec<ModelFile>,
}

impl Validate for ModelMetadata {
    fn validate(&self) -> Validation {
        if self.files.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        for file in &self.files {
            file.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelFile {
    #[schemars(regex(pattern = "^(?!/)(?!.*[\\\\:\\x00-\\x1f])(?!.*(?:^|/)\\.\\.?(?:/|$))(?!.*//)[^/]+(?:/[^/]+)*$"))]
    pub path: String,
    pub sha256: Digest,
    pub byte_size: u64,
}

impl Validate for ModelFile {
    fn validate(&self) -> Validation {
        validate_relative_path(&self.path)
    }
}

// ---------------------------------------------------------------------------
// ProviderProfile
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderProfile {
    pub id: Id,
    pub name: Label,
    pub kind: ProviderKind,
    #[schemars(range(min = 1))]
    pub revision: u32,
    pub enabled: bool,
    pub protocol: Protocol,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub base_url: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub api_key_ref: Option<String>,
    pub auth_style: AuthStyle,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub model_ref: Option<Id>,
    pub models: ProviderModels,
    pub capabilities: ProviderCapabilities,
    pub pricing: ProviderPricing,
    pub limits: ProviderLimits,
    pub defaults: ProviderDefaults,
    pub transport: ProviderTransport,
    pub headers: ProviderHeaders,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub runtime: Option<ProviderRuntime>,
    pub created_at: Time,
    pub updated_at: Time,
}

impl Validate for ProviderProfile {
    fn validate(&self) -> Validation {
        if self.revision < 1 {
            return Err("INVALID_ARGUMENT");
        }
        time_order(&self.created_at, &self.updated_at)?;
        match self.kind {
            ProviderKind::Local => {
                if self.protocol != Protocol::LlamaServer
                    || self.model_ref.is_none()
                    || self.api_key_ref.is_some()
                    || self.base_url.is_some()
                {
                    return Err("INVALID_ARGUMENT");
                }
                if let Some(runtime) = &self.runtime {
                    runtime.validate()?;
                }
            }
            ProviderKind::Cloud => {
                if self.protocol == Protocol::LlamaServer || self.model_ref.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                if self.runtime.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
            }
        }
        self.capabilities.validate()?;
        self.pricing.validate()?;
        self.defaults.validate()?;
        self.transport.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderModels {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub translate: Option<Label>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub structured: Option<Label>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub fast: Option<Label>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub vision: Option<Label>,
}

impl Validate for ProviderModels {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderCapabilities {
    pub stream: bool,
    pub json_object: bool,
    pub json_schema: bool,
    pub thinking_toggle: bool,
    pub effort_levels: Vec<EffortLevel>,
    pub vision: bool,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub max_context: Option<u32>,
}

impl Validate for ProviderCapabilities {
    fn validate(&self) -> Validation {
        let mut seen = std::collections::BTreeSet::new();
        if self
            .effort_levels
            .iter()
            .all(|level| seen.insert(level.as_str()))
        {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderPricing {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    #[schemars(range(min = 0))]
    pub input: Option<f64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    #[schemars(range(min = 0))]
    pub output: Option<f64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    #[schemars(range(min = 0))]
    pub cache_read: Option<f64>,
    pub currency: Label,
}

impl Validate for ProviderPricing {
    fn validate(&self) -> Validation {
        let values = [self.input, self.output, self.cache_read];
        if values
            .iter()
            .flatten()
            .all(|value| value.is_finite() && *value >= 0.0)
        {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderLimits {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub rpm: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub tpm: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub concurrency: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub rpd: Option<u32>,
}

impl Validate for ProviderLimits {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderDefaults {
    #[schemars(range(min = 0.0, max = 2.0))]
    pub temperature: f64,
    #[schemars(range(min = 1))]
    pub max_tokens: u32,
    pub thinking: bool,
    pub effort: EffortLevel,
    pub response_format: ResponseFormat,
}

impl Validate for ProviderDefaults {
    fn validate(&self) -> Validation {
        if self.temperature.is_finite() && (0.0..=2.0).contains(&self.temperature) {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderTransport {
    #[schemars(range(min = 1))]
    pub timeout_ms: u32,
    pub max_retries: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub proxy_ref: Option<String>,
}

impl Validate for ProviderTransport {
    fn validate(&self) -> Validation {
        if self.timeout_ms >= 1 {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderHeaders {
    #[serde(rename = "HTTP-Referer", default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub http_referer: Option<String>,
    #[serde(rename = "X-Title", default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub x_title: Option<String>,
    /// Azure Translator resource region.
    // Not `required_nullable`: profiles stored before this field existed do not
    // carry the key, so a missing key must deserialize as None.
    #[serde(
        rename = "Ocp-Apim-Subscription-Region",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub subscription_region: Option<String>,
}

impl Validate for ProviderHeaders {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderRuntime {
    pub backend: RuntimeBackend,
    #[schemars(range(min = 1))]
    pub ctx_size: u32,
    pub kv_type_k: KvCacheType,
    pub kv_type_v: KvCacheType,
    #[schemars(range(min = -1))]
    pub gpu_layers: i32,
    #[schemars(range(min = 1, max = 1))]
    pub parallel: u32,
    pub runtime_version: Label,
}

impl Validate for ProviderRuntime {
    fn validate(&self) -> Validation {
        if self.ctx_size >= 1 && self.gpu_layers >= -1 && self.parallel == 1 {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

// ---------------------------------------------------------------------------
// Segment, TextBlock
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub id: Id,
    pub document_id: Id,
    pub ordinal: u32,
    pub kind: SegmentKind,
    pub source_text: String,
    pub source_lang: Lang,
    #[schemars(range(min = 1))]
    pub source_revision: u32,
    pub origin_key: Label,
    pub translatable: bool,
    pub flags: SegmentFlags,
    pub created_at: Time,
    pub updated_at: Time,
}

impl Validate for Segment {
    fn validate(&self) -> Validation {
        if self.source_revision < 1 {
            return Err("INVALID_ARGUMENT");
        }
        time_order(&self.created_at, &self.updated_at)?;
        if self.kind == SegmentKind::Image && self.translatable {
            return Err("INVALID_ARGUMENT");
        }
        self.flags.validate()
    }
}

/// The absolute source time range a segment's origin locator carries.
///
/// ASR, speech, hardsub and subtitle locators all end a `:`-separated token
/// with `<start_ms>-<end_ms>`; a text segment has no such token, so a text
/// document cannot be exported as a subtitle by accident. The store and the
/// export use this one parser so a row and its export never disagree.
pub fn origin_time_range(origin_key: &str) -> Option<(u64, u64)> {
    for token in origin_key.rsplit(':') {
        let Some((start, end)) = token.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (start.parse::<u64>(), end.parse::<u64>()) else {
            continue;
        };
        if start < end {
            return Some((start, end));
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SegmentFlags {
    pub keyword_blocked: bool,
    pub matched_rule_ids: Vec<Label>,
    pub keyword_rules_version: Label,
    pub needs_review: bool,
}

impl Validate for SegmentFlags {
    fn validate(&self) -> Validation {
        if self.keyword_blocked != !self.matched_rule_ids.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        let mut seen = std::collections::BTreeSet::new();
        if self
            .matched_rule_ids
            .iter()
            .all(|id| seen.insert(id.as_str()))
        {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextBlock {
    pub id: Id,
    pub segment_id: Id,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub asset_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub page_index: Option<u32>,
    pub ordinal: u32,
    pub container_path: ContainerPath,
    pub source_start: u32,
    pub source_end: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub bbox: Option<BBox>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub polygon: Option<Polygon>,
    pub writing_mode: WritingMode,
    pub order_source: OrderSource,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub confidence: Option<f64>,
    pub style: TextBlockStyle,
    pub structure: TextBlockStructure,
}

impl Validate for TextBlock {
    fn validate(&self) -> Validation {
        if self.source_end < self.source_start {
            return Err("INVALID_ARGUMENT");
        }
        if self.bbox.is_some() && self.asset_id.is_none() {
            return Err("INVALID_GEOMETRY");
        }
        if self.polygon.is_some() && self.bbox.is_none() {
            return Err("INVALID_GEOMETRY");
        }
        if let Some(confidence) = self.confidence {
            if !(0.0..=1.0).contains(&confidence) || !confidence.is_finite() {
                return Err("INVALID_ARGUMENT");
            }
        }
        self.style.validate()?;
        self.structure.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextBlockStyle {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub font_family: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub font_size_norm: Option<f64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub foreground: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub background: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub stroke_color: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub stroke_width_norm: Option<f64>,
    pub rotation_deg: f64,
    pub align: TextAlign,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub bubble_polygon: Option<Polygon>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub mask_asset_id: Option<Id>,
}

impl Validate for TextBlockStyle {
    fn validate(&self) -> Validation {
        if ![Some(self.rotation_deg), self.font_size_norm, self.stroke_width_norm]
            .into_iter().flatten().all(f64::is_finite) {
            return Err("INVALID_GEOMETRY");
        }
        if let Some(size) = self.font_size_norm {
            if size <= 0.0 {
                return Err("INVALID_GEOMETRY");
            }
        }
        if let Some(width) = self.stroke_width_norm {
            if width < 0.0 {
                return Err("INVALID_GEOMETRY");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextBlockStructure {
    pub block_type: BlockType,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub heading_level: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub list_ordered: Option<bool>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub list_index: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub row: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub column: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub language: Option<Label>,
    #[schemars(length(max = 64))]
    pub links: Vec<TextLink>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub alt: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub title: Option<String>,
}

impl Validate for TextBlockStructure {
    fn validate(&self) -> Validation {
        if self.links.len() > 64 {
            return Err("INVALID_ARGUMENT");
        }
        for link in &self.links {
            link.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextLink {
    pub range: Range,
    #[schemars(length(min = 1))]
    pub href: String,
}

impl Validate for TextLink {
    fn validate(&self) -> Validation {
        if self.href.is_empty() || self.href.len() > 2048 {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Translation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Translation {
    pub id: Id,
    pub segment_id: Id,
    pub target_lang: Lang,
    #[schemars(range(min = 1))]
    pub version: u32,
    pub text: String,
    pub origin: TranslationOrigin,
    pub quality: Quality,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub provider_profile_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub provider_profile_revision: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub job_id: Option<Id>,
    #[schemars(range(min = 1))]
    pub source_revision: u32,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub glossary_fingerprint: Digest,
    pub context: TranslationContext,
    pub provenance: TranslationProvenance,
    pub qa: TranslationQa,
    pub is_selected: bool,
    pub created_at: Time,
}

impl Validate for Translation {
    fn validate(&self) -> Validation {
        if self.version < 1 || self.source_revision < 1 {
            return Err("INVALID_ARGUMENT");
        }
        known_target(&self.target_lang)?;
        if self.text.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        if self.provider_profile_id.is_some() && self.provider_profile_revision.is_none() {
            return Err("INVALID_ARGUMENT");
        }
        self.context.validate()?;
        self.provenance.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslationContext {
    pub mode: ContextMode,
    pub segment_ids: Vec<Id>,
    pub source_revisions: Vec<u32>,
    pub context_hash: Digest,
    pub prompt_template_version: Label,
}

impl Validate for TranslationContext {
    fn validate(&self) -> Validation {
        if self.segment_ids.len() != self.source_revisions.len() {
            return Err("INVALID_ARGUMENT");
        }
        unique_ids(&self.segment_ids)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslationProvenance {
    pub model_label: Label,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub model_sha256: Option<Digest>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub runtime_version: Option<Label>,
    pub model_files: Vec<ModelProvenanceFile>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub template_hash: Option<Digest>,
    pub requested_execution_fingerprint: Digest,
    pub parameters: TranslationParameters,
    pub usage: TranslationUsage,
    pub provider_kind: ProvenanceKind,
    pub source_text_hash: Digest,
}

impl Validate for TranslationProvenance {
    fn validate(&self) -> Validation {
        self.parameters.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelProvenanceFile {
    pub path: String,
    pub sha256: Digest,
}

impl Validate for ModelProvenanceFile {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslationParameters {
    #[schemars(range(min = 0.0, max = 2.0))]
    pub temperature: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub top_p: Option<f64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub top_k: Option<u32>,
    pub thinking: bool,
    pub effort: EffortLevel,
}

impl Validate for TranslationParameters {
    fn validate(&self) -> Validation {
        if !self.temperature.is_finite() || !(0.0..=2.0).contains(&self.temperature) {
            return Err("INVALID_ARGUMENT");
        }
        if let Some(top_p) = self.top_p {
            if !top_p.is_finite() || !(0.0..=1.0).contains(&top_p) {
                return Err("INVALID_ARGUMENT");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslationUsage {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub input_tokens: Option<u64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub output_tokens: Option<u64>,
}

impl Validate for TranslationUsage {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslationQa {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub back_translation: Option<String>,
    pub flags: Vec<Label>,
    pub reviewed: bool,
}

impl Validate for TranslationQa {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Subtitle cue and mapping
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubtitleCue {
    pub id: Id,
    pub document_id: Id,
    pub track_key: Label,
    pub role: SubtitleRole,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub source: Option<SubtitleSource>,
    pub ordinal: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    #[schemars(length(min = 1, max = 2))]
    pub lines: Vec<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub speaker: Option<String>,
    pub alignment: SubtitleAlignment,
    pub fingerprint: Digest,
    pub settings: SubtitleCueSettings,
}

impl Validate for SubtitleCue {
    fn validate(&self) -> Validation {
        if self.end_ms <= self.start_ms {
            return Err("INVALID_ARGUMENT");
        }
        if self.lines.is_empty() || self.lines.len() > 2 {
            return Err("INVALID_ARGUMENT");
        }
        if self.lines.iter().any(|line| line.is_empty()) {
            return Err("INVALID_ARGUMENT");
        }
        self.settings.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubtitleCueSettings {
    pub language: Lang,
    pub bilingual: bool,
    pub cps_limit: f64,
    pub max_line_chars: u32,
    pub min_duration_ms: u32,
    pub max_duration_ms: u32,
    pub gap_ms: u32,
    pub qa_flags: Vec<Label>,
}

impl Validate for SubtitleCueSettings {
    fn validate(&self) -> Validation {
        if !self.cps_limit.is_finite()
            || self.cps_limit <= 0.0
            || self.max_line_chars == 0
            || self.max_duration_ms < self.min_duration_ms
        {
            return Err("INVALID_ARGUMENT");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubtitleCueSegment {
    pub cue_id: Id,
    pub segment_id: Id,
    pub ordinal: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub translation_id: Option<Id>,
    pub source_start: u32,
    pub source_end: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub target_start: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub target_end: Option<u32>,
}

impl Validate for SubtitleCueSegment {
    fn validate(&self) -> Validation {
        if self.source_end < self.source_start {
            return Err("INVALID_ARGUMENT");
        }
        match (self.target_start, self.target_end) {
            (None, None) => {}
            (Some(start), Some(end)) => {
                if end < start {
                    return Err("INVALID_ARGUMENT");
                }
                if self.translation_id.is_none() {
                    return Err("INVALID_ARGUMENT");
                }
            }
            _ => return Err("INVALID_ARGUMENT"),
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Glossary, history
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlossaryTerm {
    pub id: Id,
    pub source_lang: Lang,
    pub target_lang: Lang,
    #[schemars(length(min = 1))]
    pub source: String,
    #[schemars(length(min = 1))]
    pub target: String,
    pub match_mode: MatchMode,
    pub case_sensitive: bool,
    pub note: String,
    pub enabled: bool,
    #[schemars(range(min = 1))]
    pub revision: u32,
    pub updated_at: Time,
}

impl Validate for GlossaryTerm {
    fn validate(&self) -> Validation {
        if self.source.is_empty() || self.target.is_empty() || self.revision < 1 {
            return Err("INVALID_ARGUMENT");
        }
        known_target(&self.target_lang)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub id: Id,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub document_id: Option<Id>,
    pub kind: DocumentKind,
    pub title: Label,
    pub snapshot: HistorySnapshot,
    pub snapshot_hash: Digest,
    pub saved_at: Time,
}

impl Validate for HistoryEntry {
    fn validate(&self) -> Validation {
        self.snapshot.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistorySnapshot {
    pub source_lang: Lang,
    pub target_lang: Lang,
    pub quality: Quality,
    pub items: Vec<HistoryItem>,
}

impl Validate for HistorySnapshot {
    fn validate(&self) -> Validation {
        known_target(&self.target_lang)?;
        for (index, item) in self.items.iter().enumerate() {
            if item.ordinal != index as u32 {
                return Err("INVALID_ARGUMENT");
            }
            item.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryItem {
    pub ordinal: u32,
    pub source: String,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub target: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub start_ms: Option<u64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub end_ms: Option<u64>,
    pub keyword_blocked: bool,
}

impl Validate for HistoryItem {
    fn validate(&self) -> Validation {
        match (self.start_ms, self.end_ms) {
            (None, None) => Ok(()),
            (Some(start), Some(end)) if start < end => Ok(()),
            _ => Err("INVALID_ARGUMENT"),
        }
    }
}

// ---------------------------------------------------------------------------
// Warning, progress
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Warning {
    pub code: WarningCode,
    pub stage: Stage,
    #[schemars(length(max = 100))]
    pub segment_ids: Vec<Id>,
    #[schemars(length(max = 100))]
    pub asset_ids: Vec<Id>,
    pub message_key: Label,
}

impl Validate for Warning {
    fn validate(&self) -> Validation {
        if self.segment_ids.len() > 100 || self.asset_ids.len() > 100 {
            return Err("INVALID_ARGUMENT");
        }
        unique_ids(&self.segment_ids)?;
        unique_ids(&self.asset_ids)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    pub completed: u64,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub total: Option<u64>,
    pub unit: ProgressUnit,
}

impl Validate for Progress {
    fn validate(&self) -> Validation {
        match self.total {
            Some(total) if self.completed > total => Err("INVALID_ARGUMENT"),
            _ => Ok(()),
        }
    }
}
