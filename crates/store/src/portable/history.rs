//! History snapshots and the searchable history projection (§2.6, §2.10).
//!
//! A `HistoryEntry` is an immutable text snapshot. Imported entries carry
//! `document_id = NULL`, so they can be read through
//! [`list_history_items`](crate::queries::list_history_items) and
//! `read_text_range` but never resume a Job or reference a Document or Asset.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use transly_core::{
    Digest, DocumentKind, HistoryEntry, HistoryExportFile, HistorySnapshot, Id, Label, Time,
};

use crate::database::rows::{row_to_history_entry, HISTORY_ENTRY_COLUMNS};
use crate::database::{Database, StoreError, WriterTx};
use crate::portable::{
    canonical_digest, check_field, new_id, now_time, parse_checked, MAX_RECORDS,
};

/// The first screen of the searchable history overlay: at most six rows and no
/// pagination or bulk actions (§2.9).
pub const HISTORY_FIRST_SCREEN: usize = 6;

/// The §2.9 `HistorySummary` projection: identity and a title, never the
/// snapshot body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistorySummary {
    pub id: Id,
    pub kind: DocumentKind,
    pub title: Label,
    pub saved_at: Time,
    pub item_count: u32,
    pub snapshot_hash: Digest,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HistoryImportReport {
    pub inserted: u32,
    pub unchanged: u32,
}

/// `SHA256(canonical_json({kind, title, snapshot}))`. This is the single
/// identity used for dedup and import; saving code (T21/T33) must record this
/// exact digest, and import never trusts a file's own `snapshot_hash`.
pub fn history_snapshot_digest(
    kind: DocumentKind,
    title: &Label,
    snapshot: &HistorySnapshot,
) -> Digest {
    let mut map = BTreeMap::new();
    map.insert("kind".to_owned(), serde_json::json!(kind.as_str()));
    map.insert("title".to_owned(), serde_json::json!(title.as_str()));
    map.insert(
        "snapshot".to_owned(),
        serde_json::to_value(snapshot).expect("snapshot serializes"),
    );
    canonical_digest(&serde_json::Value::Object(map.into_iter().collect()))
}

// ---------------------------------------------------------------------------
// Export / parse / import
// ---------------------------------------------------------------------------

/// Export every stored entry, most recent first, with the foreign key stripped
/// so a portable file carries no local Document identity.
pub fn export_history(db: &Database) -> Result<HistoryExportFile, StoreError> {
    let entries = db.read(all_entries)?;
    Ok(HistoryExportFile {
        schema_version: 1,
        kind: transly_core::ExportKindHistory::History,
        exported_at: now_time(),
        data: entries,
    })
}

/// Parse and fully validate a history file. Every entry's `snapshot_hash` is
/// recomputed and the file is rejected when it does not match, so a tampered or
/// stale hash cannot smuggle a duplicate.
pub fn parse_history(bytes: &[u8]) -> Result<HistoryExportFile, StoreError> {
    let file: HistoryExportFile = parse_checked(bytes, "history")?;
    if file.data.len() > MAX_RECORDS {
        return Err(StoreError::InvalidArgument("too many history entries"));
    }
    for entry in &file.data {
        check_field(entry.title.as_str(), "history_entry")?;
        for item in &entry.snapshot.items {
            check_field(&item.source, "history_entry")?;
            if let Some(target) = &item.target {
                check_field(target, "history_entry")?;
            }
        }
        let recomputed = history_snapshot_digest(entry.kind, &entry.title, &entry.snapshot);
        if recomputed != entry.snapshot_hash {
            return Err(StoreError::InvalidArgument("history snapshot_hash mismatch"));
        }
    }
    Ok(file)
}

/// Idempotent merge by recomputed `snapshot_hash`. An entry whose hash is
/// already present is skipped; a new entry is imported with `document_id =
/// NULL` and a fresh id when the file's id collides with a different snapshot.
pub fn import_history(
    db: &Database,
    file: HistoryExportFile,
) -> Result<HistoryImportReport, StoreError> {
    let entries = file.data;
    db.write(move |tx| {
        let mut report = HistoryImportReport::default();
        for imported in entries {
            let hash = history_snapshot_digest(imported.kind, &imported.title, &imported.snapshot);
            if lookup_by_hash(tx, &hash)?.is_some() {
                report.unchanged += 1;
                continue;
            }
            let id = fresh_id(tx, &imported.id)?;
            let mut local = imported.clone();
            local.id = id;
            local.document_id = None;
            local.snapshot_hash = hash;
            tx.insert_history_entry(&local)?;
            report.inserted += 1;
        }
        Ok(report)
    })
}

fn lookup_by_hash(tx: &WriterTx<'_>, hash: &Digest) -> Result<Option<Id>, StoreError> {
    let mut statement = tx
        .connection()
        .prepare("SELECT id FROM history_entry WHERE snapshot_hash = ?1")?;
    let mut rows = statement.query(rusqlite::params![hash.as_str()])?;
    match rows.next()? {
        Some(row) => Ok(Some(Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?)),
        None => Ok(None),
    }
}

/// A history id that does not collide with a different snapshot. The incoming
/// id is kept when it is free; otherwise a fresh UUIDv7 is assigned.
fn fresh_id(tx: &WriterTx<'_>, incoming: &Id) -> Result<Id, StoreError> {
    if tx.history_entry(incoming)?.is_none() {
        return Ok(incoming.clone());
    }
    Ok(new_id())
}

// ---------------------------------------------------------------------------
// Searchable projection
// ---------------------------------------------------------------------------

/// All entries, most recent first, with the snapshot body stripped.
fn all_entries(connection: &rusqlite::Connection) -> Result<Vec<HistoryEntry>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {HISTORY_ENTRY_COLUMNS} FROM history_entry ORDER BY saved_at DESC, id"
    ))?;
    let mut rows = statement.query([])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let mut entry = row_to_history_entry(&row)?;
        entry.document_id = None;
        entries.push(entry);
    }
    Ok(entries)
}

/// The most recent entries matching a case-insensitive title substring, capped
/// at the first screen. `query` of `None` or empty returns the newest entries.
pub fn list_history(
    db: &Database,
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<HistorySummary>, StoreError> {
    let needle = query
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_lowercase());
    let limit = limit.min(HISTORY_FIRST_SCREEN);
    db.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT id, kind, title, saved_at, snapshot_hash,
                    json_array_length(snapshot_json, '$.items') AS item_count
             FROM history_entry ORDER BY saved_at DESC, id",
        )?;
        let mut rows = statement.query([])?;
        let mut summaries = Vec::new();
        while let Some(row) = rows.next()? {
            let title = row.get::<_, String>(2)?;
            if let Some(needle) = &needle {
                if !title.to_lowercase().contains(needle.as_str()) {
                    continue;
                }
            }
            let id = Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?;
            let kind = row.get::<_, String>(1)?;
            let saved_at = Time::try_from(row.get::<_, String>(3)?).map_err(StoreError::Corrupt)?;
            let snapshot_hash =
                Digest::try_from(row.get::<_, String>(4)?).map_err(StoreError::Corrupt)?;
            let item_count = u32::try_from(row.get::<_, i64>(5)?)
                .map_err(|_| StoreError::Corrupt("history item_count out of range".into()))?;
            summaries.push(HistorySummary {
                id,
                kind: serde_json::from_value(serde_json::Value::String(kind))
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                title: Label::try_from(title).map_err(StoreError::Corrupt)?,
                saved_at,
                item_count,
                snapshot_hash,
            });
            if summaries.len() >= limit {
                break;
            }
        }
        Ok(summaries)
    })
}
