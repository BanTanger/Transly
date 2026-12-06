//! Read-only queries the frozen store projections do not expose, plus the one
//! launcher visibility write.
//!
//! These run through `Database::read` (one deferred read transaction) and never
//! write, except `hide_job`, which records a removed task in `hidden_job`. They
//! exist because the app layer needs three things the T06 projection set stops
//! short of: every `Segment` entity in reading order, every translation version
//! of one segment, and Job identity/asset scans for recovery and export. Column
//! lists mirror `crates/store/migrations/0001_initial.sql`; a schema change is a
//! contract change and fails loudly here.

use serde::de::DeserializeOwned;
use transly_core::{Id, Lang, Segment, SegmentFlags, Time, TranslationOrigin};
use transly_store::{Database, StoreError};

#[derive(Clone, Debug)]
pub(crate) struct VersionRow {
    pub id: Id,
    pub version: u32,
    pub origin: TranslationOrigin,
    pub is_selected: bool,
    pub input_fingerprint: transly_core::Digest,
    pub execution_fingerprint: transly_core::Digest,
}

fn malformed(reason: &str) -> StoreError {
    StoreError::Corrupt(reason.to_owned())
}

fn enum_from_str<T: DeserializeOwned>(value: &str, field: &'static str) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|_| malformed(field))
}

/// All segments of one document in `(ordinal,id)` order with their full source
/// text. The IPC projection hides text above 4 KiB behind a `text_ref`; planning
/// and fingerprinting need the bytes.
pub(crate) fn segment_entities(
    database: &Database,
    document_id: &Id,
) -> Result<Vec<Segment>, StoreError> {
    let document_id = document_id.clone();
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT id, document_id, ordinal, kind, source_text, source_lang,
                    source_revision, origin_key, translatable, flags_json, created_at, updated_at
             FROM segment WHERE document_id = ?1 ORDER BY ordinal, id",
        )?;
        let mut rows = statement.query([document_id.as_str()])?;
        let mut segments = Vec::new();
        while let Some(row) = rows.next()? {
            let flags_json: String = row.get(9)?;
            let flags: SegmentFlags =
                serde_json::from_str(&flags_json).map_err(|_| malformed("segment.flags"))?;
            let source_revision: i64 = row.get(6)?;
            segments.push(Segment {
                id: Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?,
                document_id: Id::try_from(row.get::<_, String>(1)?)
                    .map_err(StoreError::Corrupt)?,
                ordinal: u32::try_from(row.get::<_, i64>(2)?)
                    .map_err(|_| malformed("segment.ordinal"))?,
                kind: enum_from_str(&row.get::<_, String>(3)?, "segment.kind")?,
                source_text: row.get(4)?,
                source_lang: Lang::try_from(row.get::<_, String>(5)?)
                    .map_err(StoreError::Corrupt)?,
                source_revision: u32::try_from(source_revision)
                    .map_err(|_| malformed("segment.source_revision"))?,
                origin_key: transly_core::Label::try_from(row.get::<_, String>(7)?)
                    .map_err(StoreError::Corrupt)?,
                translatable: row.get::<_, i64>(8)? != 0,
                flags,
                created_at: Time::try_from(row.get::<_, String>(10)?)
                    .map_err(StoreError::Corrupt)?,
                updated_at: Time::try_from(row.get::<_, String>(11)?)
                    .map_err(StoreError::Corrupt)?,
            });
        }
        Ok(segments)
    })
}

/// Every version of one segment for the document target language.
pub(crate) fn translations_for_segment(
    database: &Database,
    segment_id: &Id,
    target_lang: &Lang,
) -> Result<Vec<VersionRow>, StoreError> {
    let segment_id = segment_id.clone();
    let target_lang = target_lang.clone();
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT id, version, origin, is_selected, input_fingerprint, execution_fingerprint
             FROM translation WHERE segment_id = ?1 AND target_lang = ?2 ORDER BY version",
        )?;
        let mut rows = statement.query([segment_id.as_str(), target_lang.as_str()])?;
        let mut versions = Vec::new();
        while let Some(row) = rows.next()? {
            let version: i64 = row.get(1)?;
            versions.push(VersionRow {
                id: Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?,
                version: u32::try_from(version)
                    .map_err(|_| malformed("translation.version"))?,
                origin: enum_from_str(&row.get::<_, String>(2)?, "translation.origin")?,
                is_selected: row.get::<_, i64>(3)? != 0,
                input_fingerprint: transly_core::Digest::try_from(row.get::<_, String>(4)?)
                    .map_err(StoreError::Corrupt)?,
                execution_fingerprint: transly_core::Digest::try_from(row.get::<_, String>(5)?)
                    .map_err(StoreError::Corrupt)?,
            });
        }
        Ok(versions)
    })
}

