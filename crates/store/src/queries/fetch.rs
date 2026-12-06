//! Single-entity read projections shared by the pagination, summary and
//! command layers.

use rusqlite::{params, Connection, Row};
use transly_core::{
    Asset, Document, GlossaryTerm, HistoryEntry, Id, Job, Lang, ProviderProfile, Segment,
    SubtitleCue, SubtitleCueSegment, TextBlock, Translation,
};

use crate::database::{
    rows::{
        row_to_asset, row_to_document, row_to_glossary_term, row_to_history_entry, row_to_job,
        row_to_provider_profile, row_to_segment, row_to_settings, row_to_subtitle_cue,
        row_to_subtitle_cue_segment, row_to_text_block, row_to_translation, SettingsRecord,
        ASSET_COLUMNS, DOCUMENT_COLUMNS, GLOSSARY_TERM_COLUMNS, HISTORY_ENTRY_COLUMNS,
        JOB_COLUMNS, PROVIDER_PROFILE_COLUMNS, SEGMENT_COLUMNS, SUBTITLE_CUE_COLUMNS,
        SUBTITLE_CUE_SEGMENT_COLUMNS, TEXT_BLOCK_COLUMNS, TRANSLATION_COLUMNS,
    },
    StoreError,
};

type RowParser<T> = for<'r, 'a> fn(&'r Row<'a>) -> Result<T, StoreError>;

fn optional<T>(
    connection: &Connection,
    sql: &str,
    id: &str,
    parse: RowParser<T>,
) -> Result<Option<T>, StoreError> {
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query(params![id])?;
    match rows.next()? {
        Some(row) => Ok(Some(parse(row)?)),
        None => Ok(None),
    }
}

pub fn document(connection: &Connection, id: &Id) -> Result<Option<Document>, StoreError> {
    optional(
        connection,
        &format!("SELECT {DOCUMENT_COLUMNS} FROM document WHERE id = ?1"),
        id.as_str(),
        row_to_document,
    )
}

pub fn asset(connection: &Connection, id: &Id) -> Result<Option<Asset>, StoreError> {
    optional(
        connection,
        &format!("SELECT {ASSET_COLUMNS} FROM asset WHERE id = ?1"),
        id.as_str(),
        row_to_asset,
    )
}

/// The newest playable picture committed for one document, if any.
///
/// A link's downloaded picture is a persistent `source`-kind asset whose MIME
/// starts with `video/`; the media scheme resolves it without exposing the
/// file path or the asset id to the WebView.
pub fn video_asset_for_document(
    connection: &Connection,
    document_id: &Id,
) -> Result<Option<Asset>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {ASSET_COLUMNS} FROM asset \
         WHERE document_id = ?1 AND mime_type LIKE 'video/%' \
         ORDER BY created_at DESC LIMIT 1"
    ))?;
    let mut rows = statement.query(params![document_id.as_str()])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_asset(row)?)),
        None => Ok(None),
    }
}

pub fn provider_profile(
    connection: &Connection,
    id: &Id,
) -> Result<Option<ProviderProfile>, StoreError> {
    optional(
        connection,
        &format!("SELECT {PROVIDER_PROFILE_COLUMNS} FROM provider_profile WHERE id = ?1"),
        id.as_str(),
        row_to_provider_profile,
    )
}

pub fn segment(connection: &Connection, id: &Id) -> Result<Option<Segment>, StoreError> {
    optional(
        connection,
        &format!("SELECT {SEGMENT_COLUMNS} FROM segment WHERE id = ?1"),
        id.as_str(),
        row_to_segment,
    )
}

pub fn text_block(connection: &Connection, id: &Id) -> Result<Option<TextBlock>, StoreError> {
    optional(
        connection,
        &format!("SELECT {TEXT_BLOCK_COLUMNS} FROM text_block WHERE id = ?1"),
        id.as_str(),
        row_to_text_block,
    )
}

