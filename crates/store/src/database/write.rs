//! Typed writer transactions. One dedicated thread owns the only writable
//! connection. Each mutation runs inside its own `BEGIN IMMEDIATE` transaction
//! and re-validates the frozen core types before SQL; cross-entity references
//! are checked in the same transaction.
//!
//! Structural inserts (Segments and TextBlocks) update `Document.revision` at
//! most once per transaction: the first insert bumps the row, later inserts in
//! the same transaction only keep the newest `updated_at`. The bump therefore
//! already happened when the rest of the transaction reads the revision, and
//! writers never pay one `UPDATE` per row.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use transly_core::{
    Asset, Digest, Document, GlossaryTerm, HistoryEntry, Id, Job, JobState, ProviderProfile,
    Retention, Segment, SelectedTranslationSummary, Settings, SubtitleCue, SubtitleCueSegment,
    TextBlock, Time, Translation, Validate,
};

use crate::model_license::{LicenseDeclaration, ModelLicenseAcceptance};

use super::rows::{
    row_to_asset, row_to_document, row_to_glossary_term, row_to_history_entry, row_to_job,
    row_to_provider_profile, row_to_segment, row_to_subtitle_cue, row_to_subtitle_cue_segment,
    row_to_text_block, row_to_translation, ASSET_COLUMNS, DOCUMENT_COLUMNS, GLOSSARY_TERM_COLUMNS,
    HISTORY_ENTRY_COLUMNS, JOB_COLUMNS, PROVIDER_PROFILE_COLUMNS, SEGMENT_COLUMNS,
    SUBTITLE_CUE_COLUMNS, SUBTITLE_CUE_SEGMENT_COLUMNS, TEXT_BLOCK_COLUMNS, TRANSLATION_COLUMNS,
};
use super::{Database, StoreError};
use crate::queries::summary::selected_translation_summary;
use crate::queries::PAGE_UTF8_BUDGET;

type RowParser<T> = for<'r, 'a> fn(&'r Row<'a>) -> Result<T, StoreError>;

/// A single TextBlock metadata item may not serialise to 64 KiB or more; one
/// oversized object would make even a one-item page exceed the 768 KiB budget.
const METADATA_ITEM_BUDGET: usize = 64 * 1024;

/// Room around one item for `{segment_id,document_revision,items,next_cursor}`,
/// matching the reader's page wrapper reservation. A block that cannot fit one
/// encoded page is rejected at the entry instead of becoming unreadable through
/// `list_text_blocks`.
const PAGE_WRAPPER_RESERVE: usize = 8 * 1024;

fn invalid(entity: &'static str, code: &'static str) -> StoreError {
    StoreError::InvalidEntity { entity, code }
}

/// Enforce the per-item encoded budget, not the raw string length: JSON would
/// escape control characters into six bytes each and blow past the page budget.
fn check_metadata_budget<T: serde::Serialize>(value: &T) -> Result<(), StoreError> {
    if serde_json::to_vec(value)?.len() >= METADATA_ITEM_BUDGET {
        return Err(invalid("text_block", "INVALID_ARGUMENT"));
    }
    Ok(())
}

/// A single block must fit one encoded page even when every item is legal on
/// its own; 64 maximum-length links can otherwise sum past 768 KiB.
fn check_block_page_budget(block: &TextBlock) -> Result<(), StoreError> {
    if serde_json::to_vec(block)?.len() + PAGE_WRAPPER_RESERVE > PAGE_UTF8_BUDGET {
        return Err(invalid("text_block", "INVALID_ARGUMENT"));
    }
    Ok(())
}

fn validate(entity: &impl Validate, name: &'static str) -> Result<(), StoreError> {
    entity.validate().map_err(|code| invalid(name, code))
}

fn to_i64(value: u64, field: &'static str) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::InvalidArgument(field))
}

/// The bare 64-hex form; the persisted column is named `license_text_sha256`
/// and matches the catalog manifest's `text_sha256` without the `sha256:` tag.
fn digest_hex(digest: &Digest) -> &str {
    digest
        .as_str()
        .strip_prefix("sha256:")
        .unwrap_or(digest.as_str())
}