pub(crate) fn max_version(
    database: &Database,
    segment_id: &Id,
    target_lang: &Lang,
) -> Result<u32, StoreError> {
    let segment_id = segment_id.clone();
    let target_lang = target_lang.clone();
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT COALESCE(MAX(version), 0) FROM translation
             WHERE segment_id = ?1 AND target_lang = ?2",
        )?;
        let mut rows = statement.query([segment_id.as_str(), target_lang.as_str()])?;
        let value: i64 = match rows.next()? {
            Some(row) => row.get(0)?,
            None => 0,
        };
        u32::try_from(value).map_err(|_| malformed("translation.max_version"))
    })
}

/// `(asset_id, relative_path)` for every `job_temp` asset still owned by a Job.
/// Cleanup deletes the file through the data-root layout and then the row.
pub(crate) fn job_temp_assets(
    database: &Database,
    job_id: &Id,
) -> Result<Vec<(Id, String)>, StoreError> {
    let job_id = job_id.clone();
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT id, relative_path FROM asset
             WHERE job_id = ?1 AND retention = 'job_temp' ORDER BY id",
        )?;
        let mut rows = statement.query([job_id.as_str()])?;
        let mut assets = Vec::new();
        while let Some(row) = rows.next()? {
            assets.push((
                Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?,
                row.get(1)?,
            ));
        }
        Ok(assets)
    })
}

/// `(job_id, document_id)` for every unsaved speech recording: a `speech` Job
/// whose audio Asset is still `job_temp`. `retain_recording` promotes the Asset
/// to `persistent`, so an explicit save never appears here and survives the
/// exit sweep.
pub(crate) fn unsaved_recordings(
    database: &Database,
) -> Result<Vec<(Id, Id)>, StoreError> {
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT DISTINCT j.id, j.document_id FROM job j
             JOIN asset a ON a.job_id = j.id
             WHERE j.pipeline = 'speech' AND a.retention = 'job_temp' AND a.kind = 'audio'",
        )?;
        let mut rows = statement.query([])?;
        let mut recordings = Vec::new();
        while let Some(row) = rows.next()? {
            let job_id: Option<String> = row.get(0)?;
            let document_id: Option<String> = row.get(1)?;
            let (Some(job_id), Some(document_id)) = (job_id, document_id) else {
                continue;
            };
            recordings.push((
                Id::try_from(job_id).map_err(StoreError::Corrupt)?,
                Id::try_from(document_id).map_err(StoreError::Corrupt)?,
            ));
        }
        Ok(recordings)
    })
}

pub(crate) fn job_id_for_client_request(
    database: &Database,
    client_request_id: &Id,
) -> Result<Option<Id>, StoreError> {
    let client_request_id = client_request_id.clone();
    database.read(move |connection| {
        let mut statement =
            connection.prepare("SELECT id FROM job WHERE client_request_id = ?1")?;
        let mut rows = statement.query([client_request_id.as_str()])?;
        match rows.next()? {
            Some(row) => Ok(Some(
                Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?,
            )),
            None => Ok(None),
        }
    })
}

/// Latest Job for a document by creation time. Export and retranslate resolve
/// the document's current job through this.
pub(crate) fn latest_job_id(
    database: &Database,
    document_id: &Id,
) -> Result<Option<Id>, StoreError> {
    let document_id = document_id.clone();
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT id FROM job WHERE document_id = ?1
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )?;
        let mut rows = statement.query([document_id.as_str()])?;
        match rows.next()? {
            Some(row) => Ok(Some(
                Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?,
            )),
            None => Ok(None),
        }
    })
}

