//! Row decoding. Every table is projected back through the frozen `transly-core`
//! serde types, so a stored JSON column can never become an arbitrary dictionary.

use rusqlite::Row;
use serde_json::Value;

use super::StoreError;
use transly_core::{
    Asset, Document, GlossaryTerm, HistoryEntry, Job, ProviderProfile, Segment, Settings,
    SubtitleCue, SubtitleCueSegment, TextBlock, Time, Translation, Id,
};

pub(crate) const DOCUMENT_COLUMNS: &str = "id, kind, title, source_lang, target_lang, \
    source_ref_json, source_fingerprint, revision, flags_json, metadata_json, created_at, updated_at";

pub(crate) const ASSET_COLUMNS: &str = "id, document_id, job_id, parent_asset_id, kind, retention, \
    relative_path, sha256, mime_type, byte_size, page_index, width_px, height_px, duration_ms, \
    metadata_json, created_at";

pub(crate) const PROVIDER_PROFILE_COLUMNS: &str = "id, name, kind, revision, enabled, protocol, \
    base_url, api_key_ref, auth_style, model_ref, models_json, capabilities_json, pricing_json, \
    limits_json, defaults_json, transport_json, headers_json, runtime_json, created_at, updated_at";

pub(crate) const SEGMENT_COLUMNS: &str = "id, document_id, ordinal, kind, source_text, source_lang, \
    source_revision, origin_key, translatable, flags_json, created_at, updated_at";

pub(crate) const TEXT_BLOCK_COLUMNS: &str = "id, segment_id, asset_id, page_index, ordinal, \
    container_path_json, source_start, source_end, bbox_json, polygon_json, writing_mode, \
    order_source, confidence, style_json, structure_json";

pub(crate) const TRANSLATION_COLUMNS: &str = "id, segment_id, target_lang, version, text, origin, \
    quality, provider_profile_id, provider_profile_revision, job_id, source_revision, \
    input_fingerprint, execution_fingerprint, glossary_fingerprint, context_json, provenance_json, \
    qa_json, is_selected, created_at";

pub(crate) const TRANSLATION_COLUMNS_T: &str = "t.id, t.segment_id, t.target_lang, t.version, \
    t.text, t.origin, t.quality, t.provider_profile_id, t.provider_profile_revision, t.job_id, \
    t.source_revision, t.input_fingerprint, t.execution_fingerprint, t.glossary_fingerprint, \
    t.context_json, t.provenance_json, t.qa_json, t.is_selected, t.created_at";

pub(crate) const SUBTITLE_CUE_COLUMNS: &str = "id, document_id, track_key, role, source, ordinal, \
    start_ms, end_ms, lines_json, speaker, alignment, fingerprint, settings_json";

pub(crate) const SUBTITLE_CUE_SEGMENT_COLUMNS: &str =
    "cue_id, segment_id, ordinal, translation_id, source_start, source_end, target_start, target_end";

pub(crate) const JOB_COLUMNS: &str = "id, document_id, pipeline, state, stage, attempt, generation, \
    client_request_id, idempotency_key, input_fingerprint, options_fingerprint, \
    provider_profile_id, provider_profile_revision, execution_fingerprint, execution_json, \
    options_json, checkpoint_json, progress_json, warnings_json, error_json, cancel_requested, \
    terminal_outcome, event_seq, created_at, updated_at, finished_at";

pub(crate) const GLOSSARY_TERM_COLUMNS: &str = "id, source_lang, target_lang, source, target, \
    match_mode, case_sensitive, note, enabled, revision, updated_at";

pub(crate) const HISTORY_ENTRY_COLUMNS: &str =
    "id, document_id, kind, title, snapshot_json, snapshot_hash, saved_at";

