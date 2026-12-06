//! Cursor pagination for Segments, TextBlocks, Job warnings and History items.
//!
//! Every page is at most 100 items and its encoded JSON stays under 768 KiB.
//! Texts above 4 KiB are replaced by a `text_ref`, never truncated.

use std::collections::HashMap;

use rusqlite::{params, params_from_iter, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use transly_core::{
    Id, Label, SegmentFlags, SegmentKind, SegmentPage, SegmentSummary, StaleReason, TextBlock,
    TextEntityKind, TextRef, Validate, Warning, WarningPage,
};

use crate::database::{
    rows::{
        row_to_text_block, row_to_translation, SEGMENT_COLUMNS, TEXT_BLOCK_COLUMNS,
        TRANSLATION_COLUMNS,
    },
    StoreError,
};

use super::cursor::{
    decode_history_cursor, decode_segment_cursor, decode_text_block_cursor,
    decode_warning_cursor, encode_history_cursor, encode_segment_cursor,
    encode_text_block_cursor, encode_warning_cursor,
};
use super::fetch;
use super::stale;
use super::summary::{selected_translation_summary, TEXT_REF_THRESHOLD};

pub const MAX_PAGE_ITEMS: usize = 100;
pub const PAGE_UTF8_BUDGET: usize = 768 * 1024;
const WRAPPER_RESERVE: usize = 8 * 1024;

fn validate_limit(limit: u32) -> Result<usize, StoreError> {
    if !(1..=MAX_PAGE_ITEMS as u32).contains(&limit) {
        return Err(StoreError::InvalidArgument("limit must be 1..=100"));
    }
    Ok(limit as usize)
}

fn placeholders(count: usize) -> String {
    (1..=count)
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(",")
}

struct SegmentOutline {
    id: String,
    ordinal: u32,
    kind: String,
    source_text: String,
    source_lang: String,
    source_revision: u32,
    origin_key: String,
    translatable: bool,
    flags_json: String,
}

fn block_counts(
    connection: &Connection,
    segment_ids: &[String],
) -> Result<HashMap<String, u32>, StoreError> {
    let mut counts = HashMap::new();
    if segment_ids.is_empty() {
        return Ok(counts);
    }
    let sql = format!(
        "SELECT segment_id, COUNT(*) FROM text_block WHERE segment_id IN ({}) GROUP BY segment_id",
        placeholders(segment_ids.len())
    );
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(
        segment_ids.iter().map(String::as_str),
    ))?;
    while let Some(row) = rows.next()? {
        let count: i64 = row.get(1)?;
        counts.insert(
            row.get::<_, String>(0)?,
            u32::try_from(count).unwrap_or(u32::MAX),
        );
    }
    Ok(counts)
}

fn selected_translations(
    connection: &Connection,
    segment_ids: &[String],
    target_lang: &str,
) -> Result<HashMap<String, transly_core::Translation>, StoreError> {
    let mut translations = HashMap::new();
    if segment_ids.is_empty() {
        return Ok(translations);
    }
    let count = segment_ids.len();
    let sql = format!(
        "SELECT {TRANSLATION_COLUMNS} FROM translation
         WHERE segment_id IN ({}) AND target_lang = ?{} AND is_selected = 1",
        placeholders(count),
        count + 1
    );
    let mut values: Vec<&str> = segment_ids.iter().map(String::as_str).collect();
    values.push(target_lang);
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values))?;
    while let Some(row) = rows.next()? {
        let translation = row_to_translation(row)?;
        translations.insert(translation.segment_id.as_str().to_owned(), translation);
    }
    Ok(translations)
}

fn segment_text_fields(
    outline: &SegmentOutline,
) -> Result<(Option<String>, Option<TextRef>), StoreError> {
    if outline.source_text.len() > TEXT_REF_THRESHOLD {
        let total_scalars = u32::try_from(outline.source_text.chars().count())
            .map_err(|_| StoreError::InvalidArgument("segment text too long"))?;
        let reference = TextRef {
            entity_kind: TextEntityKind::Segment,
            entity_id: Id::try_from(outline.id.clone()).map_err(StoreError::Corrupt)?,
            field: Label::try_from("source_text").map_err(StoreError::Corrupt)?,
            version: outline.source_revision,
            total_scalars,
        };
        reference
            .validate()
            .map_err(|code| StoreError::InvalidEntity {
                entity: "text_ref",
                code,
            })?;
        Ok((None, Some(reference)))
    } else {
        Ok((Some(outline.source_text.clone()), None))
    }
}

