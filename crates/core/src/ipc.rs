//! Boundary messages: Tauri projections from `docs/design/15-data-model.md` §2.9,
//! unit payloads nested into `engine.run` per `docs/tech-proposal.md` §3, and the
//! JSONL envelopes from `docs/design/20-desktop-integration.md` §2.
//!
//! The outer envelope is transport; the nested unit contract is the job payload.
//! Unknown fields are rejected by every member struct, so a payload is never an
//! arbitrary dictionary.

use crate::enums::*;
use crate::entities::{DocumentFlags, Progress, SegmentFlags, Warning};
use crate::jobs::{JobError, JobOptions};
use crate::values::{Digest, Id, Label, Lang, Time, Validate, Validation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Tauri command results (§2.9)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentSummary {
    pub id: Id,
    pub kind: DocumentKind,
    pub title: Label,
    pub source_lang: Lang,
    pub target_lang: Lang,
    #[schemars(range(min = 1))]
    pub revision: u32,
    pub segment_count: u32,
    pub translated_count: u32,
    pub stale_count: u32,
    pub flags: DocumentFlags,
    pub updated_at: Time,
}

impl Validate for DocumentSummary {
    fn validate(&self) -> Validation {
        if self.revision < 1 || self.translated_count > self.segment_count {
            return Err("INVALID_ARGUMENT");
        }
        self.flags.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextRef {
    pub entity_kind: TextEntityKind,
    pub entity_id: Id,
    pub field: Label,
    #[schemars(range(min = 1))]
    pub version: u32,
    pub total_scalars: u32,
}

impl Validate for TextRef {
    fn validate(&self) -> Validation {
        if self.version < 1 {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectedTranslationSummary {
    pub id: Id,
    pub target_lang: Lang,
    #[schemars(range(min = 1))]
    pub version: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub text: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub text_ref: Option<TextRef>,
    pub quality: Quality,
    pub origin: TranslationOrigin,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
}

impl Validate for SelectedTranslationSummary {
    fn validate(&self) -> Validation {
        if self.version < 1 || self.text.is_some() == self.text_ref.is_some() {
            return Err("INVALID_ARGUMENT");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SegmentSummary {
    pub id: Id,
    pub ordinal: u32,
    pub kind: SegmentKind,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub source_text: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub source_text_ref: Option<TextRef>,
    pub source_lang: Lang,
    #[schemars(range(min = 1))]
    pub source_revision: u32,
    pub translatable: bool,
    pub flags: SegmentFlags,
    pub block_count: u32,
    /// Source time range carried by the segment's origin locator. `None` for a
    /// text/document segment, which has no timeline to seek.
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub start_ms: Option<u64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub end_ms: Option<u64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub selected_translation: Option<SelectedTranslationSummary>,
    pub stale_reasons: Vec<StaleReason>,
}

impl Validate for SegmentSummary {
    fn validate(&self) -> Validation {
        if self.source_revision < 1 || self.source_text.is_some() == self.source_text_ref.is_some() {
            return Err("INVALID_ARGUMENT");
        }
        match (self.start_ms, self.end_ms) {
            (None, None) => {}
            (Some(start), Some(end)) if start < end => {}
            _ => return Err("INVALID_ARGUMENT"),
        }
        self.flags.validate()?;
        if let Some(translation) = &self.selected_translation {
            translation.validate()?;
        }
        let mut seen = std::collections::BTreeSet::new();
        if self
            .stale_reasons
            .iter()
            .all(|reason| seen.insert(reason.as_str()))
        {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SegmentPage {
    pub document_id: Id,
    pub document_revision: u32,
    #[schemars(length(max = 100))]
    pub items: Vec<SegmentSummary>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub next_cursor: Option<String>,
}

impl Validate for SegmentPage {
    fn validate(&self) -> Validation {
        if self.items.len() > 100 {
            return Err("INVALID_ARGUMENT");
        }
        for item in &self.items {
            item.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextRange {
    pub text: String,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub next_offset: Option<u32>,
    pub total_scalars: u32,
    #[schemars(range(min = 1))]
    pub version: u32,
}

impl Validate for TextRange {
    fn validate(&self) -> Validation {
        if self.version < 1 {
            return Err("INVALID_ARGUMENT");
        }
        if let Some(next) = self.next_offset {
            if next > self.total_scalars {
                return Err("INVALID_ARGUMENT");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobSummary {
    pub id: Id,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub document_id: Option<Id>,
    /// The provider profile this Job pinned at creation. The launcher names the
    /// exact engine (local model or cloud service) from it; `null` only for a
    /// Job that resolves no provider (for example a render-only PDF pass).
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub provider_profile_id: Option<Id>,
    pub pipeline: Pipeline,
    pub state: JobState,
    pub stage: Stage,
    #[schemars(range(min = 1))]
    pub attempt: u32,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub progress: Progress,
    pub warnings_count: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub error: Option<JobError>,
    pub event_seq: u64,
    pub created_at: Time,
    pub updated_at: Time,
}

impl Validate for JobSummary {
    fn validate(&self) -> Validation {
        if self.attempt < 1 || self.generation < 1 {
            return Err("INVALID_ARGUMENT");
        }
        self.progress.validate()?;
        if let Some(error) = &self.error {
            error.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WarningPage {
    pub job_id: Id,
    pub event_seq: u64,
    #[schemars(length(max = 100))]
    pub items: Vec<Warning>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub next_cursor: Option<String>,
}

impl Validate for WarningPage {
    fn validate(&self) -> Validation {
        if self.items.len() > 100 { return Err("INVALID_ARGUMENT"); }
        for item in &self.items {
            item.validate()?;
        }
        Ok(())
    }
}

/// Rust → WebView job event (§2.9). Progress is a merged latest value, never a
/// growing document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobEvent {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub event: JobEventKind,
    pub job_id: Id,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub document_id: Option<Id>,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub event_seq: u64,
    pub state: JobState,
    pub stage: Stage,
    pub progress: Progress,
    #[schemars(length(max = 10))]
    pub warnings: Vec<Warning>,
    pub warnings_count: u32,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub error: Option<JobError>,
    pub updated_at: Time,
}

impl Validate for JobEvent {
    fn validate(&self) -> Validation {
        if self.schema_version != 1 || self.generation < 1 || self.warnings.len() > 10 {
            return Err("INVALID_ARGUMENT");
        }
        self.progress.validate()?;
        for warning in &self.warnings {
            warning.validate()?;
        }
        if let Some(error) = &self.error {
            error.validate()?;
        }
        Ok(())
    }
}

/// `Result<T>` error body. Success bodies carry one of the typed `data`
/// projections above; the envelope itself never accepts a free dictionary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message_key: Label,
    pub retryable: bool,
    /// Failed-check detail from the boundary that raised the error (a schema
    /// fragment, or the missing dependency's component name). Omitted when the
    /// failure names nothing more specific than the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Validate for ApiError {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Unit payloads (§2.9) and engine.run nesting (tech-proposal §3)
// ---------------------------------------------------------------------------

/// One engine frame is capped at 1 MiB (#15 §2.8, #20 §2). A segment block
/// keeps a quarter of that so JSON escaping and envelope fields still fit, and
/// it never exceeds `read_text_range`'s 256 KiB per-call budget.
pub const MAX_SEGMENT_SOURCE_BYTES: usize = 262_144;

/// Durable locators are labels, not free text, so they share the 1024-byte
/// boundary budget used by `Label`.
pub const MAX_SEGMENT_LOCATOR_BYTES: usize = 1024;

/// A translation unit request. The tag is `type: "unit_request"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitRequest {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    #[serde(rename = "type")]
    pub kind: UnitRequestKind,
    pub request_id: Id,
    pub job_id: Id,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub unit_key: Digest,
    pub stage: Stage,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub payload: UnitPayload,
}

impl UnitRequest {
    pub fn validate_envelope(&self) -> Validation {
        if self.schema_version != 1 { return Err("CHECKPOINT_INCOMPATIBLE"); }
        if self.generation == 0 { return Err("INVALID_ARGUMENT"); }
        if !stage_accepts_payload(self.stage, &self.payload) {
            return Err("INVALID_ARGUMENT");
        }
        self.payload.validate()
    }

    /// The #3 nested unit contract carried inside `engine.run.params.unit`.
    pub fn as_spec(&self) -> UnitSpec {
        UnitSpec {
            stage: self.stage,
            unit_key: self.unit_key.clone(),
            input_fingerprint: self.input_fingerprint.clone(),
            execution_fingerprint: self.execution_fingerprint.clone(),
            payload: self.payload.clone(),
        }
    }
}

impl Validate for UnitRequest {
    fn validate(&self) -> Validation {
        self.validate_envelope()
    }
}

/// `engine.run.params.unit`: stage, unit key, fingerprints and closed payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitSpec {
    pub stage: Stage,
    pub unit_key: Digest,
    pub input_fingerprint: Digest,
    pub execution_fingerprint: Digest,
    pub payload: UnitPayload,
}

impl Validate for UnitSpec {
    fn validate(&self) -> Validation {
        if !stage_accepts_payload(self.stage, &self.payload) {
            return Err("INVALID_ARGUMENT");
        }
        self.payload.validate()
    }
}

/// Closed request payload union. Members are disjoint because each carries a
/// required payload shape and rejects unknown fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum UnitPayload {
    Translate(TranslateUnit),
    Segment(SegmentUnit),
    Ocr(OcrUnit),
    Asr(AsrUnit),
    Empty(EmptyPayload),
}

impl Validate for UnitPayload {
    fn validate(&self) -> Validation {
        match self {
            UnitPayload::Translate(unit) => unit.validate(),
            UnitPayload::Segment(unit) => unit.validate(),
            UnitPayload::Ocr(unit) => unit.validate(),
            UnitPayload::Asr(unit) => unit.validate(),
            UnitPayload::Empty(empty) => empty.validate(),
        }
    }
}

/// Closed stage/payload coupling. `translate` and `segment` each require their
/// own payload; `detect_text` and `ocr` carry the granted page image; `vad` and
/// `transcribe` carry the granted media path; every other Stage carries no
/// structured input.
fn stage_accepts_payload(stage: Stage, payload: &UnitPayload) -> bool {
    match stage {
        Stage::Translate => matches!(payload, UnitPayload::Translate(_)),
        Stage::Segment => matches!(payload, UnitPayload::Segment(_)),
        Stage::DetectText | Stage::Ocr => matches!(payload, UnitPayload::Ocr(_)),
        Stage::Vad | Stage::Transcribe => matches!(payload, UnitPayload::Asr(_)),
        _ => matches!(payload, UnitPayload::Empty(_)),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslateUnit {
    pub segments: Vec<TranslateInputSegment>,
}

impl Validate for TranslateUnit {
    fn validate(&self) -> Validation {
        if self.segments.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        let mut seen = std::collections::BTreeSet::new();
        for segment in &self.segments {
            segment.validate()?;
            if !seen.insert(segment.segment_id.as_str()) {
                return Err("DUPLICATE_SEGMENT_ID");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslateInputSegment {
    pub segment_id: Id,
    pub source_text: String,
    pub source_lang: Lang,
    #[schemars(range(min = 1))]
    pub source_revision: u32,
}

impl Validate for TranslateInputSegment {
    fn validate(&self) -> Validation {
        if self.source_revision < 1 {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// `segment` unit input: one source block that Python splits into sentences.
/// Keyword screening and context planning stay in later stages, so this payload
/// carries no rule, glossary or context fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SegmentUnit {
    pub source_text: String,
    pub source_lang: Lang,
}

impl Validate for SegmentUnit {
    fn validate(&self) -> Validation {
        if self.source_text.is_empty() || self.source_text.len() > MAX_SEGMENT_SOURCE_BYTES {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// One sentence produced from a `SegmentUnit`. `origin_locator` is the durable
/// source address, unique even when two lines repeat the same text; Rust derives
/// `Segment.id` (UUIDv7) and `origin_key` after this locator arrives.
/// `source_start`/`source_end` are Unicode scalar offsets into the request text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SegmentCandidate {
    pub source_text: String,
    pub origin_locator: String,
    pub source_start: u32,
    pub source_end: u32,
}

impl Validate for SegmentCandidate {
    fn validate(&self) -> Validation {
        if self.source_text.is_empty()
            || self.source_text.len() > MAX_SEGMENT_SOURCE_BYTES
            || self.origin_locator.is_empty()
            || self.origin_locator.len() > MAX_SEGMENT_LOCATOR_BYTES
            || self.source_start >= self.source_end
        {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// `segment` unit output. Candidates are disjoint ranges into the request text;
/// text and locator are validated together so a repeated sentence keeps its own
/// identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SegmentOutput {
    #[schemars(length(min = 1))]
    pub segments: Vec<SegmentCandidate>,
}

impl Validate for SegmentOutput {
    fn validate(&self) -> Validation {
        if self.segments.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut ranges: Vec<(u32, u32)> = Vec::with_capacity(self.segments.len());
        for segment in &self.segments {
            segment.validate()?;
            if !seen.insert(segment.origin_locator.as_str()) {
                return Err("DUPLICATE_ORIGIN_LOCATOR");
            }
            ranges.push((segment.source_start, segment.source_end));
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|pair| pair[1].0 < pair[0].1) {
            return Err("INVALID_ARGUMENT");
        }
        Ok(())
    }
}

/// `detect_text`/`ocr` unit input: the granted page image the engine reads.
/// The host resolves this absolute path from the per-Job file grant and never
/// accepts a path invented by the WebView.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OcrUnit {
    pub image_path: String,
}

impl Validate for OcrUnit {
    fn validate(&self) -> Validation {
        if self.image_path.trim().is_empty() {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// `vad`/`transcribe` unit input: the granted media path, the source language
/// that picks the ASR adapter, and the committed boundary a resumed run starts
/// from. The host resolves the absolute path from the per-Job file grant and
/// never accepts a path invented by the WebView. `resume_from_ms` is zero on a
/// fresh run and names the last committed cue's end on a resumed one, so the
/// adapter re-runs VAD from the boundary minus an overlap but never re-emits an
/// already committed chunk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AsrUnit {
    pub media_path: String,
    pub source_lang: Lang,
    #[serde(default)]
    pub resume_from_ms: u64,
}

impl Validate for AsrUnit {
    fn validate(&self) -> Validation {
        if self.media_path.trim().is_empty() {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// Payload for stages that carry no structured unit input.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyPayload {}

impl Validate for EmptyPayload {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

/// One non-fatal OCR observation surfaced to the Job, never a silent success.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OcrWarning {
    pub code: WarningCode,
    pub message: String,
}

impl Validate for OcrWarning {
    fn validate(&self) -> Validation {
        if self.message.trim().is_empty() {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// `detect_text`/`ocr` unit output. The blocks land in the workspace artifact
/// and every non-fatal observation (low confidence, empty recognition) reaches
/// the Job through ``warnings`` instead of being dropped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OcrOutput {
    #[serde(default)]
    pub warnings: Vec<OcrWarning>,
}

impl Validate for OcrOutput {
    fn validate(&self) -> Validation {
        for warning in &self.warnings {
            warning.validate()?;
        }
        Ok(())
    }
}

/// One transcribed cue with absolute source time and a stable chunk locator.
/// `adapter` names the closed ASR adapter that produced it (`sensevoice` for
/// zh/yue, `turbo` for every other language), so a resumed run and the driver
/// can prove the language routing without peeking at inference internals.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AsrCue {
    pub text: String,
    #[schemars(range(min = 0))]
    pub start_ms: u64,
    #[schemars(range(min = 1))]
    pub end_ms: u64,
    pub locator: String,
    pub adapter: String,
}

impl Validate for AsrCue {
    fn validate(&self) -> Validation {
        if self.text.is_empty() || self.text.len() > MAX_SEGMENT_SOURCE_BYTES {
            return Err("INVALID_ARGUMENT");
        }
        if self.start_ms >= self.end_ms {
            return Err("INVALID_ARGUMENT");
        }
        if self.locator.is_empty() || self.locator.len() > MAX_SEGMENT_LOCATOR_BYTES {
            return Err("INVALID_ARGUMENT");
        }
        match self.adapter.as_str() {
            "sensevoice" | "turbo" => {}
            _ => return Err("INVALID_ARGUMENT"),
        }
        Ok(())
    }
}

/// `vad`/`transcribe` unit output. VAD persists chunk boundaries to the
/// workspace artifact and returns no cues; `transcribe` returns the transcribed
/// cues in source order. A resumed run returns only the chunks after the
/// committed boundary, so a duplicate locator is a classified contract failure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AsrOutput {
    #[serde(default)]
    pub cues: Vec<AsrCue>,
}

impl Validate for AsrOutput {
    fn validate(&self) -> Validation {
        let mut seen = std::collections::BTreeSet::new();
        let mut previous_end = 0u64;
        for cue in &self.cues {
            cue.validate()?;
            if !seen.insert(cue.locator.as_str()) {
                return Err("DUPLICATE_ORIGIN_LOCATOR");
            }
            if cue.start_ms < previous_end {
                return Err("INVALID_ARGUMENT");
            }
            previous_end = cue.end_ms;
        }
        Ok(())
    }
}

/// A unit result. The tag is `type: "unit_result"`; `result` is the closed
/// stage payload, for translate `{"segments":[{segment_id,text}]}` and for
/// segment `{"segments":[{source_text,origin_locator,source_start,source_end}]}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitResult {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    #[serde(rename = "type")]
    pub kind: UnitResultKind,
    pub request_id: Id,
    pub job_id: Id,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub unit_key: Digest,
    pub stage: Stage,
    pub result: UnitOutput,
}

impl Validate for UnitResult {
    fn validate(&self) -> Validation {
        if self.schema_version != 1 { return Err("CHECKPOINT_INCOMPATIBLE"); }
        if self.generation == 0 { return Err("INVALID_ARGUMENT"); }
        if !stage_accepts_output(self.stage, &self.result) {
            return Err("INVALID_ARGUMENT");
        }
        self.result.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum UnitOutput {
    Translate(TranslateOutput),
    Segment(SegmentOutput),
    // `Empty` precedes `Ocr` and `Asr` so a bare `{}` resolves to an empty
    // output for stages without a payload; their `#[serde(default)]` vectors
    // would otherwise swallow every empty result.
    Empty(EmptyPayload),
    Ocr(OcrOutput),
    Asr(AsrOutput),
}

impl Validate for UnitOutput {
    fn validate(&self) -> Validation {
        match self {
            UnitOutput::Translate(output) => output.validate(),
            UnitOutput::Segment(output) => output.validate(),
            UnitOutput::Ocr(output) => output.validate(),
            UnitOutput::Asr(output) => output.validate(),
            UnitOutput::Empty(empty) => empty.validate(),
        }
    }
}

fn stage_accepts_output(stage: Stage, output: &UnitOutput) -> bool {
    match stage {
        Stage::Translate => matches!(output, UnitOutput::Translate(_)),
        Stage::Segment => matches!(output, UnitOutput::Segment(_)),
        Stage::DetectText | Stage::Ocr => matches!(output, UnitOutput::Ocr(_)),
        Stage::Vad | Stage::Transcribe => matches!(output, UnitOutput::Asr(_)),
        _ => matches!(output, UnitOutput::Empty(_)),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslateOutput {
    #[schemars(length(min = 1))]
    pub segments: Vec<TranslateOutputSegment>,
}

impl Validate for TranslateOutput {
    fn validate(&self) -> Validation {
        if self.segments.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        let mut seen = std::collections::BTreeSet::new();
        for segment in &self.segments {
            segment.validate()?;
            if !seen.insert(segment.segment_id.as_str()) {
                return Err("DUPLICATE_SEGMENT_ID");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranslateOutputSegment {
    pub segment_id: Id,
    pub text: String,
}

impl Validate for TranslateOutputSegment {
    fn validate(&self) -> Validation {
        if self.text.is_empty() {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

/// One request/result pair, used to prove the segment ID bijection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitExchange {
    pub request: UnitRequest,
    pub result: UnitResult,
}

impl Validate for UnitExchange {
    fn validate(&self) -> Validation {
        check_unit_exchange(self)
    }
}

/// Rejects missing, duplicate and foreign translation IDs, duplicate segment
/// locators or out-of-range candidates, plus envelope drift. Identity is
/// matched by key, never by array position.
pub fn check_unit_exchange(exchange: &UnitExchange) -> Validation {
    let request = &exchange.request;
    let result = &exchange.result;
    request.validate_envelope()?;
    result.validate()?;
    if request.schema_version != result.schema_version
        || request.request_id != result.request_id
        || request.job_id != result.job_id
        || request.generation != result.generation
        || request.unit_key != result.unit_key
        || request.stage != result.stage
    {
        return Err("INVALID_ARGUMENT");
    }
    match (&request.payload, &result.result) {
        (UnitPayload::Translate(requested), UnitOutput::Translate(produced)) => {
            check_translation_bijection(&requested.segments, &produced.segments)
        }
        (UnitPayload::Segment(requested), UnitOutput::Segment(produced)) => {
            check_segment_exchange(requested, produced)
        }
        (UnitPayload::Ocr(_), UnitOutput::Ocr(_)) => Ok(()),
        (UnitPayload::Asr(_), UnitOutput::Asr(_)) => Ok(()),
        (UnitPayload::Empty(_), UnitOutput::Empty(_)) => Ok(()),
        _ => Err("INVALID_ARGUMENT"),
    }
}

/// Segment candidates must stay inside the request text, keep unique durable
/// locators, and cover disjoint scalar ranges. Rust derives Segment IDs after
/// this check, so repeated text with different locators stays distinct.
pub fn check_segment_exchange(
    requested: &SegmentUnit,
    produced: &SegmentOutput,
) -> Validation {
    requested.validate()?;
    produced.validate()?;
    let scalars = requested.source_text.chars().count();
    if produced
        .segments
        .iter()
        .any(|segment| segment.source_end as usize > scalars)
    {
        return Err("INVALID_ARGUMENT");
    }
    Ok(())
}

/// The requested segment IDs and the produced IDs must be the same set.
pub fn check_translation_bijection(
    requested: &[TranslateInputSegment],
    produced: &[TranslateOutputSegment],
) -> Validation {
    let mut requested_ids = std::collections::BTreeSet::new();
    for segment in requested {
        if !requested_ids.insert(segment.segment_id.as_str()) {
            return Err("DUPLICATE_SEGMENT_ID");
        }
    }
    let mut produced_ids = std::collections::BTreeSet::new();
    for segment in produced {
        if !produced_ids.insert(segment.segment_id.as_str()) {
            return Err("DUPLICATE_SEGMENT_ID");
        }
    }
    if produced_ids
        .iter()
        .any(|id| !requested_ids.contains(id))
    {
        return Err("FOREIGN_SEGMENT_ID");
    }
    if requested_ids
        .iter()
        .any(|id| !produced_ids.contains(id))
    {
        return Err("MISSING_SEGMENT_ID");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// #20 JSONL envelopes
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum InputRef {
    Asset(InputAssetRef),
    Document(InputDocumentRef),
    Web(InputWebRef),
    Video(InputVideoRef),
    Capture(InputCaptureRef),
    Speech(InputSpeechRef),
}

impl Validate for InputRef {
    fn validate(&self) -> Validation {
        match self {
            InputRef::Asset(value) => value.validate(),
            InputRef::Document(value) => value.validate(),
            InputRef::Web(value) => value.validate(),
            InputRef::Video(value) => value.validate(),
            InputRef::Capture(value) => value.validate(),
            InputRef::Speech(value) => value.validate(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputAssetRef {
    #[serde(rename = "type")]
    pub kind: InputAssetTag,
    pub asset_id: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputDocumentRef {
    #[serde(rename = "type")]
    pub kind: InputDocumentTag,
    pub document_id: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputWebRef {
    #[serde(rename = "type")]
    pub kind: InputWebTag,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputVideoRef {
    #[serde(rename = "type")]
    pub kind: InputVideoTag,
    pub url: String,
    pub browser: Browser,
    /// Opaque Rust-issued session handle, never a filesystem path.
    pub profile_ref: Label,
    /// The granted local media path for a local-file video input. When set, the
    /// ref names a local container instead of an http(s) link; ``url`` is empty.
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub media_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputCaptureRef {
    #[serde(rename = "type")]
    pub kind: InputCaptureTag,
    pub capture_token: Label,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputSpeechRef {
    #[serde(rename = "type")]
    pub kind: InputSpeechTag,
    pub capture_token: Label,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransportError {
    pub code: TransportCode,
    pub retryable: bool,
    /// An additive closed domain code (``VL_*`` / ``WEB_*`` / ``RT_*``) carried
    /// by a classified capability failure; ``null`` for pure transport faults.
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub domain_code: Option<DomainCode>,
    /// The missing component's stable name (a Python module, an external binary,
    /// or a model id); ``null`` for a pure transport fault.
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub component: Option<Label>,
}

impl Validate for TransportError {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

/// `engine.hello`. The frame carries `kind: "request"` and `v: 1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineHelloRequest {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameRequest,
    pub request_id: Id,
    pub engine_generation: u32,
    pub method: MethodHello,
    pub params: EngineHelloParams,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineHelloParams {
    #[schemars(range(min = 1, max = 1))]
    pub protocol_version: u32,
    pub session_nonce: Id,
    pub engine_generation: u32,
    pub data_endpoint: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnginePingRequest {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameRequest,
    pub request_id: Id,
    pub engine_generation: u32,
    pub method: MethodPing,
    pub params: EnginePingParams,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnginePingParams {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineRunRequest {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameRequest,
    pub request_id: Id,
    pub engine_generation: u32,
    pub method: MethodRun,
    pub params: EngineRunParams,
}

/// `engine.run.params`. `options` is the Job snapshot; `unit` nests the #15 unit
/// contract instead of defining a second business entity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineRunParams {
    pub job_id: Id,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub input_refs: Vec<InputRef>,
    pub options: JobOptions,
    pub unit: UnitSpec,
}

impl Validate for EngineRunParams {
    fn validate(&self) -> Validation {
        if self.generation < 1 || self.input_refs.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        for input in &self.input_refs {
            input.validate()?;
        }
        self.options.validate()?;
        self.unit.validate()
    }
}

impl Validate for EngineRunRequest {
    fn validate(&self) -> Validation {
        version_only(self.version)?;
        self.params.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineCancelRequest {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameRequest,
    pub request_id: Id,
    pub engine_generation: u32,
    pub method: MethodCancel,
    pub params: EngineCancelParams,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineCancelParams {
    pub job_id: Id,
    #[schemars(range(min = 1))]
    pub generation: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineReleaseGpuRequest {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameRequest,
    pub request_id: Id,
    pub engine_generation: u32,
    pub method: MethodReleaseGpu,
    pub params: EngineReleaseGpuParams,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineReleaseGpuParams {
    pub lease_id: Id,
    pub engine_generation: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineShutdownRequest {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameRequest,
    pub request_id: Id,
    pub engine_generation: u32,
    pub method: MethodShutdown,
    pub params: EngineShutdownParams,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineShutdownParams {
    pub deadline_ms: u32,
}

/// Closed request union: exactly one member matches `method`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EngineRequest {
    Hello(EngineHelloRequest),
    Ping(EnginePingRequest),
    Run(EngineRunRequest),
    Cancel(EngineCancelRequest),
    ReleaseGpu(EngineReleaseGpuRequest),
    Shutdown(EngineShutdownRequest),
}

impl Validate for EngineRequest {
    fn validate(&self) -> Validation {
        match self {
            EngineRequest::Hello(value) => value.validate(),
            EngineRequest::Ping(value) => value.validate(),
            EngineRequest::Run(value) => value.validate(),
            EngineRequest::Cancel(value) => value.validate(),
            EngineRequest::ReleaseGpu(value) => value.validate(),
            EngineRequest::Shutdown(value) => value.validate(),
        }
    }
}

fn version_only(version: u32) -> Validation {
    if version == 1 {
        Ok(())
    } else {
        Err("PROTOCOL_MISMATCH")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineResponse {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameResponse,
    pub request_id: Id,
    pub engine_generation: u32,
    pub result: EngineResult,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EngineResult {
    State(EngineStateResult),
    Accepted(AcceptedResult),
    Unit(UnitResult),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineStateResult {
    pub state: EngineState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcceptedResult {
    pub accepted: bool,
}

impl Validate for EngineResult {
    fn validate(&self) -> Validation {
        match self {
            EngineResult::State(result) => result.validate(),
            EngineResult::Accepted(result) => result.validate(),
            EngineResult::Unit(result) => result.validate(),
        }
    }
}

impl Validate for EngineResponse {
    fn validate(&self) -> Validation {
        version_only(self.version)?;
        if let EngineResult::Unit(unit) = &self.result {
            if unit.request_id != self.request_id { return Err("INVALID_ARGUMENT"); }
        }
        self.result.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineErrorFrame {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameError,
    pub request_id: Id,
    pub engine_generation: u32,
    pub error: TransportError,
}

impl Validate for EngineErrorFrame {
    fn validate(&self) -> Validation {
        version_only(self.version)
    }
}

/// Engine progress event. Only `job.progress` is frozen here; other engine event
/// types belong to the ticket that defines their payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineEvent {
    #[serde(rename = "v")]
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub kind: FrameEvent,
    pub engine_generation: u32,
    pub job_id: Id,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub source_seq: u64,
    #[serde(rename = "type")]
    pub event: EngineEventProgress,
    pub payload: EngineProgressPayload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineProgressPayload {
    pub stage: Stage,
    pub completed: u64,
    /// `None` when the engine cannot learn the total (no `Content-Length` and
    /// no format size). The engine never invents a total just to fill the field.
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub total: Option<u64>,
}

impl Validate for EngineProgressPayload {
    fn validate(&self) -> Validation {
        match self.total {
            Some(total) if self.completed > total => Err("INVALID_ARGUMENT"),
            _ => Ok(()),
        }
    }
}

impl Validate for EngineEvent {
    fn validate(&self) -> Validation {
        if self.version != 1 || self.generation < 1 {
            return Err("INVALID_ARGUMENT");
        }
        self.payload.validate()
    }
}

macro_rules! validate_typed_members {
    ($($ty:ty),+ $(,)?) => {
        $(impl Validate for $ty {
            fn validate(&self) -> Validation { Ok(()) }
        })+
    };
}

validate_typed_members!(InputAssetRef, InputDocumentRef, InputCaptureRef, InputSpeechRef,
    EnginePingParams, EngineReleaseGpuParams, EngineShutdownParams, EngineStateResult);

impl Validate for InputWebRef {
    fn validate(&self) -> Validation {
        if self.url.starts_with("https://") || self.url.starts_with("http://") {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

impl Validate for InputVideoRef {
    fn validate(&self) -> Validation {
        match &self.media_path {
            // A local-file input: a granted path, no link URL.
            Some(path) => {
                if path.is_empty() {
                    Err("INVALID_ARGUMENT")
                } else {
                    Ok(())
                }
            }
            // A link input: one http(s) URL bounded and sanitized at the IPC
            // boundary (design §输入 rule 1), never trusted from the WebView.
            None => validate_video_link_url(&self.url),
        }
    }
}

/// The fixed byte bound for one pasted video URL (docs/design/18-video-link.md).
const MAX_VIDEO_URL_BYTES: usize = 8192;

/// Reject a video-link URL that is not a single, bounded, sanitized `http(s)`
/// URL: too long, multi-line, carrying userinfo, or any other scheme. The
/// backend repeats this check on every IPC input and never trusts the WebView.
fn validate_video_link_url(url: &str) -> Validation {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("INVALID_ARGUMENT");
    }
    if url.len() > MAX_VIDEO_URL_BYTES {
        return Err("INVALID_ARGUMENT");
    }
    if url.contains('\n') || url.contains('\r') {
        return Err("INVALID_ARGUMENT");
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let authority_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    if rest[..authority_end].contains('@') {
        return Err("INVALID_ARGUMENT");
    }
    Ok(())
}

impl Validate for EngineHelloParams {
    fn validate(&self) -> Validation {
        version_only(self.protocol_version)?;
        if self.data_endpoint.is_empty() { Err("INVALID_ARGUMENT") } else { Ok(()) }
    }
}

impl Validate for EngineCancelParams {
    fn validate(&self) -> Validation {
        if self.generation == 0 { Err("INVALID_ARGUMENT") } else { Ok(()) }
    }
}

macro_rules! validate_control_request {
    ($($ty:ty),+ $(,)?) => {
        $(impl Validate for $ty {
            fn validate(&self) -> Validation {
                version_only(self.version)?;
                self.params.validate()
            }
        })+
    };
}

validate_control_request!(EngineHelloRequest, EnginePingRequest, EngineCancelRequest,
    EngineReleaseGpuRequest, EngineShutdownRequest);

impl Validate for AcceptedResult {
    fn validate(&self) -> Validation {
        if self.accepted { Ok(()) } else { Err("INVALID_ARGUMENT") }
    }
}