/// Non-terminal Jobs that still hold a document. A second text Job on the same
/// document would race translation version numbers, so creation rejects it.
pub(crate) fn active_job_count(
    database: &Database,
    document_id: &Id,
) -> Result<u32, StoreError> {
    let document_id = document_id.clone();
    database.read(move |connection| {
        let mut statement = connection.prepare(
            "SELECT COUNT(*) FROM job WHERE document_id = ?1
             AND state IN ('queued','running','waiting_resource','waiting_input','interrupted','cancelling')",
        )?;
        let mut rows = statement.query([document_id.as_str()])?;
        let value: i64 = match rows.next()? {
            Some(row) => row.get(0)?,
            None => 0,
        };
        u32::try_from(value).map_err(|_| malformed("job.active_count"))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JobCursor {
    pub updated_at: String,
    pub id: String,
}

const CURSOR_ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(crate) fn encode_cursor(cursor: &JobCursor) -> String {
    let raw = format!("{}\u{1f}{}", cursor.updated_at, cursor.id);
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let triple = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(CURSOR_ALPHABET[((triple >> (18 - 6 * index)) & 0x3f) as usize] as char);
            } else {
                break;
            }
        }
    }
    out
}

pub(crate) fn decode_cursor(value: &str) -> Result<JobCursor, StoreError> {
    let mut accum = 0u32;
    let mut bits = 0u32;
    let mut bytes = Vec::new();
    for byte in value.bytes() {
        let digit = CURSOR_ALPHABET
            .iter()
            .position(|candidate| *candidate == byte)
            .ok_or_else(|| malformed("cursor"))? as u32;
        accum = (accum << 6) | digit;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((accum >> bits) as u8);
        }
    }
    let raw = String::from_utf8(bytes).map_err(|_| malformed("cursor"))?;
    let (updated_at, id) = raw
        .split_once('\u{1f}')
        .ok_or_else(|| malformed("cursor"))?;
    if updated_at.is_empty() || id.is_empty() {
        return Err(malformed("cursor"));
    }
    Ok(JobCursor {
        updated_at: updated_at.to_owned(),
        id: id.to_owned(),
    })
}

/// Mark one Job hidden from `list_jobs`. The Job row, Document and artifacts
/// stay intact; only the launcher visibility changes.
pub(crate) fn hide_job(database: &Database, job_id: &Id) -> Result<(), StoreError> {
    let job_id = job_id.clone();
    let at = crate::jobs::util::now();
    database.write(move |tx| {
        tx.connection().execute(
            "INSERT OR IGNORE INTO hidden_job (job_id, hidden_at) VALUES (?1, ?2)",
            (job_id.as_str(), at.as_str()),
        )?;
        Ok(())
    })
}

/// One page of Job ids for `list_jobs`, ordered `(updated_at,id)` descending.
pub(crate) fn job_ids_page(
    database: &Database,
    document_id: Option<Id>,
    after: Option<JobCursor>,
    limit: u32,
) -> Result<(Vec<Id>, Option<JobCursor>), StoreError> {
    let limit = limit.clamp(1, 100);
    database.read(move |connection| {
        let document = document_id.as_ref().map(Id::as_str);
        let (after_updated, after_id) = match &after {
            Some(cursor) => (Some(cursor.updated_at.as_str()), Some(cursor.id.as_str())),
            None => (None, None),
        };
        let mut statement = connection.prepare(
            "SELECT id, updated_at FROM job
             WHERE (?1 IS NULL OR document_id = ?1)
               AND NOT EXISTS (
                 SELECT 1 FROM hidden_job hidden WHERE hidden.job_id = job.id
               )
               AND (?2 IS NULL OR updated_at < ?2 OR (updated_at = ?2 AND id < ?3))
             ORDER BY updated_at DESC, id DESC LIMIT ?4",
        )?;
        let mut rows = statement.query((
            document,
            after_updated,
            after_id,
            i64::from(limit) + 1,
        ))?;
        let mut ids = Vec::new();
        let mut last = None;
        while let Some(row) = rows.next()? {
            let id = Id::try_from(row.get::<_, String>(0)?).map_err(StoreError::Corrupt)?;
            let updated_at: String = row.get(1)?;
            last = Some(JobCursor {
                updated_at,
                id: id.as_str().to_owned(),
            });
            ids.push(id);
        }
        let next = if u32::try_from(ids.len()).unwrap_or(u32::MAX) > limit {
            ids.truncate(limit as usize);
            last
        } else {
            None
        };
        Ok((ids, next))
    })
}