pub(super) fn read_license_acceptance(
    connection: &Connection,
    catalog_id: &str,
    license_text_sha256: &Digest,
) -> Result<Option<ModelLicenseAcceptance>, StoreError> {
    let row = connection
        .query_row(
            "SELECT catalog_id, license_text_sha256, declaration, accepted_at
             FROM model_license_acceptance
             WHERE catalog_id = ?1 AND license_text_sha256 = ?2",
            params![catalog_id, digest_hex(license_text_sha256)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((catalog_id, text_sha256, declaration, accepted_at)) = row else {
        return Ok(None);
    };
    Ok(Some(ModelLicenseAcceptance {
        catalog_id,
        license_text_sha256: Digest::of_hex(&text_sha256).map_err(StoreError::Corrupt)?,
        declaration: LicenseDeclaration::parse(&declaration)
            .ok_or_else(|| StoreError::Corrupt("license declaration".into()))?,
        accepted_at: Time::try_from(accepted_at).map_err(StoreError::Corrupt)?,
    }))
}

/// Advance one document revision once for a whole structural transaction.
/// `updated_at` only moves forward, so a batch keeps the newest change time.
fn bump_revision_row(
    transaction: &Transaction<'_>,
    document_id: &Id,
    updated_at: &Time,
) -> Result<(), StoreError> {
    let changed = transaction.execute(
        "UPDATE document
         SET revision = revision + 1,
             updated_at = CASE WHEN ?1 > updated_at THEN ?1 ELSE updated_at END
         WHERE id = ?2",
        params![updated_at.as_str(), document_id.as_str()],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound("document"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentRevision {
    pub document_revision: u32,
    pub source_revision: u32,
}

pub struct WriterTx<'a> {
    transaction: Transaction<'a>,
    /// Documents already advanced in this transaction, with the newest
    /// structural `updated_at`. One revision bump per document per transaction.
    bumped_documents: BTreeMap<String, Time>,
}

impl<'a> WriterTx<'a> {
    pub(crate) fn new(transaction: Transaction<'a>) -> Self {
        Self {
            transaction,
            bumped_documents: BTreeMap::new(),
        }
    }

    /// The live transaction. Modules that own a richer write flow (asset
    /// staging, pipeline dispatch) use this with their own typed queries but
    /// still share this single serialized writer.
    pub fn connection(&self) -> &Connection {
        &self.transaction
    }

    /// Finalise structural timestamp updates, then commit. Called by the writer
    /// thread after the task returns `Ok`; the task never commits on its own.
    pub fn commit(mut self) -> Result<(), StoreError> {
        self.finalize_bumped_documents()?;
        self.transaction.commit()?;
        Ok(())
    }

    fn mark_document_dirty(
        &mut self,
        document_id: &Id,
        updated_at: &Time,
    ) -> Result<(), StoreError> {
        if let Some(current) = self.bumped_documents.get_mut(document_id.as_str()) {
            if updated_at.as_str() > current.as_str() {
                *current = updated_at.clone();
            }
            return Ok(());
        }
        bump_revision_row(&self.transaction, document_id, updated_at)?;
        self.bumped_documents
            .insert(document_id.as_str().to_owned(), updated_at.clone());
        Ok(())
    }

    fn finalize_bumped_documents(&mut self) -> Result<(), StoreError> {
        let bumped = std::mem::take(&mut self.bumped_documents);
        for (document_id, updated_at) in bumped {
            let id = Id::try_from(document_id).map_err(StoreError::Corrupt)?;
            let changed = self.transaction.execute(
                "UPDATE document
                 SET updated_at = CASE WHEN ?1 > updated_at THEN ?1 ELSE updated_at END
                 WHERE id = ?2",
                params![updated_at.as_str(), id.as_str()],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("document"));
            }
        }
        Ok(())
    }

    fn query_optional<T>(
        &self,
        sql: &str,
        id: &str,
        parse: RowParser<T>,
    ) -> Result<Option<T>, StoreError> {
        let mut statement = self.transaction.prepare(sql)?;
        let mut rows = statement.query(params![id])?;
        match rows.next()? {
            Some(row) => Ok(Some(parse(row)?)),
            None => Ok(None),
        }
    }

    pub fn document(&self, id: &Id) -> Result<Option<Document>, StoreError> {
        self.query_optional(
            &format!("SELECT {DOCUMENT_COLUMNS} FROM document WHERE id = ?1"),
            id.as_str(),
            row_to_document,
        )
    }

    pub fn asset(&self, id: &Id) -> Result<Option<Asset>, StoreError> {
        self.query_optional(
            &format!("SELECT {ASSET_COLUMNS} FROM asset WHERE id = ?1"),
            id.as_str(),
            row_to_asset,
        )
    }

    pub fn provider_profile(&self, id: &Id) -> Result<Option<ProviderProfile>, StoreError> {
        self.query_optional(
            &format!("SELECT {PROVIDER_PROFILE_COLUMNS} FROM provider_profile WHERE id = ?1"),
            id.as_str(),
            row_to_provider_profile,
        )
    }

    pub fn segment(&self, id: &Id) -> Result<Option<Segment>, StoreError> {
        self.query_optional(
            &format!("SELECT {SEGMENT_COLUMNS} FROM segment WHERE id = ?1"),
            id.as_str(),
            row_to_segment,
        )
    }

    pub fn text_block(&self, id: &Id) -> Result<Option<TextBlock>, StoreError> {
        self.query_optional(
            &format!("SELECT {TEXT_BLOCK_COLUMNS} FROM text_block WHERE id = ?1"),
            id.as_str(),
            row_to_text_block,
        )
    }

    pub fn translation(&self, id: &Id) -> Result<Option<Translation>, StoreError> {
        self.query_optional(
            &format!("SELECT {TRANSLATION_COLUMNS} FROM translation WHERE id = ?1"),
            id.as_str(),
            row_to_translation,
        )
    }

    pub fn subtitle_cue(&self, id: &Id) -> Result<Option<SubtitleCue>, StoreError> {
        self.query_optional(
            &format!("SELECT {SUBTITLE_CUE_COLUMNS} FROM subtitle_cue WHERE id = ?1"),
            id.as_str(),
            row_to_subtitle_cue,
        )
    }

    pub fn subtitle_cue_segment(
        &self,
        cue_id: &Id,
        ordinal: u32,
    ) -> Result<Option<SubtitleCueSegment>, StoreError> {
        let mut statement = self.transaction.prepare(&format!(
            "SELECT {SUBTITLE_CUE_SEGMENT_COLUMNS} FROM subtitle_cue_segment \
             WHERE cue_id = ?1 AND ordinal = ?2"
        ))?;
        let mut rows = statement.query(params![cue_id.as_str(), i64::from(ordinal)])?;
        match rows.next()? {
            Some(row) => Ok(Some(row_to_subtitle_cue_segment(row)?)),
            None => Ok(None),
        }
    }

    pub fn job(&self, id: &Id) -> Result<Option<Job>, StoreError> {
        self.query_optional(
            &format!("SELECT {JOB_COLUMNS} FROM job WHERE id = ?1"),
            id.as_str(),
            row_to_job,
        )
    }

    pub fn job_by_client_request_id(&self, id: &Id) -> Result<Option<Job>, StoreError> {
        self.query_optional(
            &format!("SELECT {JOB_COLUMNS} FROM job WHERE client_request_id = ?1"),
            id.as_str(),
            row_to_job,
        )
    }

    pub fn job_by_idempotency_key(&self, key: &str) -> Result<Option<Job>, StoreError> {
        self.query_optional(
            &format!("SELECT {JOB_COLUMNS} FROM job WHERE idempotency_key = ?1"),
            key,
            row_to_job,
        )
    }

    pub fn glossary_term(&self, id: &Id) -> Result<Option<GlossaryTerm>, StoreError> {
        self.query_optional(
            &format!("SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term WHERE id = ?1"),
            id.as_str(),
            row_to_glossary_term,
        )
    }

    pub fn history_entry(&self, id: &Id) -> Result<Option<HistoryEntry>, StoreError> {
        self.query_optional(
            &format!("SELECT {HISTORY_ENTRY_COLUMNS} FROM history_entry WHERE id = ?1"),
            id.as_str(),
            row_to_history_entry,
        )
    }

    // -----------------------------------------------------------------------
    // Inserts
    // -----------------------------------------------------------------------

    pub fn insert_document(&self, document: &Document) -> Result<(), StoreError> {
        validate(document, "document")?;
        self.transaction.execute(
            "INSERT INTO document (
                id, kind, title, source_lang, target_lang, source_ref_json,
                source_fingerprint, revision, flags_json, metadata_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                document.id.as_str(),
                document.kind.as_str(),
                document.title.as_str(),
                document.source_lang.as_str(),
                document.target_lang.as_str(),
                serde_json::to_string(&document.source_ref)?,
                document.source_fingerprint.as_str(),
                i64::from(document.revision),
                serde_json::to_string(&document.flags)?,
                serde_json::to_string(&document.metadata)?,
                document.created_at.as_str(),
                document.updated_at.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn insert_asset(&self, asset: &Asset) -> Result<(), StoreError> {
        validate(asset, "asset")?;
        let document_id = asset.document_id.as_ref().map(Id::as_str);
        if let Some(parent_id) = &asset.parent_asset_id {
            let parent = self.asset(parent_id)?.ok_or(StoreError::NotFound("asset"))?;
            if parent.document_id.as_ref().map(Id::as_str) != document_id {
                return Err(invalid("asset", "INVALID_ARGUMENT"));
            }
        }
        if let Some(job_id) = &asset.job_id {
            let job_document = self
                .transaction
                .query_row(
                    "SELECT document_id FROM job WHERE id = ?1",
                    params![job_id.as_str()],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?;
            let Some(job_document) = job_document else {
                return Err(StoreError::NotFound("job"));
            };
            if job_document.as_deref() != document_id {
                return Err(invalid("asset", "INVALID_ARGUMENT"));
            }
        }
        self.transaction.execute(
            "INSERT INTO asset (
                id, document_id, job_id, parent_asset_id, kind, retention, relative_path,
                sha256, mime_type, byte_size, page_index, width_px, height_px, duration_ms,
                metadata_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                asset.id.as_str(),
                asset.document_id.as_ref().map(Id::as_str),
                asset.job_id.as_ref().map(Id::as_str),
                asset.parent_asset_id.as_ref().map(Id::as_str),
                asset.kind.as_str(),
                asset.retention.as_str(),
                asset.relative_path.as_str(),
                asset.sha256.as_ref().map(|digest| digest.as_str()),
                asset.mime_type.as_str(),
                to_i64(asset.byte_size, "asset.byte_size")?,
                asset.page_index.map(i64::from),
                asset.width_px.map(i64::from),
                asset.height_px.map(i64::from),
                asset.duration_ms.map(|value| to_i64(value, "asset.duration_ms")).transpose()?,
                serde_json::to_string(&asset.metadata)?,
                asset.created_at.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn insert_provider_profile(&self, profile: &ProviderProfile) -> Result<(), StoreError> {
        validate(profile, "provider_profile")?;
        if let Some(model_ref) = &profile.model_ref {
            let asset = self.asset(model_ref)?.ok_or(StoreError::NotFound("asset"))?;
            let verified = asset
                .metadata
                .model
                .as_ref()
                .map(|model| model.verified)
                .unwrap_or(false);
            if asset.kind != transly_core::AssetKind::Model || !verified {
                return Err(invalid("provider_profile", "INVALID_ARGUMENT"));
            }
        }
        self.transaction.execute(
            "INSERT INTO provider_profile (
                id, name, kind, revision, enabled, protocol, base_url, api_key_ref, auth_style,
                model_ref, models_json, capabilities_json, pricing_json, limits_json,
                defaults_json, transport_json, headers_json, runtime_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                profile.id.as_str(),
                profile.name.as_str(),
                profile.kind.as_str(),
                i64::from(profile.revision),
                if profile.enabled { 1i64 } else { 0i64 },
                profile.protocol.as_str(),
                profile.base_url.as_deref(),
                profile.api_key_ref.as_deref(),
                profile.auth_style.as_str(),
                profile.model_ref.as_ref().map(Id::as_str),
                serde_json::to_string(&profile.models)?,
                serde_json::to_string(&profile.capabilities)?,
                serde_json::to_string(&profile.pricing)?,
                serde_json::to_string(&profile.limits)?,
                serde_json::to_string(&profile.defaults)?,
                serde_json::to_string(&profile.transport)?,
                serde_json::to_string(&profile.headers)?,
                match &profile.runtime {
                    Some(runtime) => serde_json::to_string(runtime)?,
                    None => "null".to_owned(),
                },
                profile.created_at.as_str(),
                profile.updated_at.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn insert_segment(&mut self, segment: &Segment) -> Result<(), StoreError> {
        validate(segment, "segment")?;
        self.transaction.execute(
            "INSERT INTO segment (
                id, document_id, ordinal, kind, source_text, source_lang, source_revision,
                origin_key, translatable, flags_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                segment.id.as_str(),
                segment.document_id.as_str(),
                i64::from(segment.ordinal),
                segment.kind.as_str(),
                segment.source_text.as_str(),
                segment.source_lang.as_str(),
                i64::from(segment.source_revision),
                segment.origin_key.as_str(),
                if segment.translatable { 1i64 } else { 0i64 },
                serde_json::to_string(&segment.flags)?,
                segment.created_at.as_str(),
                segment.updated_at.as_str(),
            ],
        )?;
        self.mark_document_dirty(&segment.document_id, &segment.updated_at)?;
        Ok(())
    }

    pub fn insert_text_block(&mut self, block: &TextBlock) -> Result<(), StoreError> {
        validate(block, "text_block")?;
        let segment = self
            .segment(&block.segment_id)?
            .ok_or(StoreError::NotFound("segment"))?;
        let scalar_count = segment.source_text.chars().count();
        if usize::try_from(block.source_end).unwrap_or(usize::MAX) > scalar_count {
            return Err(invalid("text_block", "INVALID_ARGUMENT"));
        }
        if let Some(asset_id) = &block.asset_id {
            let asset = self.asset(asset_id)?.ok_or(StoreError::NotFound("asset"))?;
            if asset.document_id.as_ref() != Some(&segment.document_id) {
                return Err(invalid("text_block", "INVALID_ARGUMENT"));
            }
            if let (Some(block_page), Some(asset_page)) = (block.page_index, asset.page_index) {
                if block_page != asset_page {
                    return Err(invalid("text_block", "INVALID_ARGUMENT"));
                }
            }
        }
        if let Some(mask_id) = &block.style.mask_asset_id {
            let mask = self.asset(mask_id)?.ok_or(StoreError::NotFound("asset"))?;
            if mask.document_id.as_ref() != Some(&segment.document_id) {
                return Err(invalid("text_block", "INVALID_ARGUMENT"));
            }
        }
        for link in &block.structure.links {
            if link.range.start() < block.source_start || link.range.end() > block.source_end {
                return Err(invalid("text_block", "INVALID_ARGUMENT"));
            }
        }
        check_metadata_budget(&block.container_path)?;
        check_metadata_budget(&block.bbox)?;
        check_metadata_budget(&block.polygon)?;
        check_metadata_budget(&block.style.font_family)?;
        check_metadata_budget(&block.style.foreground)?;
        check_metadata_budget(&block.style.background)?;
        check_metadata_budget(&block.style.stroke_color)?;
        check_metadata_budget(&block.style.bubble_polygon)?;
        for link in &block.structure.links {
            check_metadata_budget(link)?;
        }
        check_metadata_budget(&block.structure.alt)?;
        check_metadata_budget(&block.structure.title)?;
        check_block_page_budget(block)?;
        let mut statement = self.transaction.prepare(
            "SELECT ordinal, source_start, source_end FROM text_block WHERE segment_id = ?1",
        )?;
        let mut rows = statement.query(params![block.segment_id.as_str()])?;
        while let Some(row) = rows.next()? {
            let ordinal: i64 = row.get(0)?;
            let start: i64 = row.get(1)?;
            let end: i64 = row.get(2)?;
            let overlaps =
                i64::from(block.source_start) < end && start < i64::from(block.source_end);
            if overlaps {
                return Err(invalid("text_block", "INVALID_ARGUMENT"));
            }
            if ordinal < i64::from(block.ordinal)
                && end > i64::from(block.source_start)
            {
                return Err(invalid("text_block", "INVALID_ARGUMENT"));
            }
            if ordinal > i64::from(block.ordinal) && start < i64::from(block.source_end) {
                return Err(invalid("text_block", "INVALID_ARGUMENT"));
            }
        }
        drop(rows);
        drop(statement);
        self.transaction.execute(
            "INSERT INTO text_block (
                id, segment_id, asset_id, page_index, ordinal, container_path_json,
                source_start, source_end, bbox_json, polygon_json, writing_mode, order_source,
                confidence, style_json, structure_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                block.id.as_str(),
                block.segment_id.as_str(),
                block.asset_id.as_ref().map(Id::as_str),
                block.page_index.map(i64::from),
                i64::from(block.ordinal),
                serde_json::to_string(&block.container_path)?,
                i64::from(block.source_start),
                i64::from(block.source_end),
                match &block.bbox {
                    Some(bbox) => Some(serde_json::to_string(bbox)?),
                    None => None,
                },
                match &block.polygon {
                    Some(polygon) => Some(serde_json::to_string(polygon)?),
                    None => None,
                },
                block.writing_mode.as_str(),
                block.order_source.as_str(),
                block.confidence,
                serde_json::to_string(&block.style)?,
                serde_json::to_string(&block.structure)?,
            ],
        )?;
        self.mark_document_dirty(&segment.document_id, &segment.updated_at)?;
        Ok(())
    }

    pub fn insert_translation(&self, translation: &Translation) -> Result<(), StoreError> {
        validate(translation, "translation")?;
        let segment = self
            .segment(&translation.segment_id)?
            .ok_or(StoreError::NotFound("segment"))?;
        let document = self
            .document(&segment.document_id)?
            .ok_or(StoreError::NotFound("document"))?;
        if translation.target_lang != document.target_lang {
            return Err(invalid("translation", "INVALID_ARGUMENT"));
        }
        if let Some(job_id) = &translation.job_id {
            let job = self.job(job_id)?.ok_or(StoreError::NotFound("job"))?;
            if job.document_id.as_ref() != Some(&segment.document_id) {
                return Err(invalid("translation", "INVALID_ARGUMENT"));
            }
        }
        if let Some(profile_id) = &translation.provider_profile_id {
            self.provider_profile(profile_id)?
                .ok_or(StoreError::NotFound("provider_profile"))?;
        }
        if translation.is_selected {
            let selected: i64 = self.transaction.query_row(
                "SELECT COUNT(*) FROM translation
                 WHERE segment_id = ?1 AND target_lang = ?2 AND is_selected = 1",
                params![
                    translation.segment_id.as_str(),
                    translation.target_lang.as_str()
                ],
                |row| row.get(0),
            )?;
            if selected > 0 {
                return Err(StoreError::RevisionConflict);
            }
        }
        self.transaction.execute(
            "INSERT INTO translation (
                id, segment_id, target_lang, version, text, origin, quality,
                provider_profile_id, provider_profile_revision, job_id, source_revision,
                input_fingerprint, execution_fingerprint, glossary_fingerprint, context_json,
                provenance_json, qa_json, is_selected, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                translation.id.as_str(),
                translation.segment_id.as_str(),
                translation.target_lang.as_str(),
                i64::from(translation.version),
                translation.text.as_str(),
                translation.origin.as_str(),
                translation.quality.as_str(),
                translation.provider_profile_id.as_ref().map(Id::as_str),
                translation.provider_profile_revision.map(i64::from),
                translation.job_id.as_ref().map(Id::as_str),
                i64::from(translation.source_revision),
                translation.input_fingerprint.as_str(),
                translation.execution_fingerprint.as_str(),
                translation.glossary_fingerprint.as_str(),
                serde_json::to_string(&translation.context)?,
                serde_json::to_string(&translation.provenance)?,
                serde_json::to_string(&translation.qa)?,
                if translation.is_selected { 1i64 } else { 0i64 },
                translation.created_at.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn insert_subtitle_cue(&self, cue: &SubtitleCue) -> Result<(), StoreError> {
        validate(cue, "subtitle_cue")?;
        self.transaction.execute(
            "INSERT INTO subtitle_cue (
                id, document_id, track_key, role, source, ordinal, start_ms, end_ms,
                lines_json, speaker, alignment, fingerprint, settings_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                cue.id.as_str(),
                cue.document_id.as_str(),
                cue.track_key.as_str(),
                cue.role.as_str(),
                cue.source.map(|source| source.as_str()),
                i64::from(cue.ordinal),
                to_i64(cue.start_ms, "subtitle_cue.start_ms")?,
                to_i64(cue.end_ms, "subtitle_cue.end_ms")?,
                serde_json::to_string(&cue.lines)?,
                cue.speaker.as_deref(),
                cue.alignment.as_str(),
                cue.fingerprint.as_str(),
                serde_json::to_string(&cue.settings)?,
            ],
        )?;
        Ok(())
    }

    pub fn insert_subtitle_cue_segment(
        &self,
        mapping: &SubtitleCueSegment,
    ) -> Result<(), StoreError> {
        validate(mapping, "subtitle_cue_segment")?;
        let cue = self
            .subtitle_cue(&mapping.cue_id)?
            .ok_or(StoreError::NotFound("subtitle_cue"))?;
        let segment = self
            .segment(&mapping.segment_id)?
            .ok_or(StoreError::NotFound("segment"))?;
        if cue.document_id != segment.document_id {
            return Err(invalid("subtitle_cue_segment", "INVALID_ARGUMENT"));
        }
        let scalar_count = segment.source_text.chars().count();
        if usize::try_from(mapping.source_end).unwrap_or(usize::MAX) > scalar_count {
            return Err(invalid("subtitle_cue_segment", "INVALID_ARGUMENT"));
        }
        let translation = match &mapping.translation_id {
            Some(translation_id) => {
                let translation = self
                    .translation(translation_id)?
                    .ok_or(StoreError::NotFound("translation"))?;
                if translation.segment_id != mapping.segment_id {
                    return Err(invalid("subtitle_cue_segment", "INVALID_ARGUMENT"));
                }
                Some(translation)
            }
            None => None,
        };
        if let (Some(target_end), Some(translation)) = (mapping.target_end, &translation) {
            if usize::try_from(target_end).unwrap_or(usize::MAX)
                > translation.text.chars().count()
            {
                return Err(invalid("subtitle_cue_segment", "INVALID_ARGUMENT"));
            }
        }
        self.transaction.execute(
            "INSERT INTO subtitle_cue_segment (
                cue_id, segment_id, ordinal, translation_id, source_start, source_end,
                target_start, target_end
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                mapping.cue_id.as_str(),
                mapping.segment_id.as_str(),
                i64::from(mapping.ordinal),
                mapping.translation_id.as_ref().map(Id::as_str),
                i64::from(mapping.source_start),
                i64::from(mapping.source_end),
                mapping.target_start.map(i64::from),
                mapping.target_end.map(i64::from),
            ],
        )?;
        Ok(())
    }

    pub fn insert_job(&self, job: &Job) -> Result<(), StoreError> {
        validate(job, "job")?;
        if let Some(document_id) = &job.document_id {
            self.document(document_id)?
                .ok_or(StoreError::NotFound("document"))?;
        }
        if let Some(profile_id) = &job.provider_profile_id {
            self.provider_profile(profile_id)?
                .ok_or(StoreError::NotFound("provider_profile"))?;
        }
        self.transaction.execute(
            "INSERT INTO job (
                id, document_id, pipeline, state, stage, attempt, generation,
                client_request_id, idempotency_key, input_fingerprint, options_fingerprint,
                provider_profile_id, provider_profile_revision, execution_fingerprint,
                execution_json, options_json, checkpoint_json, progress_json, warnings_json,
                error_json, cancel_requested, terminal_outcome, event_seq, created_at,
                updated_at, finished_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
            params![
                job.id.as_str(),
                job.document_id.as_ref().map(Id::as_str),
                job.pipeline.as_str(),
                job.state.as_str(),
                job.stage.as_str(),
                i64::from(job.attempt),
                i64::from(job.generation),
                job.client_request_id.as_str(),
                job.idempotency_key.as_str(),
                job.input_fingerprint.as_str(),
                job.options_fingerprint.as_str(),
                job.provider_profile_id.as_ref().map(Id::as_str),
                job.provider_profile_revision.map(i64::from),
                job.execution_fingerprint.as_str(),
                serde_json::to_string(&job.execution)?,
                serde_json::to_string(&job.options)?,
                serde_json::to_string(&job.checkpoint)?,
                serde_json::to_string(&job.progress)?,
                serde_json::to_string(&job.warnings)?,
                match &job.error {
                    Some(error) => Some(serde_json::to_string(error)?),
                    None => None,
                },
                if job.cancel_requested { 1i64 } else { 0i64 },
                job.terminal_outcome.map(|outcome| outcome.as_str()),
                to_i64(job.event_seq, "job.event_seq")?,
                job.created_at.as_str(),
                job.updated_at.as_str(),
                match &job.finished_at {
                    Some(time) => Some(time.as_str()),
                    None => None,
                },
            ],
        )?;
        Ok(())
    }

    pub fn insert_glossary_term(&self, term: &GlossaryTerm) -> Result<(), StoreError> {
        validate(term, "glossary_term")?;
        self.transaction.execute(
            "INSERT INTO glossary_term (
                id, source_lang, target_lang, source, target, match_mode,
                case_sensitive, note, enabled, revision, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                term.id.as_str(),
                term.source_lang.as_str(),
                term.target_lang.as_str(),
                term.source.as_str(),
                term.target.as_str(),
                term.match_mode.as_str(),
                if term.case_sensitive { 1i64 } else { 0i64 },
                term.note.as_str(),
                if term.enabled { 1i64 } else { 0i64 },
                i64::from(term.revision),
                term.updated_at.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn insert_history_entry(&self, entry: &HistoryEntry) -> Result<(), StoreError> {
        validate(entry, "history_entry")?;
        if let Some(document_id) = &entry.document_id {
            self.document(document_id)?
                .ok_or(StoreError::NotFound("document"))?;
        }
        self.transaction.execute(
            "INSERT INTO history_entry (
                id, document_id, kind, title, snapshot_json, snapshot_hash, saved_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.id.as_str(),
                entry.document_id.as_ref().map(Id::as_str),
                entry.kind.as_str(),
                entry.title.as_str(),
                serde_json::to_string(&entry.snapshot)?,
                entry.snapshot_hash.as_str(),
                entry.saved_at.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn write_settings(
        &self,
        revision: u32,
        default_provider_profile_id: Option<&Id>,
        settings: &Settings,
        updated_at: &Time,
    ) -> Result<(), StoreError> {
        validate(settings, "settings")?;
        if revision < 1 {
            return Err(invalid("settings", "INVALID_ARGUMENT"));
        }
        if let Some(profile_id) = default_provider_profile_id {
            self.provider_profile(profile_id)?
                .ok_or(StoreError::NotFound("provider_profile"))?;
        }
        // Every quality override must name an existing enabled Profile. The
        // same Profile may serve several qualities.
        for profile_id in [
            settings.quality_overrides.fast.as_ref(),
            settings.quality_overrides.standard.as_ref(),
            settings.quality_overrides.refined.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let profile = self
                .provider_profile(profile_id)?
                .ok_or(StoreError::NotFound("provider_profile"))?;
            if !profile.enabled {
                return Err(invalid("settings", "INVALID_ARGUMENT"));
            }
        }
        // Compare-and-swap: the caller must supply exactly current + 1, and the
        // first write is revision 1. A writer that read an older revision gets
        // REVISION_CONFLICT instead of silently rolling the row back.
        let current: Option<i64> = self
            .transaction
            .query_row("SELECT revision FROM settings WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        let expected = current.map(|value| value + 1).unwrap_or(1);
        if i64::from(revision) != expected {
            return Err(StoreError::RevisionConflict);
        }
        self.transaction.execute(
            "INSERT INTO settings (id, revision, default_provider_profile_id, value_json, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                revision = excluded.revision,
                default_provider_profile_id = excluded.default_provider_profile_id,
                value_json = excluded.value_json,
                updated_at = excluded.updated_at",
            params![
                i64::from(revision),
                default_provider_profile_id.map(Id::as_str),
                serde_json::to_string(settings)?,
                updated_at.as_str(),
            ],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Model license acceptances
    // -----------------------------------------------------------------------

    /// Records an acceptance bound to the exact license text digest.
    ///
    /// Every older acceptance for the same catalog entry is deleted in the same
    /// transaction: a license text change therefore invalidates the previous
    /// declaration, and reintroducing the old text cannot resurrect it.
    pub fn record_license_acceptance(
        &self,
        acceptance: &ModelLicenseAcceptance,
    ) -> Result<(), StoreError> {
        acceptance
            .validate()
            .map_err(StoreError::InvalidArgument)?;
        self.transaction.execute(
            "DELETE FROM model_license_acceptance WHERE catalog_id = ?1",
            params![acceptance.catalog_id.as_str()],
        )?;
        self.transaction.execute(
            "INSERT INTO model_license_acceptance
                (catalog_id, license_text_sha256, declaration, accepted_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                acceptance.catalog_id.as_str(),
                digest_hex(&acceptance.license_text_sha256),
                acceptance.declaration.as_str(),
                acceptance.accepted_at.as_str(),
            ],
        )?;
        Ok(())
    }

    /// The acceptance for exactly this license text, if the user ever accepted
    /// that text. A changed digest returns `None` by construction.
    pub fn license_acceptance(
        &self,
        catalog_id: &str,
        license_text_sha256: &Digest,
    ) -> Result<Option<ModelLicenseAcceptance>, StoreError> {
        read_license_acceptance(&self.transaction, catalog_id, license_text_sha256)
    }

    // -----------------------------------------------------------------------
    // Revisions, ordering and selection
    // -----------------------------------------------------------------------

    /// Persist the document-level keyword flags produced by screening. The
    /// structural insert in the same transaction already advanced the revision;
    /// this only rewrites `flags_json` and the timestamp.
    pub fn set_document_flags(
        &mut self,
        document_id: &Id,
        flags_json: &str,
        updated_at: &Time,
    ) -> Result<(), StoreError> {
        self.transaction.execute(
            "UPDATE document
             SET flags_json = ?1,
                 updated_at = CASE WHEN ?2 > updated_at THEN ?2 ELSE updated_at END
             WHERE id = ?3",
            params![flags_json, updated_at.as_str(), document_id.as_str()],
        )?;
        self.mark_document_dirty(document_id, updated_at)
    }

    pub fn bump_document_revision(
        &mut self,
        document_id: &Id,
        expected_revision: u32,
        updated_at: &Time,
    ) -> Result<u32, StoreError> {
        if self.bumped_documents.contains_key(document_id.as_str()) {
            // Structural inserts already advanced this document once in this
            // transaction. The compare-and-swap still has to match; a match
            // means the caller observed that bump, so no second increment.
            let document = self
                .document(document_id)?
                .ok_or(StoreError::NotFound("document"))?;
            if document.revision != expected_revision {
                return Err(StoreError::RevisionConflict);
            }
            if let Some(pending) = self.bumped_documents.get_mut(document_id.as_str()) {
                if updated_at.as_str() > pending.as_str() {
                    *pending = updated_at.clone();
                }
            }
            return Ok(document.revision);
        }
        let changed = self.transaction.execute(
            "UPDATE document
             SET revision = revision + 1,
                 updated_at = CASE WHEN ?1 > updated_at THEN ?1 ELSE updated_at END
             WHERE id = ?2 AND revision = ?3",
            params![
                updated_at.as_str(),
                document_id.as_str(),
                i64::from(expected_revision)
            ],
        )?;
        if changed == 0 {
            return match self.document(document_id)? {
                Some(_) => Err(StoreError::RevisionConflict),
                None => Err(StoreError::NotFound("document")),
            };
        }
        let revision: i64 = self.transaction.query_row(
            "SELECT revision FROM document WHERE id = ?1",
            params![document_id.as_str()],
            |row| row.get(0),
        )?;
        let revision =
            u32::try_from(revision).map_err(|_| StoreError::Corrupt("document.revision".into()))?;
        // Explicit bumps are structural too: a later insert in this transaction
        // must not advance the same document a second time.
        self.bumped_documents
            .insert(document_id.as_str().to_owned(), updated_at.clone());
        Ok(revision)
    }

    pub fn replace_segment_source(
        &mut self,
        document_id: &Id,
        segment_id: &Id,
        expected_document_revision: u32,
        expected_source_revision: u32,
        source_text: &str,
        updated_at: &Time,
    ) -> Result<SegmentRevision, StoreError> {
        let document = self
            .document(document_id)?
            .ok_or(StoreError::NotFound("document"))?;
        if document.revision != expected_document_revision {
            return Err(StoreError::RevisionConflict);
        }
        let current: Option<i64> = self
            .transaction
            .query_row(
                "SELECT source_revision FROM segment WHERE id = ?1 AND document_id = ?2",
                params![segment_id.as_str(), document_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Err(StoreError::NotFound("segment"));
        };
        if current != i64::from(expected_source_revision) {
            return Err(StoreError::RevisionConflict);
        }
        let changed = self.transaction.execute(
            "UPDATE segment
             SET source_text = ?1, source_revision = source_revision + 1, updated_at = ?2
             WHERE id = ?3 AND document_id = ?4 AND source_revision = ?5",
            params![
                source_text,
                updated_at.as_str(),
                segment_id.as_str(),
                document_id.as_str(),
                i64::from(expected_source_revision)
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::RevisionConflict);
        }
        let scalar_count = source_text.chars().count();
        let block_end: Option<i64> = self.transaction.query_row(
            "SELECT MAX(source_end) FROM text_block WHERE segment_id = ?1",
            params![segment_id.as_str()],
            |row| row.get(0),
        )?;
        if let Some(end) = block_end {
            if usize::try_from(end).unwrap_or(usize::MAX) > scalar_count {
                return Err(invalid("segment", "INVALID_ARGUMENT"));
            }
        }
        let document_revision = self.bump_document_revision(
            document_id,
            expected_document_revision,
            updated_at,
        )?;
        let source_revision: i64 = self.transaction.query_row(
            "SELECT source_revision FROM segment WHERE id = ?1",
            params![segment_id.as_str()],
            |row| row.get(0),
        )?;
        let source_revision = u32::try_from(source_revision)
            .map_err(|_| StoreError::Corrupt("segment.source_revision".into()))?;
        Ok(SegmentRevision {
            document_revision,
            source_revision,
        })
    }

    pub fn reorder_segments(
        &mut self,
        document_id: &Id,
        expected_revision: u32,
        ordered_segment_ids: &[Id],
        updated_at: &Time,
    ) -> Result<u32, StoreError> {
        let document = self
            .document(document_id)?
            .ok_or(StoreError::NotFound("document"))?;
        if document.revision != expected_revision {
            return Err(StoreError::RevisionConflict);
        }
        let mut statement = self.transaction.prepare(
            "SELECT id, ordinal FROM segment WHERE document_id = ?1 ORDER BY ordinal, id",
        )?;
        let mut rows = statement.query(params![document_id.as_str()])?;
        let mut current: Vec<(String, i64)> = Vec::new();
        while let Some(row) = rows.next()? {
            current.push((row.get(0)?, row.get(1)?));
        }
        drop(rows);
        drop(statement);
        if current.len() != ordered_segment_ids.len() {
            return Err(StoreError::RevisionConflict);
        }
        let desired: Vec<String> = ordered_segment_ids
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        let desired_set: std::collections::BTreeSet<&str> =
            desired.iter().map(String::as_str).collect();
        let current_set: std::collections::BTreeSet<&str> =
            current.iter().map(|(id, _)| id.as_str()).collect();
        if desired_set.len() != desired.len() || desired_set != current_set {
            return Err(StoreError::RevisionConflict);
        }
        let already_ordered = current
            .iter()
            .map(|(id, _)| id.as_str())
            .eq(desired.iter().map(String::as_str));
        if already_ordered {
            return Ok(document.revision);
        }
        let offset = i64::try_from(desired.len())
            .map_err(|_| StoreError::InvalidArgument("segment count"))?;
        self.transaction.execute(
            "UPDATE segment SET ordinal = ordinal + ?1 WHERE document_id = ?2",
            params![offset, document_id.as_str()],
        )?;
        for (index, segment_id) in desired.iter().enumerate() {
            let ordinal = i64::try_from(index)
                .map_err(|_| StoreError::InvalidArgument("segment index"))?;
            self.transaction.execute(
                "UPDATE segment SET ordinal = ?1, updated_at = ?2 WHERE id = ?3 AND document_id = ?4",
                params![
                    ordinal,
                    updated_at.as_str(),
                    segment_id.as_str(),
                    document_id.as_str()
                ],
            )?;
        }
        self.bump_document_revision(document_id, expected_revision, updated_at)
    }

    pub fn select_translation(
        &self,
        segment_id: &Id,
        translation_id: &Id,
        expected_source_revision: u32,
    ) -> Result<SelectedTranslationSummary, StoreError> {
        let segment = self
            .segment(segment_id)?
            .ok_or(StoreError::NotFound("segment"))?;
        if segment.source_revision != expected_source_revision {
            return Err(StoreError::RevisionConflict);
        }
        let document = self
            .document(&segment.document_id)?
            .ok_or(StoreError::NotFound("document"))?;
        let translation = self
            .translation(translation_id)?
            .ok_or(StoreError::NotFound("translation"))?;
        if &translation.segment_id != segment_id
            || translation.target_lang != document.target_lang
        {
            return Err(invalid("translation", "INVALID_ARGUMENT"));
        }
        self.transaction.execute(
            "UPDATE translation SET is_selected = 0
             WHERE segment_id = ?1 AND target_lang = ?2 AND id <> ?3",
            params![
                segment_id.as_str(),
                document.target_lang.as_str(),
                translation_id.as_str()
            ],
        )?;
        let changed = self.transaction.execute(
            "UPDATE translation SET is_selected = 1 WHERE id = ?1 AND segment_id = ?2",
            params![translation_id.as_str(), segment_id.as_str()],
        )?;
        if changed == 0 {
            return Err(StoreError::RevisionConflict);
        }
        selected_translation_summary(&translation)
    }

    pub fn update_job(&self, job: &Job, expected_generation: u32) -> Result<(), StoreError> {
        validate(job, "job")?;
        let current = self.job(&job.id)?.ok_or(StoreError::NotFound("job"))?;
        if job.event_seq < current.event_seq {
            return Err(StoreError::RevisionConflict);
        }
        // A command and a worker can both advance the same snapshot by one event.
        if job.generation == current.generation
            && ((current.cancel_requested && !job.cancel_requested)
                || (current.state.is_terminal() && job.state != JobState::Queued))
        {
            return Err(StoreError::RevisionConflict);
        }
        if job.warnings != current.warnings && job.event_seq == current.event_seq {
            // Warning cursors are bound to `event_seq`; changing the collection
            // without a strictly newer canonical sequence would strand them.
            return Err(StoreError::RevisionConflict);
        }
        let changed = self.transaction.execute(
            "UPDATE job SET
                document_id = ?1, pipeline = ?2, state = ?3, stage = ?4, attempt = ?5,
                generation = ?6, client_request_id = ?7, idempotency_key = ?8,
                input_fingerprint = ?9, options_fingerprint = ?10, provider_profile_id = ?11,
                provider_profile_revision = ?12, execution_fingerprint = ?13,
                execution_json = ?14, options_json = ?15, checkpoint_json = ?16,
                progress_json = ?17, warnings_json = ?18, error_json = ?19,
                cancel_requested = ?20, terminal_outcome = ?21, event_seq = ?22,
                created_at = ?23, updated_at = ?24, finished_at = ?25
             WHERE id = ?26 AND generation = ?27",
            params![
                job.document_id.as_ref().map(Id::as_str),
                job.pipeline.as_str(),
                job.state.as_str(),
                job.stage.as_str(),
                i64::from(job.attempt),
                i64::from(job.generation),
                job.client_request_id.as_str(),
                job.idempotency_key.as_str(),
                job.input_fingerprint.as_str(),
                job.options_fingerprint.as_str(),
                job.provider_profile_id.as_ref().map(Id::as_str),
                job.provider_profile_revision.map(i64::from),
                job.execution_fingerprint.as_str(),
                serde_json::to_string(&job.execution)?,
                serde_json::to_string(&job.options)?,
                serde_json::to_string(&job.checkpoint)?,
                serde_json::to_string(&job.progress)?,
                serde_json::to_string(&job.warnings)?,
                match &job.error {
                    Some(error) => Some(serde_json::to_string(error)?),
                    None => None,
                },
                if job.cancel_requested { 1i64 } else { 0i64 },
                job.terminal_outcome.map(|outcome| outcome.as_str()),
                to_i64(job.event_seq, "job.event_seq")?,
                job.created_at.as_str(),
                job.updated_at.as_str(),
                match &job.finished_at {
                    Some(time) => Some(time.as_str()),
                    None => None,
                },
                job.id.as_str(),
                i64::from(expected_generation),
            ],
        )?;
        if changed == 0 {
            return match self.job(&job.id)? {
                Some(_) => Err(StoreError::RevisionConflict),
                None => Err(StoreError::NotFound("job")),
            };
        }
        Ok(())
    }

    /// T06 uses this inside its commit transaction: a stale generation or a
    /// cancelled / cancelling job must never publish a late unit.
    pub fn ensure_commit_allowed(&self, job_id: &Id, generation: u32) -> Result<(), StoreError> {
        let job = self.job(job_id)?.ok_or(StoreError::NotFound("job"))?;
        if job.generation != generation
            || job.cancel_requested
            || job.state == JobState::Cancelling
            || job.state.is_terminal()
        {
            return Err(StoreError::RevisionConflict);
        }
        Ok(())
    }

    pub fn insert_job_idempotent(&self, job: &Job) -> Result<(Job, bool), StoreError> {
        if let Some(existing) = self.job_by_client_request_id(&job.client_request_id)? {
            return Ok((existing, false));
        }
        if let Some(existing) = self.job_by_idempotency_key(job.idempotency_key.as_str())? {
            return Ok((existing, false));
        }
        self.insert_job(job)?;
        Ok((job.clone(), true))
    }

    /// Flip an Asset's retention category and canonical path. `retain_recording`
    /// promotes a `job_temp` audio Asset to `persistent` by moving it out of the
    /// Job generation directory into `assets/<id>/`; this row update pairs with
    /// the caller's file move.
    pub fn set_asset_retention(
        &self,
        asset_id: &Id,
        retention: &Retention,
        relative_path: &str,
    ) -> Result<(), StoreError> {
        let affected = self.transaction.execute(
            "UPDATE asset SET retention = ?1, relative_path = ?2 WHERE id = ?3",
            params![retention.as_str(), relative_path, asset_id.as_str()],
        )?;
        // The row must still exist and still be a `job_temp` recording; a
        // concurrent delete or promotion makes the rename above a dangling
        // path, so a zero-row update is a conflict, not a silent no-op.
        if affected == 0 {
            return Err(StoreError::NotFound("asset"));
        }
        Ok(())
    }

    pub fn delete_asset(&self, asset_id: &Id) -> Result<(), StoreError> {
        self.transaction.execute(
            "DELETE FROM asset WHERE id = ?1",
            params![asset_id.as_str()],
        )?;
        Ok(())
    }

    /// Delete a Document and, through the schema's `ON DELETE CASCADE` edges,
    /// its Jobs, Assets, Segments, SubtitleCues and Translations. Used by the
    /// unsaved-recording sweep: an unretained speech recording leaves no row
    /// behind after exit.
    pub fn delete_document(&self, document_id: &Id) -> Result<(), StoreError> {
        self.transaction.execute(
            "DELETE FROM document WHERE id = ?1",
            params![document_id.as_str()],
        )?;
        Ok(())
    }
}

impl Database {
    pub fn insert_document(&self, document: Document) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_document(&document))
    }

    pub fn insert_asset(&self, asset: Asset) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_asset(&asset))
    }

    pub fn insert_provider_profile(&self, profile: ProviderProfile) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_provider_profile(&profile))
    }

    pub fn insert_segment(&self, segment: Segment) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_segment(&segment))
    }

    pub fn insert_text_block(&self, block: TextBlock) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_text_block(&block))
    }

    pub fn insert_translation(&self, translation: Translation) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_translation(&translation))
    }

    pub fn insert_subtitle_cue(&self, cue: SubtitleCue) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_subtitle_cue(&cue))
    }

    pub fn insert_subtitle_cue_segment(
        &self,
        mapping: SubtitleCueSegment,
    ) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_subtitle_cue_segment(&mapping))
    }

    pub fn insert_job(&self, job: Job) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_job(&job))
    }

    pub fn insert_job_idempotent(&self, job: Job) -> Result<(Job, bool), StoreError> {
        self.write(move |tx| tx.insert_job_idempotent(&job))
    }

    pub fn insert_glossary_term(&self, term: GlossaryTerm) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_glossary_term(&term))
    }

    pub fn insert_history_entry(&self, entry: HistoryEntry) -> Result<(), StoreError> {
        self.write(move |tx| tx.insert_history_entry(&entry))
    }

    pub fn update_job(&self, job: Job, expected_generation: u32) -> Result<(), StoreError> {
        self.write(move |tx| tx.update_job(&job, expected_generation))
    }

    pub fn set_asset_retention(
        &self,
        asset_id: Id,
        retention: Retention,
        relative_path: String,
    ) -> Result<(), StoreError> {
        self.write(move |tx| tx.set_asset_retention(&asset_id, &retention, &relative_path))
    }

    pub fn delete_asset(&self, asset_id: Id) -> Result<(), StoreError> {
        self.write(move |tx| tx.delete_asset(&asset_id))
    }

    pub fn delete_document(&self, document_id: Id) -> Result<(), StoreError> {
        self.write(move |tx| tx.delete_document(&document_id))
    }

    pub fn bump_document_revision(
        &self,
        document_id: &Id,
        expected_revision: u32,
        updated_at: Time,
    ) -> Result<u32, StoreError> {
        let document_id = document_id.clone();
        self.write(move |tx| tx.bump_document_revision(&document_id, expected_revision, &updated_at))
    }

    pub fn replace_segment_source(
        &self,
        document_id: &Id,
        segment_id: &Id,
        expected_document_revision: u32,
        expected_source_revision: u32,
        source_text: String,
        updated_at: Time,
    ) -> Result<SegmentRevision, StoreError> {
        let document_id = document_id.clone();
        let segment_id = segment_id.clone();
        self.write(move |tx| {
            tx.replace_segment_source(
                &document_id,
                &segment_id,
                expected_document_revision,
                expected_source_revision,
                &source_text,
                &updated_at,
            )
        })
    }

    pub fn reorder_segments(
        &self,
        document_id: &Id,
        expected_revision: u32,
        ordered_segment_ids: Vec<Id>,
        updated_at: Time,
    ) -> Result<u32, StoreError> {
        let document_id = document_id.clone();
        self.write(move |tx| {
            tx.reorder_segments(
                &document_id,
                expected_revision,
                &ordered_segment_ids,
                &updated_at,
            )
        })
    }

    pub fn select_translation(
        &self,
        segment_id: &Id,
        translation_id: &Id,
        expected_source_revision: u32,
    ) -> Result<SelectedTranslationSummary, StoreError> {
        let segment_id = segment_id.clone();
        let translation_id = translation_id.clone();
        self.write(move |tx| {
            tx.select_translation(&segment_id, &translation_id, expected_source_revision)
        })
    }

    pub fn ensure_commit_allowed(
        &self,
        job_id: &Id,
        generation: u32,
    ) -> Result<(), StoreError> {
        let job_id = job_id.clone();
        self.write(move |tx| tx.ensure_commit_allowed(&job_id, generation))
    }

    pub fn write_settings(
        &self,
        revision: u32,
        default_provider_profile_id: Option<Id>,
        settings: Settings,
        updated_at: Time,
    ) -> Result<(), StoreError> {
        self.write(move |tx| {
            tx.write_settings(
                revision,
                default_provider_profile_id.as_ref(),
                &settings,
                &updated_at,
            )
        })
    }

    pub fn record_license_acceptance(
        &self,
        acceptance: ModelLicenseAcceptance,
    ) -> Result<(), StoreError> {
        self.write(move |tx| tx.record_license_acceptance(&acceptance))
    }

    /// The stored acceptance for exactly this license text, if any.
    pub fn license_acceptance(
        &self,
        catalog_id: &str,
        license_text_sha256: &Digest,
    ) -> Result<Option<ModelLicenseAcceptance>, StoreError> {
        self.read(|connection| {
            read_license_acceptance(connection, catalog_id, license_text_sha256)
        })
    }

    /// Profiles bound to this model and jobs using one of those profiles.
    /// `active_jobs` is the subset that still holds or waits for a runtime.
    pub fn model_references(
        &self,
        asset_id: &Id,
    ) -> Result<crate::model_license::ModelReferences, StoreError> {
        self.read(|connection| {
            let mut profiles = connection.prepare(
                "SELECT id FROM provider_profile WHERE model_ref = ?1 ORDER BY id",
            )?;
            let provider_profiles: Vec<Id> = profiles
                .query_map(params![asset_id.as_str()], |row| row.get::<_, String>(0))?
                .map(|value| {
                    value
                        .and_then(|id| Id::try_from(id).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                0,
                                rusqlite::types::Type::Text,
                                Box::new(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    error,
                                )),
                            )
                        }))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut jobs = connection.prepare(
                "SELECT id, state FROM job
                 WHERE provider_profile_id IN (
                     SELECT id FROM provider_profile WHERE model_ref = ?1
                 )
                 ORDER BY id",
            )?;
            let rows = jobs
                .query_map(params![asset_id.as_str()], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut job_ids = Vec::with_capacity(rows.len());
            let mut active_jobs = Vec::new();
            for (id, state) in rows {
                let id = Id::try_from(id).map_err(StoreError::Corrupt)?;
                if !matches!(state.as_str(), "succeeded" | "failed" | "cancelled") {
                    active_jobs.push(id.clone());
                }
                job_ids.push(id);
            }
            Ok(crate::model_license::ModelReferences {
                provider_profiles,
                jobs: job_ids,
                active_jobs,
            })
        })
    }
}