fn finalize_segment_page(
    document_id: &Id,
    revision: u32,
    mut items: Vec<SegmentSummary>,
    mut has_more: bool,
) -> Result<SegmentPage, StoreError> {
    loop {
        let next_cursor = if has_more {
            items.last().map(|item| {
                encode_segment_cursor(
                    document_id.as_str(),
                    revision,
                    item.ordinal,
                    item.id.as_str(),
                )
            })
        } else {
            None
        };
        let page = SegmentPage {
            document_id: document_id.clone(),
            document_revision: revision,
            items: items.clone(),
            next_cursor,
        };
        page.validate().map_err(|code| StoreError::InvalidEntity {
            entity: "segment_page",
            code,
        })?;
        let size = serde_json::to_vec(&page)?.len();
        if size <= PAGE_UTF8_BUDGET || items.len() <= 1 {
            if size > PAGE_UTF8_BUDGET {
                return Err(StoreError::InvalidArgument(
                    "one segment summary exceeds the page byte budget",
                ));
            }
            return Ok(page);
        }
        items.pop();
        has_more = true;
    }
}

/// `list_segments` (§2.9). Ordering is fixed `(ordinal, id)`; the cursor binds
/// the document, its revision, the parent id and the last ordinal/id.
pub fn list_segments(
    connection: &Connection,
    document_id: &Id,
    cursor: Option<&str>,
    limit: u32,
    document_revision: Option<u32>,
) -> Result<SegmentPage, StoreError> {
    let limit = validate_limit(limit)?;
    let document = fetch::document(connection, document_id)?
        .ok_or(StoreError::NotFound("document"))?;
    let revision = match document_revision {
        Some(revision) if revision == document.revision => revision,
        Some(_) => return Err(StoreError::CursorStale),
        None => document.revision,
    };
    let position = match cursor {
        Some(cursor) => Some(decode_segment_cursor(
            cursor,
            document_id.as_str(),
            revision,
        )?),
        None => None,
    };

    let mut outlines = Vec::new();
    {
        let (sql, bind_cursor) = match &position {
            Some(_) => (
                format!(
                    "SELECT {SEGMENT_COLUMNS} FROM segment
                     WHERE document_id = ?1
                       AND (ordinal > ?2 OR (ordinal = ?2 AND id > ?3))
                     ORDER BY ordinal, id LIMIT ?4"
                ),
                true,
            ),
            None => (
                format!(
                    "SELECT {SEGMENT_COLUMNS} FROM segment
                     WHERE document_id = ?1 ORDER BY ordinal, id LIMIT ?2"
                ),
                false,
            ),
        };
        let mut statement = connection.prepare(&sql)?;
        let mut rows = if bind_cursor {
            let position = position.as_ref().expect("cursor position");
            statement.query(params![
                document_id.as_str(),
                i64::from(position.last_ordinal),
                position.last_id.as_str(),
                (limit + 1) as i64
            ])?
        } else {
            statement.query(params![document_id.as_str(), (limit + 1) as i64])?
        };
        while let Some(row) = rows.next()? {
            outlines.push(SegmentOutline {
                id: row.get(0)?,
                ordinal: u32::try_from(row.get::<_, i64>(2)?)
                    .map_err(|_| StoreError::Corrupt("segment.ordinal".into()))?,
                kind: row.get(3)?,
                source_text: row.get(4)?,
                source_lang: row.get(5)?,
                source_revision: u32::try_from(row.get::<_, i64>(6)?)
                    .map_err(|_| StoreError::Corrupt("segment.source_revision".into()))?,
                origin_key: row.get(7)?,
                translatable: row.get::<_, i64>(8)? != 0,
                flags_json: row.get(9)?,
            });
        }
    }

    let has_extra = outlines.len() > limit;
    if has_extra {
        outlines.truncate(limit);
    }
    let ids: Vec<String> = outlines.iter().map(|outline| outline.id.clone()).collect();
    let counts = block_counts(connection, &ids)?;
    let translations = selected_translations(connection, &ids, document.target_lang.as_str())?;

    let mut seed = HashMap::new();
    for outline in &outlines {
        seed.insert(outline.id.clone(), outline.source_revision);
    }
    let translation_refs: Vec<&transly_core::Translation> = translations.values().collect();
    let stale_inputs = if translation_refs.is_empty() {
        None
    } else {
        Some(stale::load_stale_inputs(
            connection,
            &document.source_lang,
            &document.target_lang,
            seed,
            &translation_refs,
        )?)
    };

    let mut summaries = Vec::with_capacity(outlines.len());
    for outline in &outlines {
        let flags: SegmentFlags = serde_json::from_str(&outline.flags_json)?;
        let kind: SegmentKind = serde_json::from_value(Value::String(outline.kind.clone()))?;
        let source_lang: transly_core::Lang =
            serde_json::from_value(Value::String(outline.source_lang.clone()))?;
        let (source_text, source_text_ref) = segment_text_fields(outline)?;
        let selected = match translations.get(&outline.id) {
            Some(translation) => Some(selected_translation_summary(translation)?),
            None => None,
        };
        let stale_reasons: Vec<StaleReason> = match (
            translations.get(&outline.id),
            stale_inputs.as_ref(),
        ) {
            (Some(translation), Some(inputs)) => {
                stale::translation_stale_reasons(outline.source_revision, translation, inputs)
            }
            _ => Vec::new(),
        };
        let times = transly_core::origin_time_range(&outline.origin_key);
        let summary = SegmentSummary {
            id: Id::try_from(outline.id.clone()).map_err(StoreError::Corrupt)?,
            ordinal: outline.ordinal,
            kind,
            source_text,
            source_text_ref,
            source_lang,
            source_revision: outline.source_revision,
            translatable: outline.translatable,
            flags,
            block_count: counts.get(&outline.id).copied().unwrap_or(0),
            start_ms: times.map(|(start, _)| start),
            end_ms: times.map(|(_, end)| end),
            selected_translation: selected,
            stale_reasons,
        };
        summary
            .validate()
            .map_err(|code| StoreError::InvalidEntity {
                entity: "segment_summary",
                code,
            })?;
        summaries.push(summary);
    }

    let mut items = Vec::new();
    let mut used = WRAPPER_RESERVE;
    let mut cut = false;
    let total = summaries.len();
    for summary in summaries {
        let size = serde_json::to_vec(&summary)?.len();
        if !items.is_empty() && used + size > PAGE_UTF8_BUDGET {
            cut = true;
            break;
        }
        used += size;
        items.push(summary);
    }
    if items.len() < total {
        cut = true;
    }
    finalize_segment_page(document_id, revision, items, has_extra || cut)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextBlockPage {
    pub segment_id: Id,
    pub document_revision: u32,
    pub items: Vec<TextBlock>,
    pub next_cursor: Option<String>,
}

impl TextBlockPage {
    fn validate(&self) -> Result<(), StoreError> {
        if self.items.len() > MAX_PAGE_ITEMS {
            return Err(StoreError::InvalidEntity {
                entity: "text_block_page",
                code: "INVALID_ARGUMENT",
            });
        }
        for item in &self.items {
            item.validate().map_err(|code| StoreError::InvalidEntity {
                entity: "text_block",
                code,
            })?;
        }
        Ok(())
    }
}

fn finalize_text_block_page(
    document_id: &Id,
    segment_id: &Id,
    revision: u32,
    mut items: Vec<TextBlock>,
    mut has_more: bool,
) -> Result<TextBlockPage, StoreError> {
    loop {
        let next_cursor = if has_more {
            items.last().map(|item| {
                encode_text_block_cursor(
                    document_id.as_str(),
                    segment_id.as_str(),
                    revision,
                    item.ordinal,
                    item.id.as_str(),
                )
            })
        } else {
            None
        };
        let page = TextBlockPage {
            segment_id: segment_id.clone(),
            document_revision: revision,
            items: items.clone(),
            next_cursor,
        };
        page.validate()?;
        let size = serde_json::to_vec(&page)?.len();
        if size <= PAGE_UTF8_BUDGET || items.len() <= 1 {
            if size > PAGE_UTF8_BUDGET {
                return Err(StoreError::InvalidArgument(
                    "one text block exceeds the page byte budget",
                ));
            }
            return Ok(page);
        }
        items.pop();
        has_more = true;
    }
}

pub fn list_text_blocks(
    connection: &Connection,
    segment_id: &Id,
    cursor: Option<&str>,
    limit: u32,
    document_revision: u32,
) -> Result<TextBlockPage, StoreError> {
    let limit = validate_limit(limit)?;
    let segment = fetch::segment(connection, segment_id)?
        .ok_or(StoreError::NotFound("segment"))?;
    let document = fetch::document(connection, &segment.document_id)?
        .ok_or(StoreError::NotFound("document"))?;
    if document.revision != document_revision {
        return Err(StoreError::CursorStale);
    }
    let position = match cursor {
        Some(cursor) => Some(decode_text_block_cursor(
            cursor,
            document.id.as_str(),
            segment_id.as_str(),
            document_revision,
        )?),
        None => None,
    };
    let mut items = Vec::new();
    {
        let (sql, bind_cursor) = match &position {
            Some(_) => (
                format!(
                    "SELECT {TEXT_BLOCK_COLUMNS} FROM text_block
                     WHERE segment_id = ?1
                       AND (ordinal > ?2 OR (ordinal = ?2 AND id > ?3))
                     ORDER BY ordinal, id LIMIT ?4"
                ),
                true,
            ),
            None => (
                format!(
                    "SELECT {TEXT_BLOCK_COLUMNS} FROM text_block
                     WHERE segment_id = ?1 ORDER BY ordinal, id LIMIT ?2"
                ),
                false,
            ),
        };
        let mut statement = connection.prepare(&sql)?;
        let mut rows = if bind_cursor {
            let position = position.as_ref().expect("cursor position");
            statement.query(params![
                segment_id.as_str(),
                i64::from(position.last_ordinal),
                position.last_id.as_str(),
                (limit + 1) as i64
            ])?
        } else {
            statement.query(params![segment_id.as_str(), (limit + 1) as i64])?
        };
        while let Some(row) = rows.next()? {
            items.push(row_to_text_block(row)?);
        }
    }
    let has_extra = items.len() > limit;
    if has_extra {
        items.truncate(limit);
    }

    let mut used = WRAPPER_RESERVE;
    let mut kept = Vec::new();
    let mut cut = false;
    let total = items.len();
    for item in items {
        let size = serde_json::to_vec(&item)?.len();
        if !kept.is_empty() && used + size > PAGE_UTF8_BUDGET {
            cut = true;
            break;
        }
        used += size;
        kept.push(item);
    }
    if kept.len() < total {
        cut = true;
    }
    finalize_text_block_page(
        &document.id,
        segment_id,
        document_revision,
        kept,
        has_extra || cut,
    )
}

pub fn list_job_warnings(
    connection: &Connection,
    job_id: &Id,
    cursor: Option<&str>,
    limit: u32,
) -> Result<WarningPage, StoreError> {
    let limit = validate_limit(limit)?;
    let job = fetch::job(connection, job_id)?.ok_or(StoreError::NotFound("job"))?;
    let warnings: Vec<Warning> = job.warnings.clone();
    let start = match cursor {
        Some(cursor) => {
            let position = decode_warning_cursor(cursor, job_id.as_str(), job.event_seq)?;
            usize::try_from(position.last_index).unwrap_or(usize::MAX)
        }
        None => 0usize,
    };
    if start > warnings.len() {
        return Err(StoreError::CursorStale);
    }
    let documents_id = job.document_id.as_ref().map(Id::as_str);
    let mut items = Vec::new();
    let mut used = WRAPPER_RESERVE;
    let mut cut = false;
    for warning in warnings.iter().skip(start) {
        if items.len() == limit {
            cut = true;
            break;
        }
        let size = serde_json::to_vec(warning)?.len();
        if !items.is_empty() && used + size > PAGE_UTF8_BUDGET {
            cut = true;
            break;
        }
        used += size;
        items.push(warning.clone());
    }
    let last_index = start + items.len();
    if last_index < warnings.len() {
        cut = true;
    }
    let next_cursor = if cut {
        Some(encode_warning_cursor(
            job_id.as_str(),
            documents_id,
            job.event_seq,
            last_index as u64,
        ))
    } else {
        None
    };
    let page = WarningPage {
        job_id: job_id.clone(),
        event_seq: job.event_seq,
        items,
        next_cursor,
    };
    page.validate().map_err(|code| StoreError::InvalidEntity {
        entity: "warning_page",
        code,
    })?;
    if serde_json::to_vec(&page)?.len() > PAGE_UTF8_BUDGET {
        return Err(StoreError::InvalidArgument(
            "warning page exceeds the byte budget",
        ));
    }
    Ok(page)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryItemSummary {
    pub ordinal: u32,
    pub source: Option<String>,
    pub target: Option<String>,
    pub source_text_ref: Option<TextRef>,
    pub target_text_ref: Option<TextRef>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub keyword_blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryItemPage {
    pub history_id: Id,
    pub items: Vec<HistoryItemSummary>,
    pub next_cursor: Option<String>,
}

fn history_ref(history_id: &Id, field: &str, text: &str) -> Result<TextRef, StoreError> {
    let total_scalars = u32::try_from(text.chars().count())
        .map_err(|_| StoreError::InvalidArgument("history text too long"))?;
    let reference = TextRef {
        entity_kind: TextEntityKind::History,
        entity_id: history_id.clone(),
        field: Label::try_from(field).map_err(StoreError::Corrupt)?,
        version: 1,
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

pub fn list_history_items(
    connection: &Connection,
    history_id: &Id,
    cursor: Option<&str>,
    limit: u32,
) -> Result<HistoryItemPage, StoreError> {
    let limit = validate_limit(limit)?;
    let entry = fetch::history_entry(connection, history_id)?
        .ok_or(StoreError::NotFound("history_entry"))?;
    let start = match cursor {
        Some(cursor) => {
            let position =
                decode_history_cursor(cursor, history_id.as_str(), entry.snapshot_hash.as_str())?;
            position.last_ordinal.saturating_add(1) as usize
        }
        None => 0usize,
    };
    if start > entry.snapshot.items.len() {
        return Err(StoreError::CursorStale);
    }
    let mut items = Vec::new();
    let mut used = WRAPPER_RESERVE;
    let mut cut = false;
    for item in entry.snapshot.items.iter().skip(start) {
        if items.len() == limit {
            cut = true;
            break;
        }
        let (source, source_ref) = if item.source.len() > TEXT_REF_THRESHOLD {
            (
                None,
                Some(history_ref(
                    history_id,
                    &format!("items.{}.source", item.ordinal),
                    &item.source,
                )?),
            )
        } else {
            (Some(item.source.clone()), None)
        };
        let (target, target_ref) = match &item.target {
            Some(target) if target.len() > TEXT_REF_THRESHOLD => (
                None,
                Some(history_ref(
                    history_id,
                    &format!("items.{}.target", item.ordinal),
                    target,
                )?),
            ),
            Some(target) => (Some(target.clone()), None),
            None => (None, None),
        };
        let summary = HistoryItemSummary {
            ordinal: item.ordinal,
            source,
            target,
            source_text_ref: source_ref,
            target_text_ref: target_ref,
            start_ms: item.start_ms,
            end_ms: item.end_ms,
            keyword_blocked: item.keyword_blocked,
        };
        let size = serde_json::to_vec(&summary)?.len();
        if !items.is_empty() && used + size > PAGE_UTF8_BUDGET {
            cut = true;
            break;
        }
        used += size;
        items.push(summary);
    }
    let last_ordinal = items.last().map(|item| item.ordinal);
    if let Some(last) = last_ordinal {
        if (last as usize + 1) < entry.snapshot.items.len() {
            cut = true;
        }
    }
    let next_cursor = if cut {
        last_ordinal.map(|last| {
            encode_history_cursor(
                history_id.as_str(),
                entry.snapshot_hash.as_str(),
                last,
            )
        })
    } else {
        None
    };
    let page = HistoryItemPage {
        history_id: history_id.clone(),
        items,
        next_cursor,
    };
    if serde_json::to_vec(&page)?.len() > PAGE_UTF8_BUDGET {
        return Err(StoreError::InvalidArgument(
            "history page exceeds the byte budget",
        ));
    }
    Ok(page)
}
