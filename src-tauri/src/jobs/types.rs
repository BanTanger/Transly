//! Command argument and result shapes owned by T10.
//!
//! These are boundary DTOs, not business entities: every field maps onto a
//! frozen core contract or a documented projection. `options` is a partial view
//! resolved once into `JobOptions`; it never becomes a second configuration
//! source.

use serde::{Deserialize, Serialize};
use transly_core::{
    AssetKind, Digest, DocumentSummary, Id, InputRef, JobSummary, Lang, OutputFormat,
    Pipeline, Quality, SegmentPage, SegmentSummary, SelectedTranslationSummary, TextEntityKind,
    TextRange, Time,
};

/// Partial options accepted by create/retranslate/export. Missing fields are
/// resolved from `Settings` (quality/target/provider) or the shipped defaults.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionsArgs {
    #[serde(default)]
    pub quality: Option<Quality>,
    #[serde(default)]
    pub target_lang: Option<Lang>,
    #[serde(default)]
    pub provider_profile_id: Option<Id>,
    #[serde(default)]
    pub output_format: Option<OutputFormat>,
    #[serde(default)]
    pub bilingual: Option<bool>,
    #[serde(default)]
    pub polish: Option<bool>,
    #[serde(default)]
    pub allow_stale_user: Option<bool>,
    #[serde(default)]
    pub rerun_nonce: Option<String>,
    #[serde(default)]
    pub selected_segment_ids: Option<Vec<Id>>,
    #[serde(default)]
    pub keyword_rules_version: Option<transly_core::Label>,
    #[serde(default)]
    pub pipeline_schema_version: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTextJobArgs {
    pub client_request_id: Id,
    pub text: String,
    pub source_lang: Lang,
    #[serde(default)]
    pub options: OptionsArgs,
}

/// Create a PDF Job from a granted source path. The path is the file the native
/// picker or drop target already produced; the desktop shell routes it through a
/// file grant, the developer driver passes the fixture path directly. The Job
/// starts at `render_pages`, so no translation provider is resolved.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePdfJobArgs {
    pub client_request_id: Id,
    pub pdf_path: String,
    pub source_lang: Lang,
    #[serde(default)]
    pub target_lang: Option<Lang>,
    #[serde(default)]
    pub options: OptionsArgs,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSubtitleJobArgs {
    pub client_request_id: Id,
    pub srt_path: String,
    pub source_lang: Lang,
    #[serde(default)]
    pub target_lang: Option<Lang>,
    #[serde(default)]
    pub options: OptionsArgs,
}

/// Create an image/comic page Job from one picked image file or a direct image URL.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateImageJobArgs {
    pub client_request_id: Id,
    pub image_path: String,
    pub source_lang: Lang,
    #[serde(default)]
    pub target_lang: Option<Lang>,
    #[serde(default)]
    pub options: OptionsArgs,
}

/// Create an audio-file Job. The chosen media is copied into the persistent
/// Asset store so the ASR stages read a store-owned path, never a WebView path.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAudioJobArgs {
    pub client_request_id: Id,
    pub audio_path: String,
    pub source_lang: Lang,
    #[serde(default)]
    pub target_lang: Option<Lang>,
    #[serde(default)]
    pub options: OptionsArgs,
}

/// Create a web-link Job from one pasted URL.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWebJobArgs {
    pub client_request_id: Id,
    pub url: String,
    #[serde(default)]
    pub source_lang: Option<Lang>,
    #[serde(default)]
    pub options: OptionsArgs,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateJobArgs {
    pub client_request_id: Id,
    #[serde(default)]
    pub document_id: Option<Id>,
    #[serde(default)]
    pub source_lang: Option<Lang>,
    pub pipeline: Pipeline,
    pub input_ref: InputRef,
    #[serde(default)]
    pub options: OptionsArgs,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobIdArgs {
    pub job_id: Id,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListJobsArgs {
    #[serde(default)]
    pub document_id: Option<Id>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListSegmentsArgs {
    pub document_id: Id,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub document_revision: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListTextBlocksArgs {
    pub segment_id: Id,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: u32,
    pub document_revision: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadTextRangeArgs {
    pub entity_kind: TextEntityKind,
    pub entity_id: Id,
    pub field: String,
    pub version: u32,
    pub offset: u32,
    pub max_bytes: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditSourceArgs {
    pub segment_id: Id,
    pub source_text: String,
    pub expected_source_revision: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitManualArgs {
    pub segment_id: Id,
    pub text: String,
    pub expected_source_revision: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReorderArgs {
    pub document_id: Id,
    pub ordered_segment_ids: Vec<Id>,
    pub expected_document_revision: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectTranslationArgs {
    pub segment_id: Id,
    pub translation_id: Id,
    pub expected_source_revision: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetranslateArgs {
    pub document_id: Id,
    #[serde(default)]
    pub options: OptionsArgs,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportDocumentArgs {
    pub document_id: Id,
    #[serde(default)]
    pub output_format: Option<OutputFormat>,
}

fn default_limit() -> u32 {
    50
}

/// `list_jobs` page. Jobs are ordered by `updated_at DESC, id`; the cursor is an
/// opaque base64url position bound to the same filter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobListPage {
    #[serde(default)]
    pub items: Vec<JobSummary>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// Projection of one export/derived Asset. No filesystem path leaves this type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetSummary {
    pub id: Id,
    pub kind: AssetKind,
    pub mime_type: String,
    pub byte_size: u64,
    pub sha256: Option<Digest>,
    pub document_id: Option<Id>,
    pub job_id: Option<Id>,
    pub created_at: Time,
}

/// Result aliases keep the command table readable.
pub type CreateTextJobResult = JobSummary;
pub type GetJobResult = JobSummary;
pub type CancelJobResult = JobSummary;
pub type ResumeJobResult = JobSummary;
pub type ListSegmentsResult = SegmentPage;
pub type ReadTextRangeResult = TextRange;
pub type EditSourceResult = SegmentSummary;
pub type SubmitManualResult = SelectedTranslationSummary;
pub type ReorderResult = DocumentSummary;
pub type SelectTranslationResult = SelectedTranslationSummary;
 pub type RetranslateResult = JobSummary;
pub type ExportDocumentResult = JobSummary;
