//! Read projections and pagination for the canonical database.

pub(crate) mod cursor;
pub mod fetch;
pub mod pagination;
pub(crate) mod stale;
pub mod summary;
pub mod text;

use transly_core::{
    Document, DocumentSummary, Id, Job, JobSummary, SegmentPage, TextEntityKind, TextRange,
    Translation, WarningPage,
};

use crate::database::{Database, StoreError, SettingsRecord};

pub use pagination::{
    list_history_items, list_job_warnings, list_segments, list_text_blocks, HistoryItemPage,
    HistoryItemSummary, TextBlockPage, MAX_PAGE_ITEMS, PAGE_UTF8_BUDGET,
};
pub use stale::{execution_fingerprint, execution_parameters, glossary_fingerprint};
pub use summary::{document_summary, job_summary, TEXT_REF_THRESHOLD};
pub use text::{read_text_range, MAX_RANGE_BYTES, MIN_RANGE_BYTES};

impl Database {
    pub fn get_document(&self, document_id: &Id) -> Result<DocumentSummary, StoreError> {
        let document_id = document_id.clone();
        self.read(move |connection| summary::document_summary(connection, &document_id))
    }

    pub fn get_document_entity(&self, document_id: &Id) -> Result<Document, StoreError> {
        let document_id = document_id.clone();
        self.read(move |connection| {
            fetch::document(connection, &document_id)?.ok_or(StoreError::NotFound("document"))
        })
    }

    pub fn get_job(&self, job_id: &Id) -> Result<JobSummary, StoreError> {
        let job_id = job_id.clone();
        self.read(move |connection| summary::job_summary(connection, &job_id))
    }

    pub fn get_job_entity(&self, job_id: &Id) -> Result<Job, StoreError> {
        let job_id = job_id.clone();
        self.read(move |connection| {
            fetch::job(connection, &job_id)?.ok_or(StoreError::NotFound("job"))
        })
    }

    pub fn get_translation(&self, translation_id: &Id) -> Result<Translation, StoreError> {
        let translation_id = translation_id.clone();
        self.read(move |connection| {
            fetch::translation(connection, &translation_id)?
                .ok_or(StoreError::NotFound("translation"))
        })
    }

    pub fn get_asset(&self, asset_id: &Id) -> Result<transly_core::Asset, StoreError> {
        let asset_id = asset_id.clone();
        self.read(move |connection| {
            fetch::asset(connection, &asset_id)?.ok_or(StoreError::NotFound("asset"))
        })
    }

    /// The newest downloaded picture for one document, or `None` for an
    /// un-downloaded link or a local file that is served from its grant.
    pub fn video_asset_for_document(
        &self,
        document_id: &Id,
    ) -> Result<Option<transly_core::Asset>, StoreError> {
        let document_id = document_id.clone();
        self.read(move |connection| fetch::video_asset_for_document(connection, &document_id))
    }

    pub fn get_document_subtitle_cues(
        &self,
        document_id: &Id,
    ) -> Result<Vec<transly_core::SubtitleCue>, StoreError> {
        let document_id = document_id.clone();
        self.read(move |connection| fetch::subtitle_cues_for_document(connection, &document_id))
    }

    pub fn get_provider_profile(
        &self,
        profile_id: &Id,
    ) -> Result<transly_core::ProviderProfile, StoreError> {
        let profile_id = profile_id.clone();
        self.read(move |connection| {
            fetch::provider_profile(connection, &profile_id)?
                .ok_or(StoreError::NotFound("provider_profile"))
        })
    }

    pub fn get_segment(&self, segment_id: &Id) -> Result<transly_core::Segment, StoreError> {
        let segment_id = segment_id.clone();
        self.read(move |connection| {
            fetch::segment(connection, &segment_id)?.ok_or(StoreError::NotFound("segment"))
        })
    }

    pub fn list_segments(
        &self,
        document_id: &Id,
        cursor: Option<String>,
        limit: u32,
        document_revision: Option<u32>,
    ) -> Result<SegmentPage, StoreError> {
        let document_id = document_id.clone();
        self.read(move |connection| {
            pagination::list_segments(
                connection,
                &document_id,
                cursor.as_deref(),
                limit,
                document_revision,
            )
        })
    }

    pub fn list_text_blocks(
        &self,
        segment_id: &Id,
        cursor: Option<String>,
        limit: u32,
        document_revision: u32,
    ) -> Result<TextBlockPage, StoreError> {
        let segment_id = segment_id.clone();
        self.read(move |connection| {
            pagination::list_text_blocks(
                connection,
                &segment_id,
                cursor.as_deref(),
                limit,
                document_revision,
            )
        })
    }

    pub fn list_job_warnings(
        &self,
        job_id: &Id,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<WarningPage, StoreError> {
        let job_id = job_id.clone();
        self.read(move |connection| {
            pagination::list_job_warnings(connection, &job_id, cursor.as_deref(), limit)
        })
    }

    pub fn list_history_items(
        &self,
        history_id: &Id,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HistoryItemPage, StoreError> {
        let history_id = history_id.clone();
        self.read(move |connection| {
            pagination::list_history_items(connection, &history_id, cursor.as_deref(), limit)
        })
    }

    pub fn read_text_range(
        &self,
        entity_kind: TextEntityKind,
        entity_id: &Id,
        field: &str,
        version: u32,
        offset: u32,
        max_bytes: usize,
    ) -> Result<TextRange, StoreError> {
        let entity_id = entity_id.clone();
        let field = field.to_owned();
        self.read(move |connection| {
            text::read_text_range(
                connection,
                entity_kind,
                &entity_id,
                &field,
                version,
                offset,
                max_bytes,
            )
        })
    }

    pub fn get_settings(&self) -> Result<Option<SettingsRecord>, StoreError> {
        self.read(fetch::settings)
    }

    pub fn glossary_fingerprint(
        &self,
        source_lang: &transly_core::Lang,
        target_lang: &transly_core::Lang,
    ) -> Result<transly_core::Digest, StoreError> {
        let source_lang = source_lang.clone();
        let target_lang = target_lang.clone();
        self.read(move |connection| {
            stale::glossary_fingerprint(connection, &source_lang, &target_lang)
        })
    }

    pub fn glossary_terms(
        &self,
        source_lang: &transly_core::Lang,
        target_lang: &transly_core::Lang,
        enabled_only: bool,
    ) -> Result<Vec<transly_core::GlossaryTerm>, StoreError> {
        let source_lang = source_lang.clone();
        let target_lang = target_lang.clone();
        self.read(move |connection| {
            fetch::glossary_terms(connection, &source_lang, &target_lang, enabled_only)
        })
    }
}
