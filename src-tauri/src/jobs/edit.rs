//! Product editing commands over the canonical store.
//!
//! These never re-plan a Job: source edits advance the document revision and
//! leave model versions stale, manual versions are user-owned, reorder is a
//! document structural change, and selection only flips `is_selected` inside
//! the single writer.

use transly_core::{
    ContextMode, DocumentSummary, Id, SegmentSummary, SelectedTranslationSummary,
    TextRange, Translation, TranslationContext, TranslationOrigin,
    TranslationParameters, TranslationProvenance, TranslationQa, TranslationUsage, WarningPage,
};
use transly_store::{Database, StoreError};

use crate::jobs::error::JobFailure;
use crate::jobs::host::Host;
use crate::jobs::store_ext;
use crate::jobs::types::{
    EditSourceArgs, JobIdArgs, ListJobsArgs, ListSegmentsArgs, ListTextBlocksArgs,
    ReadTextRangeArgs, ReorderArgs, SelectTranslationArgs, SubmitManualArgs,
};
use crate::jobs::util::{label, now, sha256_str};

pub(crate) fn list_jobs(host: &Host, args: ListJobsArgs) -> Result<serde_json::Value, JobFailure> {
    let cursor = match args.cursor.as_deref() {
        Some(value) => Some(store_ext::decode_cursor(value).map_err(JobFailure::from)?),
        None => None,
    };
    let (ids, next) = store_ext::job_ids_page(
        host.db.as_ref(),
        args.document_id.clone(),
        cursor,
        args.limit,
    )
    .map_err(JobFailure::from)?;
    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        items.push(host.db.get_job(&id).map_err(JobFailure::from)?);
    }
    let page = crate::jobs::types::JobListPage {
        items,
        next_cursor: next.as_ref().map(store_ext::encode_cursor),
    };
    serde_json::to_value(page).map_err(|_| JobFailure::invalid("job.page"))
}

pub(crate) fn list_segments(
    host: &Host,
    args: ListSegmentsArgs,
) -> Result<transly_core::SegmentPage, JobFailure> {
    host.db
        .list_segments(
            &args.document_id,
            args.cursor,
            args.limit,
            args.document_revision,
        )
        .map_err(JobFailure::from)
}

pub(crate) fn list_text_blocks(
    host: &Host,
    args: ListTextBlocksArgs,
) -> Result<transly_store::TextBlockPage, JobFailure> {
    host.db
        .list_text_blocks(
            &args.segment_id,
            args.cursor,
            args.limit,
            args.document_revision,
        )
        .map_err(JobFailure::from)
}

pub(crate) fn read_text_range(
    host: &Host,
    args: ReadTextRangeArgs,
) -> Result<TextRange, JobFailure> {
    host.db
        .read_text_range(
            args.entity_kind,
            &args.entity_id,
            &args.field,
            args.version,
            args.offset,
            args.max_bytes,
        )
        .map_err(JobFailure::from)
}

pub(crate) fn edit_source(
    host: &Host,
    args: EditSourceArgs,
) -> Result<SegmentSummary, JobFailure> {
    let segment = host
        .db
        .get_segment(&args.segment_id)
        .map_err(JobFailure::from)?;
    let document = host
        .db
        .get_document_entity(&segment.document_id)
        .map_err(JobFailure::from)?;
    let document_id = document.id.clone();
    let segment_id = args.segment_id.clone();
    let source_text = args.source_text.clone();
    let at = now();
    let revision = host
        .db
        .write(move |mut tx| {
            tx.replace_segment_source(
                &document_id,
                &segment_id,
                document.revision,
                segment.source_revision,
                &source_text,
                &at,
            )
            .map(|revision| revision.document_revision)
        })
        .map_err(JobFailure::from)?;
    segment_summary(host.db.as_ref(), &document.id, &args.segment_id, revision)
}