fn object(pairs: Vec<(&'static str, Value)>) -> Value {
    Value::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn text(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(Value::String(row.get::<_, String>(index)?))
}

/// Canonicalize a stored timestamp to the frozen `Time` shape (exactly three
/// fractional digits). Older builds wrote micro/nanosecond fractions; a row
/// written then must stay readable, or one legacy Job would hide the whole task
/// list behind a decode error. The value is truncated, never rounded.
pub(crate) fn canonical_time(value: String) -> String {
    let Some(t_position) = value.find('T') else {
        return value;
    };
    let Some(z_position) = value.rfind('Z') else {
        return value;
    };
    if z_position <= t_position {
        return value;
    }
    let head = &value[..z_position];
    match head.rfind('.') {
        Some(dot) if dot > t_position => {
            let fraction = &head[dot + 1..];
            if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
                return value;
            }
            let mut millis: String = fraction.chars().take(3).collect();
            while millis.len() < 3 {
                millis.push('0');
            }
            format!("{}.{}Z", &head[..dot], millis)
        }
        _ => format!("{head}.000Z"),
    }
}

fn time_text(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(Value::String(canonical_time(row.get::<_, String>(index)?)))
}

fn opt_time_text(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(match row.get::<_, Option<String>>(index)? {
        Some(value) => Value::String(canonical_time(value)),
        None => Value::Null,
    })
}

fn opt_text(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(match row.get::<_, Option<String>>(index)? {
        Some(value) => Value::String(value),
        None => Value::Null,
    })
}

fn integer(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(Value::from(row.get::<_, i64>(index)?))
}

fn opt_integer(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(match row.get::<_, Option<i64>>(index)? {
        Some(value) => Value::from(value),
        None => Value::Null,
    })
}

fn boolean(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(Value::Bool(row.get::<_, i64>(index)? != 0))
}

fn json_column(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    let raw: String = row.get(index)?;
    Ok(serde_json::from_str(&raw)?)
}

fn opt_json_column(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    Ok(match row.get::<_, Option<String>>(index)? {
        Some(raw) => serde_json::from_str(&raw)?,
        None => Value::Null,
    })
}

fn real(row: &Row<'_>, index: usize) -> Result<Value, StoreError> {
    let value: Option<f64> = row.get(index)?;
    Ok(match value {
        Some(value) => match serde_json::Number::from_f64(value) {
            Some(number) => Value::Number(number),
            None => Value::Null,
        },
        None => Value::Null,
    })
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, StoreError> {
    Ok(serde_json::from_value(value)?)
}

pub(crate) fn row_to_document(row: &Row<'_>) -> Result<Document, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("kind", text(row, 1)?),
        ("title", text(row, 2)?),
        ("source_lang", text(row, 3)?),
        ("target_lang", text(row, 4)?),
        ("source_ref", json_column(row, 5)?),
        ("source_fingerprint", text(row, 6)?),
        ("revision", integer(row, 7)?),
        ("flags", json_column(row, 8)?),
        ("metadata", json_column(row, 9)?),
        ("created_at", time_text(row, 10)?),
        ("updated_at", time_text(row, 11)?),
    ]))
}

pub(crate) fn row_to_asset(row: &Row<'_>) -> Result<Asset, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("document_id", opt_text(row, 1)?),
        ("job_id", opt_text(row, 2)?),
        ("parent_asset_id", opt_text(row, 3)?),
        ("kind", text(row, 4)?),
        ("retention", text(row, 5)?),
        ("relative_path", text(row, 6)?),
        ("sha256", opt_text(row, 7)?),
        ("mime_type", text(row, 8)?),
        ("byte_size", integer(row, 9)?),
        ("page_index", opt_integer(row, 10)?),
        ("width_px", opt_integer(row, 11)?),
        ("height_px", opt_integer(row, 12)?),
        ("duration_ms", opt_integer(row, 13)?),
        ("metadata", json_column(row, 14)?),
        ("created_at", time_text(row, 15)?),
    ]))
}

pub(crate) fn row_to_provider_profile(row: &Row<'_>) -> Result<ProviderProfile, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("name", text(row, 1)?),
        ("kind", text(row, 2)?),
        ("revision", integer(row, 3)?),
        ("enabled", boolean(row, 4)?),
        ("protocol", text(row, 5)?),
        ("base_url", opt_text(row, 6)?),
        ("api_key_ref", opt_text(row, 7)?),
        ("auth_style", text(row, 8)?),
        ("model_ref", opt_text(row, 9)?),
        ("models", json_column(row, 10)?),
        ("capabilities", json_column(row, 11)?),
        ("pricing", json_column(row, 12)?),
        ("limits", json_column(row, 13)?),
        ("defaults", json_column(row, 14)?),
        ("transport", json_column(row, 15)?),
        ("headers", json_column(row, 16)?),
        ("runtime", opt_json_column(row, 17)?),
        ("created_at", time_text(row, 18)?),
        ("updated_at", time_text(row, 19)?),
    ]))
}

