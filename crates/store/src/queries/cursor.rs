//! Opaque pagination cursors. Each kind binds exactly the scope it pages:
//!
//! - `Segment`: document id, document revision and the last `(ordinal, id)`.
//! - `TextBlock`: document id, parent segment id, document revision and the
//!   last `(ordinal, id)`.
//! - `Warning`: job id, job `event_seq` and the last warning index. The
//!   document id is carried in the payload but is not part of the check.
//! - `HistoryItem`: history entry id, snapshot hash and the last ordinal.
//!
//! Any mismatch is `CURSOR_STALE`; cursors never silently narrow to a
//! different parent or revision.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::database::StoreError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CursorKind {
    Segment,
    TextBlock,
    Warning,
    HistoryItem,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CursorPayload {
    v: u8,
    kind: CursorKind,
    document_id: String,
    parent_id: String,
    revision: u64,
    last_ordinal: u64,
    last_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event_seq: Option<u64>,
}

fn encode(payload: &CursorPayload) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(payload).expect("cursor payload serializes"))
}

fn decode(cursor: &str) -> Result<CursorPayload, StoreError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| StoreError::InvalidArgument("invalid cursor encoding"))?;
    let payload: CursorPayload = serde_json::from_slice(&bytes)
        .map_err(|_| StoreError::InvalidArgument("invalid cursor payload"))?;
    if payload.v != 1 {
        return Err(StoreError::InvalidArgument("unsupported cursor version"));
    }
    Ok(payload)
}

fn stale() -> StoreError {
    StoreError::CursorStale
}

fn ordinal(value: u64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| StoreError::InvalidArgument("cursor ordinal"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SegmentPosition {
    pub last_ordinal: u32,
    pub last_id: String,
}

pub(crate) fn encode_segment_cursor(
    document_id: &str,
    revision: u32,
    last_ordinal: u32,
    last_id: &str,
) -> String {
    encode(&CursorPayload {
        v: 1,
        kind: CursorKind::Segment,
        document_id: document_id.to_owned(),
        parent_id: document_id.to_owned(),
        revision: u64::from(revision),
        last_ordinal: u64::from(last_ordinal),
        last_id: last_id.to_owned(),
        snapshot_hash: None,
        event_seq: None,
    })
}

pub(crate) fn decode_segment_cursor(
    cursor: &str,
    document_id: &str,
    revision: u32,
) -> Result<SegmentPosition, StoreError> {
    let payload = decode(cursor)?;
    if payload.kind != CursorKind::Segment
        || payload.document_id != document_id
        || payload.parent_id != document_id
        || payload.revision != u64::from(revision)
    {
        return Err(stale());
    }
    Ok(SegmentPosition {
        last_ordinal: ordinal(payload.last_ordinal)?,
        last_id: payload.last_id,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextBlockPosition {
    pub last_ordinal: u32,
    pub last_id: String,
}

pub(crate) fn encode_text_block_cursor(
    document_id: &str,
    segment_id: &str,
    revision: u32,
    last_ordinal: u32,
    last_id: &str,
) -> String {
    encode(&CursorPayload {
        v: 1,
        kind: CursorKind::TextBlock,
        document_id: document_id.to_owned(),
        parent_id: segment_id.to_owned(),
        revision: u64::from(revision),
        last_ordinal: u64::from(last_ordinal),
        last_id: last_id.to_owned(),
        snapshot_hash: None,
        event_seq: None,
    })
}

pub(crate) fn decode_text_block_cursor(
    cursor: &str,
    document_id: &str,
    segment_id: &str,
    revision: u32,
) -> Result<TextBlockPosition, StoreError> {
    let payload = decode(cursor)?;
    if payload.kind != CursorKind::TextBlock
        || payload.document_id != document_id
        || payload.parent_id != segment_id
        || payload.revision != u64::from(revision)
    {
        return Err(stale());
    }
    Ok(TextBlockPosition {
        last_ordinal: ordinal(payload.last_ordinal)?,
        last_id: payload.last_id,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WarningPosition {
    pub last_index: u64,
}

pub(crate) fn encode_warning_cursor(
    job_id: &str,
    document_id: Option<&str>,
    event_seq: u64,
    last_index: u64,
) -> String {
    encode(&CursorPayload {
        v: 1,
        kind: CursorKind::Warning,
        document_id: document_id.unwrap_or_default().to_owned(),
        parent_id: job_id.to_owned(),
        revision: 0,
        last_ordinal: last_index,
        last_id: String::new(),
        snapshot_hash: None,
        event_seq: Some(event_seq),
    })
}

pub(crate) fn decode_warning_cursor(
    cursor: &str,
    job_id: &str,
    event_seq: u64,
) -> Result<WarningPosition, StoreError> {
    let payload = decode(cursor)?;
    if payload.kind != CursorKind::Warning
        || payload.parent_id != job_id
        || payload.event_seq != Some(event_seq)
    {
        return Err(stale());
    }
    Ok(WarningPosition {
        last_index: payload.last_ordinal,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryPosition {
    pub last_ordinal: u32,
    pub last_id: String,
}

pub(crate) fn encode_history_cursor(
    history_id: &str,
    snapshot_hash: &str,
    last_ordinal: u32,
) -> String {
    encode(&CursorPayload {
        v: 1,
        kind: CursorKind::HistoryItem,
        document_id: history_id.to_owned(),
        parent_id: history_id.to_owned(),
        revision: 1,
        last_ordinal: u64::from(last_ordinal),
        last_id: String::new(),
        snapshot_hash: Some(snapshot_hash.to_owned()),
        event_seq: None,
    })
}

pub(crate) fn decode_history_cursor(
    cursor: &str,
    history_id: &str,
    snapshot_hash: &str,
) -> Result<HistoryPosition, StoreError> {
    let payload = decode(cursor)?;
    if payload.kind != CursorKind::HistoryItem
        || payload.parent_id != history_id
        || payload.snapshot_hash.as_deref() != Some(snapshot_hash)
    {
        return Err(stale());
    }
    Ok(HistoryPosition {
        last_ordinal: ordinal(payload.last_ordinal)?,
        last_id: payload.last_id,
    })
}