pub fn translation(connection: &Connection, id: &Id) -> Result<Option<Translation>, StoreError> {
    optional(
        connection,
        &format!("SELECT {TRANSLATION_COLUMNS} FROM translation WHERE id = ?1"),
        id.as_str(),
        row_to_translation,
    )
}

pub fn subtitle_cue(connection: &Connection, id: &Id) -> Result<Option<SubtitleCue>, StoreError> {
    optional(
        connection,
        &format!("SELECT {SUBTITLE_CUE_COLUMNS} FROM subtitle_cue WHERE id = ?1"),
        id.as_str(),
        row_to_subtitle_cue,
    )
}

/// All cues of one Document, ordered by their display ordinal. The subtitle
/// bar (T33) reads these to mount an app-generated SRT in memory only.
pub fn subtitle_cues_for_document(
    connection: &Connection,
    document_id: &Id,
) -> Result<Vec<SubtitleCue>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {SUBTITLE_CUE_COLUMNS} FROM subtitle_cue \
         WHERE document_id = ?1 ORDER BY ordinal"
    ))?;
    let mut rows = statement.query(params![document_id.as_str()])?;
    let mut cues = Vec::new();
    while let Some(row) = rows.next()? {
        cues.push(row_to_subtitle_cue(row)?);
    }
    Ok(cues)
}

pub fn subtitle_cue_segment(
    connection: &Connection,
    cue_id: &Id,
    ordinal: u32,
) -> Result<Option<SubtitleCueSegment>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {SUBTITLE_CUE_SEGMENT_COLUMNS} FROM subtitle_cue_segment \
         WHERE cue_id = ?1 AND ordinal = ?2"
    ))?;
    let mut rows = statement.query(params![cue_id.as_str(), i64::from(ordinal)])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_subtitle_cue_segment(row)?)),
        None => Ok(None),
    }
}

pub fn job(connection: &Connection, id: &Id) -> Result<Option<Job>, StoreError> {
    optional(
        connection,
        &format!("SELECT {JOB_COLUMNS} FROM job WHERE id = ?1"),
        id.as_str(),
        row_to_job,
    )
}

pub fn glossary_term(
    connection: &Connection,
    id: &Id,
) -> Result<Option<GlossaryTerm>, StoreError> {
    optional(
        connection,
        &format!("SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term WHERE id = ?1"),
        id.as_str(),
        row_to_glossary_term,
    )
}

pub fn history_entry(
    connection: &Connection,
    id: &Id,
) -> Result<Option<HistoryEntry>, StoreError> {
    optional(
        connection,
        &format!("SELECT {HISTORY_ENTRY_COLUMNS} FROM history_entry WHERE id = ?1"),
        id.as_str(),
        row_to_history_entry,
    )
}

pub fn settings(connection: &Connection) -> Result<Option<SettingsRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT revision, default_provider_profile_id, value_json, updated_at \
         FROM settings WHERE id = 1",
    )?;
    let mut rows = statement.query([])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_settings(row)?)),
        None => Ok(None),
    }
}

/// Terms for one language pair, ordered by id. `enabled_only = true` returns
/// only enabled terms, which is the set [`glossary_fingerprint`] hashes;
/// `false` also returns disabled terms for management views. This function
/// never mutates the term set or its order.
///
/// [`glossary_fingerprint`]: super::glossary_fingerprint
pub fn glossary_terms(
    connection: &Connection,
    source_lang: &Lang,
    target_lang: &Lang,
    enabled_only: bool,
) -> Result<Vec<GlossaryTerm>, StoreError> {
    let sql = if enabled_only {
        format!(
            "SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term
             WHERE source_lang = ?1 AND target_lang = ?2 AND enabled = 1 ORDER BY id"
        )
    } else {
        format!(
            "SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term
             WHERE source_lang = ?1 AND target_lang = ?2 ORDER BY id"
        )
    };
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query(params![source_lang.as_str(), target_lang.as_str()])?;
    let mut terms = Vec::new();
    while let Some(row) = rows.next()? {
        terms.push(row_to_glossary_term(row)?);
    }
    Ok(terms)
}