pub(crate) fn row_to_segment(row: &Row<'_>) -> Result<Segment, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("document_id", text(row, 1)?),
        ("ordinal", integer(row, 2)?),
        ("kind", text(row, 3)?),
        ("source_text", text(row, 4)?),
        ("source_lang", text(row, 5)?),
        ("source_revision", integer(row, 6)?),
        ("origin_key", text(row, 7)?),
        ("translatable", boolean(row, 8)?),
        ("flags", json_column(row, 9)?),
        ("created_at", time_text(row, 10)?),
        ("updated_at", time_text(row, 11)?),
    ]))
}

pub(crate) fn row_to_text_block(row: &Row<'_>) -> Result<TextBlock, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("segment_id", text(row, 1)?),
        ("asset_id", opt_text(row, 2)?),
        ("page_index", opt_integer(row, 3)?),
        ("ordinal", integer(row, 4)?),
        ("container_path", json_column(row, 5)?),
        ("source_start", integer(row, 6)?),
        ("source_end", integer(row, 7)?),
        ("bbox", opt_json_column(row, 8)?),
        ("polygon", opt_json_column(row, 9)?),
        ("writing_mode", text(row, 10)?),
        ("order_source", text(row, 11)?),
        ("confidence", real(row, 12)?),
        ("style", json_column(row, 13)?),
        ("structure", json_column(row, 14)?),
    ]))
}

pub(crate) fn row_to_translation(row: &Row<'_>) -> Result<Translation, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("segment_id", text(row, 1)?),
        ("target_lang", text(row, 2)?),
        ("version", integer(row, 3)?),
        ("text", text(row, 4)?),
        ("origin", text(row, 5)?),
        ("quality", text(row, 6)?),
        ("provider_profile_id", opt_text(row, 7)?),
        ("provider_profile_revision", opt_integer(row, 8)?),
        ("job_id", opt_text(row, 9)?),
        ("source_revision", integer(row, 10)?),
        ("input_fingerprint", text(row, 11)?),
        ("execution_fingerprint", text(row, 12)?),
        ("glossary_fingerprint", text(row, 13)?),
        ("context", json_column(row, 14)?),
        ("provenance", json_column(row, 15)?),
        ("qa", json_column(row, 16)?),
        ("is_selected", boolean(row, 17)?),
        ("created_at", time_text(row, 18)?),
    ]))
}

pub(crate) fn row_to_subtitle_cue(row: &Row<'_>) -> Result<SubtitleCue, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("document_id", text(row, 1)?),
        ("track_key", text(row, 2)?),
        ("role", text(row, 3)?),
        ("source", opt_text(row, 4)?),
        ("ordinal", integer(row, 5)?),
        ("start_ms", integer(row, 6)?),
        ("end_ms", integer(row, 7)?),
        ("lines", json_column(row, 8)?),
        ("speaker", opt_text(row, 9)?),
        ("alignment", text(row, 10)?),
        ("fingerprint", text(row, 11)?),
        ("settings", json_column(row, 12)?),
    ]))
}

pub(crate) fn row_to_subtitle_cue_segment(row: &Row<'_>) -> Result<SubtitleCueSegment, StoreError> {
    decode(object(vec![
        ("cue_id", text(row, 0)?),
        ("segment_id", text(row, 1)?),
        ("ordinal", integer(row, 2)?),
        ("translation_id", opt_text(row, 3)?),
        ("source_start", integer(row, 4)?),
        ("source_end", integer(row, 5)?),
        ("target_start", opt_integer(row, 6)?),
        ("target_end", opt_integer(row, 7)?),
    ]))
}

