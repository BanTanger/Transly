//! `read_text_range` (§2.9). Offsets count Unicode scalars; `max_bytes` bounds
//! the unescaped UTF-8 chunk, and the encoded JSON response also stays within
//! the 768 KiB page budget. Scalars are never split or truncated.

use rusqlite::{params, OptionalExtension};
use transly_core::{Id, TextEntityKind, TextRange, Validate};

use crate::database::StoreError;

use super::pagination::PAGE_UTF8_BUDGET;

pub const MIN_RANGE_BYTES: usize = 4;
pub const MAX_RANGE_BYTES: usize = 262_144;

fn history_field(field: &str) -> Option<(usize, bool)> {
    let rest = field.strip_prefix("items.")?;
    let (ordinal, tail) = rest.split_once('.')?;
    if tail != "source" && tail != "target" {
        return None;
    }
    Some((ordinal.parse().ok()?, tail == "target"))
}

fn build_range(
    text: &str,
    offset: u32,
    max_bytes: usize,
    version: u32,
) -> Result<TextRange, StoreError> {
    let total_scalars = u32::try_from(text.chars().count())
        .map_err(|_| StoreError::InvalidArgument("text has too many scalars"))?;
    if offset > total_scalars {
        return Err(StoreError::InvalidArgument("offset is past the end of the text"));
    }
    let offset = offset as usize;
    let mut consumed = 0usize;
    let mut bytes = 0usize;
    for character in text.chars().skip(offset) {
        let length = character.len_utf8();
        if bytes + length > max_bytes {
            break;
        }
        bytes += length;
        consumed += 1;
    }

    let make = |count: usize| -> Result<TextRange, StoreError> {
        let chunk: String = text.chars().skip(offset).take(count).collect();
        let next = offset + count;
        let next_offset = if next < total_scalars as usize {
            Some(u32::try_from(next).map_err(|_| StoreError::InvalidArgument("offset"))?)
        } else {
            None
        };
        let range = TextRange {
            text: chunk,
            next_offset,
            total_scalars,
            version,
        };
        range
            .validate()
            .map_err(|code| StoreError::InvalidEntity {
                entity: "text_range",
                code,
            })?;
        Ok(range)
    };

    let mut range = make(consumed)?;
    if serde_json::to_vec(&range)?.len() > PAGE_UTF8_BUDGET {
        let mut low = 0usize;
        let mut high = consumed;
        while low < high {
            let middle = (low + high + 1) / 2;
            let candidate = make(middle)?;
            if serde_json::to_vec(&candidate)?.len() <= PAGE_UTF8_BUDGET {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        range = make(low)?;
    }
    if serde_json::to_vec(&range)?.len() > PAGE_UTF8_BUDGET {
        return Err(StoreError::InvalidArgument(
            "a single scalar exceeds the encoded range budget",
        ));
    }
    Ok(range)
}

pub fn read_text_range(
    connection: &rusqlite::Connection,
    entity_kind: TextEntityKind,
    entity_id: &Id,
    field: &str,
    version: u32,
    offset: u32,
    max_bytes: usize,
) -> Result<TextRange, StoreError> {
    if !(MIN_RANGE_BYTES..=MAX_RANGE_BYTES).contains(&max_bytes) {
        return Err(StoreError::InvalidArgument(
            "max_bytes must be 4..=262144",
        ));
    }
    match entity_kind {
        TextEntityKind::Segment => {
            if field != "source_text" {
                return Err(StoreError::InvalidArgument(
                    "segment text field must be source_text",
                ));
            }
            let row = connection
                .query_row(
                    "SELECT source_text, source_revision FROM segment WHERE id = ?1",
                    params![entity_id.as_str()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            let Some((text, source_revision)) = row else {
                return Err(StoreError::NotFound("segment"));
            };
            let source_revision = u32::try_from(source_revision)
                .map_err(|_| StoreError::Corrupt("segment.source_revision".into()))?;
            if source_revision != version {
                return Err(StoreError::RevisionConflict);
            }
            build_range(&text, offset, max_bytes, version)
        }
        TextEntityKind::Translation => {
            if field != "text" {
                return Err(StoreError::InvalidArgument(
                    "translation text field must be text",
                ));
            }
            let row = connection
                .query_row(
                    "SELECT text, version FROM translation WHERE id = ?1",
                    params![entity_id.as_str()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            let Some((text, stored_version)) = row else {
                return Err(StoreError::NotFound("translation"));
            };
            let stored_version = u32::try_from(stored_version)
                .map_err(|_| StoreError::Corrupt("translation.version".into()))?;
            if stored_version != version {
                return Err(StoreError::RevisionConflict);
            }
            build_range(&text, offset, max_bytes, version)
        }
        TextEntityKind::History => {
            if version != 1 {
                return Err(StoreError::RevisionConflict);
            }
            let Some((ordinal, target)) = history_field(field) else {
                return Err(StoreError::InvalidArgument("unsupported history field"));
            };
            let snapshot_json: String = connection
                .query_row(
                    "SELECT snapshot_json FROM history_entry WHERE id = ?1",
                    params![entity_id.as_str()],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(StoreError::NotFound("history_entry"))?;
            let snapshot: transly_core::HistorySnapshot = serde_json::from_str(&snapshot_json)?;
            let item = snapshot
                .items
                .get(ordinal)
                .ok_or(StoreError::NotFound("history_item"))?;
            let text = if target {
                item.target
                    .as_deref()
                    .ok_or(StoreError::InvalidArgument("history item has no target"))?
            } else {
                item.source.as_str()
            };
            build_range(text, offset, max_bytes, 1)
        }
    }
}
