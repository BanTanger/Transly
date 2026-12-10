//! Tauri-facing summary projections from `docs/design/15-data-model.md` §2.9.
//! Summaries never embed full source text above 4 KiB and never expose options,
//! checkpoints, credentials or raw URLs.

use std::collections::HashMap;

use rusqlite::{params, Connection};
use transly_core::{
    DocumentSummary, Id, JobSummary, Label, SelectedTranslationSummary, StaleReason,
    TextEntityKind, TextRef, Translation, Validate,
};

use crate::database::{
    rows::{row_to_translation, TRANSLATION_COLUMNS_T},
    StoreError,
};

use super::{fetch, stale};

/// Texts above this UTF-8 size are returned as a `text_ref` and read in ranges.
pub const TEXT_REF_THRESHOLD: usize = 4 * 1024;

fn text_ref(
    entity_kind: TextEntityKind,
    entity_id: &Id,
    field: &'static str,
    version: u32,
    total_scalars: u32,
) -> Result<TextRef, StoreError> {
    let reference = TextRef {
        entity_kind,
        entity_id: entity_id.clone(),
        field: Label::try_from(field).map_err(StoreError::Corrupt)?,
        version,
        total_scalars,
    };
    reference
        .validate()
        .map_err(|code| StoreError::InvalidEntity {
            entity: "text_ref",
            code,
        })?;
    Ok(reference)
}

pub(crate) fn translation_text_ref(translation: &Translation) -> Result<TextRef, StoreError> {
    let total_scalars = u32::try_from(translation.text.chars().count())
        .map_err(|_| StoreError::InvalidArgument("translation text too long"))?;
    text_ref(
        TextEntityKind::Translation,
        &translation.id,
        "text",
        translation.version,
        total_scalars,
    )
}

pub(crate) fn selected_translation_summary(
    translation: &Translation,
) -> Result<SelectedTranslationSummary, StoreError> {
    let (text, reference) = if translation.text.len() > TEXT_REF_THRESHOLD {
        (None, Some(translation_text_ref(translation)?))
    } else {
        (Some(translation.text.clone()), None)
    };
    let summary = SelectedTranslationSummary {
        id: translation.id.clone(),
        target_lang: translation.target_lang.clone(),
        version: translation.version,
        text,
        text_ref: reference,
        quality: translation.quality,
        origin: translation.origin,
        input_fingerprint: translation.input_fingerprint.clone(),
        execution_fingerprint: translation.execution_fingerprint.clone(),
    };
    summary
        .validate()
        .map_err(|code| StoreError::InvalidEntity {
            entity: "selected_translation_summary",
            code,
        })?;
    Ok(summary)
}

/// `get_document` (§2.9). `translated_count` only counts selected versions with
/// no stale reason; stale versions are reported separately.
pub fn document_summary(
    connection: &Connection,
    document_id: &Id,
) -> Result<DocumentSummary, StoreError> {
    let document = fetch::document(connection, document_id)?
        .ok_or(StoreError::NotFound("document"))?;
    let segment_count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM segment WHERE document_id = ?1",
        params![document_id.as_str()],
        |row| row.get(0),
    )?;
    let segment_count = u32::try_from(segment_count)
        .map_err(|_| StoreError::Corrupt("segment count".into()))?;

    let sql = format!(
        "SELECT {TRANSLATION_COLUMNS_T}, s.source_revision
         FROM translation t
         JOIN segment s ON s.id = t.segment_id
         WHERE s.document_id = ?1 AND t.is_selected = 1 AND t.target_lang = ?2"
    );
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query(params![
        document_id.as_str(),
        document.target_lang.as_str()
    ])?;
    let mut translations = Vec::new();
    let mut seed = HashMap::new();
    while let Some(row) = rows.next()? {
        let translation = row_to_translation(row)?;
        let source_revision: i64 = row.get(19)?;
        let source_revision = u32::try_from(source_revision)
            .map_err(|_| StoreError::Corrupt("segment.source_revision".into()))?;
        seed.insert(translation.segment_id.as_str().to_owned(), source_revision);
        translations.push((translation, source_revision));
    }
    drop(rows);
    drop(statement);

    let refs: Vec<&Translation> = translations.iter().map(|(translation, _)| translation).collect();
    let inputs = stale::load_stale_inputs(
        connection,
        &document.source_lang,
        &document.target_lang,
        seed,
        &refs,
    )?;

    let mut translated_count = 0u32;
    let mut stale_count = 0u32;
    for (translation, source_revision) in &translations {
        let reasons: Vec<StaleReason> =
            stale::translation_stale_reasons(*source_revision, translation, &inputs);
        if reasons.is_empty() {
            translated_count += 1;
        } else {
            stale_count += 1;
        }
    }

    let summary = DocumentSummary {
        id: document.id.clone(),
        kind: document.kind,
        title: document.title.clone(),
        source_lang: document.source_lang.clone(),
        target_lang: document.target_lang.clone(),
        revision: document.revision,
        segment_count,
        translated_count,
        stale_count,
        flags: document.flags.clone(),
        updated_at: document.updated_at.clone(),
    };
    summary
        .validate()
        .map_err(|code| StoreError::InvalidEntity {
            entity: "document_summary",
            code,
        })?;
    Ok(summary)
}

pub fn job_summary(connection: &Connection, job_id: &Id) -> Result<JobSummary, StoreError> {
    let job = fetch::job(connection, job_id)?.ok_or(StoreError::NotFound("job"))?;
    let summary = JobSummary {
        id: job.id.clone(),
        document_id: job.document_id.clone(),
        provider_profile_id: job.provider_profile_id.clone(),
        pipeline: job.pipeline,
        state: job.state,
        stage: job.stage,
        attempt: job.attempt,
        generation: job.generation,
        progress: job.progress.clone(),
        warnings_count: u32::try_from(job.warnings.len()).unwrap_or(u32::MAX),
        error: job.error.clone(),
        event_seq: job.event_seq,
        created_at: job.created_at.clone(),
        updated_at: job.updated_at.clone(),
    };
    summary
        .validate()
        .map_err(|code| StoreError::InvalidEntity {
            entity: "job_summary",
            code,
        })?;
    Ok(summary)
}