pub(crate) fn row_to_job(row: &Row<'_>) -> Result<Job, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("document_id", opt_text(row, 1)?),
        ("pipeline", text(row, 2)?),
        ("state", text(row, 3)?),
        ("stage", text(row, 4)?),
        ("attempt", integer(row, 5)?),
        ("generation", integer(row, 6)?),
        ("client_request_id", text(row, 7)?),
        ("idempotency_key", text(row, 8)?),
        ("input_fingerprint", text(row, 9)?),
        ("options_fingerprint", text(row, 10)?),
        ("provider_profile_id", opt_text(row, 11)?),
        ("provider_profile_revision", opt_integer(row, 12)?),
        ("execution_fingerprint", text(row, 13)?),
        ("execution", json_column(row, 14)?),
        ("options", json_column(row, 15)?),
        ("checkpoint", json_column(row, 16)?),
        ("progress", json_column(row, 17)?),
        ("warnings", json_column(row, 18)?),
        ("error", opt_json_column(row, 19)?),
        ("cancel_requested", boolean(row, 20)?),
        ("terminal_outcome", opt_text(row, 21)?),
        ("event_seq", integer(row, 22)?),
        ("created_at", time_text(row, 23)?),
        ("updated_at", time_text(row, 24)?),
        ("finished_at", opt_time_text(row, 25)?),
    ]))
}

pub(crate) fn row_to_glossary_term(row: &Row<'_>) -> Result<GlossaryTerm, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("source_lang", text(row, 1)?),
        ("target_lang", text(row, 2)?),
        ("source", text(row, 3)?),
        ("target", text(row, 4)?),
        ("match_mode", text(row, 5)?),
        ("case_sensitive", boolean(row, 6)?),
        ("note", text(row, 7)?),
        ("enabled", boolean(row, 8)?),
        ("revision", integer(row, 9)?),
        ("updated_at", text(row, 10)?),
    ]))
}

pub(crate) fn row_to_history_entry(row: &Row<'_>) -> Result<HistoryEntry, StoreError> {
    decode(object(vec![
        ("id", text(row, 0)?),
        ("document_id", opt_text(row, 1)?),
        ("kind", text(row, 2)?),
        ("title", text(row, 3)?),
        ("snapshot", json_column(row, 4)?),
        ("snapshot_hash", text(row, 5)?),
        ("saved_at", time_text(row, 6)?),
    ]))
}

#[derive(Clone, Debug)]
pub struct SettingsRecord {
    pub revision: u32,
    pub default_provider_profile_id: Option<Id>,
    pub value: Settings,
    pub updated_at: Time,
}

pub(crate) fn row_to_settings(row: &Row<'_>) -> Result<SettingsRecord, StoreError> {
    let default_provider_profile_id = match row.get::<_, Option<String>>(1)? {
        Some(value) => Some(Id::try_from(value).map_err(StoreError::Corrupt)?),
        None => None,
    };
    Ok(SettingsRecord {
        revision: u32::try_from(row.get::<_, i64>(0)?)
            .map_err(|_| StoreError::Corrupt("settings.revision out of range".into()))?,
        default_provider_profile_id,
        value: serde_json::from_str(&row.get::<_, String>(2)?)?,
        updated_at: Time::try_from(canonical_time(row.get::<_, String>(3)?))
            .map_err(StoreError::Corrupt)?,
    })
}

#[cfg(test)]
mod tests {
    use super::canonical_time;

    fn time(value: &str) -> String {
        canonical_time(value.to_owned())
    }

    #[test]
    fn legacy_nanosecond_timestamps_become_canonical_milliseconds() {
        assert_eq!(
            time("2026-12-06T10:59:00.293926000Z"),
            "2026-12-06T10:59:00.293Z"
        );
        assert_eq!(
            time("2026-12-06T10:59:00.293Z"),
            "2026-12-06T10:59:00.293Z"
        );
        assert_eq!(
            time("2026-12-06T10:59:00.2Z"),
            "2026-12-06T10:59:00.200Z"
        );
        assert_eq!(
            time("2026-12-06T10:59:00Z"),
            "2026-12-06T10:59:00.000Z"
        );
    }

    #[test]
    fn a_malformed_timestamp_is_left_for_the_contract_to_reject() {
        assert_eq!(time("not-a-time"), "not-a-time");
        assert_eq!(time("2026-12-06T10:59:00.abcZ"), "2026-12-06T10:59:00.abcZ");
    }
}