pub(crate) fn submit_manual(
    host: &Host,
    args: SubmitManualArgs,
) -> Result<SelectedTranslationSummary, JobFailure> {
    let segment = host
        .db
        .get_segment(&args.segment_id)
        .map_err(JobFailure::from)?;
    let document = host
        .db
        .get_document_entity(&segment.document_id)
        .map_err(JobFailure::from)?;
    let translation_id = crate::jobs::util::new_id();
    let at = now();
    let text = args.text.clone();
    let translation = Translation {
        id: translation_id.clone(),
        segment_id: segment.id.clone(),
        target_lang: document.target_lang.clone(),
        version: 1,
        text: text.clone(),
        origin: TranslationOrigin::User,
        quality: transly_core::Quality::Standard,
        provider_profile_id: None,
        provider_profile_revision: None,
        job_id: None,
        source_revision: args.expected_source_revision,
        input_fingerprint: sha256_str(&format!("manual.v1:{}", segment.source_text)),
        execution_fingerprint: sha256_str("manual.v1"),
        glossary_fingerprint: sha256_str("glossary.none"),
        context: TranslationContext {
            mode: ContextMode::SentenceWindow,
            segment_ids: Vec::new(),
            source_revisions: Vec::new(),
            context_hash: sha256_str("context.manual"),
            prompt_template_version: label("manual.v1"),
        },
        provenance: TranslationProvenance {
            model_label: label("manual"),
            model_sha256: None,
            runtime_version: None,
            model_files: Vec::new(),
            template_hash: None,
            requested_execution_fingerprint: sha256_str("manual.v1"),
            parameters: TranslationParameters {
                temperature: 0.0,
                top_p: None,
                top_k: None,
                thinking: false,
                effort: transly_core::EffortLevel::None,
            },
            usage: TranslationUsage {
                input_tokens: None,
                output_tokens: None,
            },
            provider_kind: transly_core::ProvenanceKind::User,
            source_text_hash: sha256_str(&segment.source_text),
        },
        qa: TranslationQa {
            back_translation: None,
            flags: Vec::new(),
            reviewed: false,
        },
        is_selected: false,
        created_at: at.clone(),
    };
    let segment_id = segment.id.clone();
    let source_revision = segment.source_revision;
    let summary_time = at;
    host.db
        .write(move |mut tx| {
            let version: i64 = tx
                .connection()
                .query_row(
                    "SELECT COALESCE(MAX(version), 0) + 1 FROM translation WHERE segment_id = ?1 AND target_lang = ?2",
                    [segment_id.as_str(), document.target_lang.as_str()],
                    |row| row.get(0),
                )?;
            let mut translation = translation;
            translation.version = u32::try_from(version).map_err(|_| {
                StoreError::InvalidArgument("translation.version")
            })?;
            translation.created_at = summary_time;
            tx.insert_translation(&translation)?;
            tx.select_translation(&segment_id, &translation.id, source_revision)
        })
        .map_err(JobFailure::from)
}

pub(crate) fn reorder_segments(
    host: &Host,
    args: ReorderArgs,
) -> Result<DocumentSummary, JobFailure> {
    let at = now();
    let document_id = args.document_id.clone();
    let ids = args.ordered_segment_ids.clone();
    let expected = args.expected_document_revision;
    host.db
        .write(move |mut tx| tx.reorder_segments(&document_id, expected, &ids, &at))
        .map_err(JobFailure::from)?;
    host.db
        .get_document(&args.document_id)
        .map_err(JobFailure::from)
}

pub(crate) fn select_translation(
    host: &Host,
    args: SelectTranslationArgs,
) -> Result<SelectedTranslationSummary, JobFailure> {
    let segment_id = args.segment_id.clone();
    let translation_id = args.translation_id.clone();
    let expected = args.expected_source_revision;
    let log_segment = segment_id.clone();
    let log_translation = translation_id.clone();
    if let Ok(seg) = host.db.get_segment(&args.segment_id) {
        if let Ok(doc) = host.db.get_document_entity(&seg.document_id) {
            let rows = store_ext::translations_for_segment(
                host.db.as_ref(),
                &args.segment_id,
                &doc.target_lang,
            )
            .unwrap_or_default();
            let owner: Option<String> = host
                .db
                .read(|connection| {
                    Ok(connection
                        .query_row(
                            "SELECT segment_id FROM translation WHERE id = ?1",
                            [args.translation_id.as_str()],
                            |row| row.get(0),
                        )
                        .ok())
                })
                .unwrap_or(None);
        }
    }
    host.db
        .write(move |tx| tx.select_translation(&segment_id, &translation_id, expected))
        .map_err(|error| {
            JobFailure::from(error)
        })
}

pub(crate) fn list_job_warnings(
    host: &Host,
    args: JobIdArgs,
    cursor: Option<String>,
    limit: u32,
) -> Result<WarningPage, JobFailure> {
    host.db
        .list_job_warnings(&args.job_id, cursor, limit)
        .map_err(JobFailure::from)
}

fn segment_summary(
    database: &Database,
    document_id: &Id,
    segment_id: &Id,
    document_revision: u32,
) -> Result<SegmentSummary, JobFailure> {
    let mut cursor: Option<String> = None;
    loop {
        let page = database
            .list_segments(
                document_id,
                cursor,
                100,
                Some(document_revision),
            )
            .map_err(JobFailure::from)?;
        let next = page.next_cursor;
        if let Some(found) = page.items.into_iter().find(|item| &item.id == segment_id) {
            return Ok(found);
        }
        match next {
            Some(next) => cursor = Some(next),
            None => return Err(JobFailure::not_found("segment")),
        }
    }
}

