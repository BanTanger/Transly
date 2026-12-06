//! Portable local-export files and glossary/history editing (§2.10, §2.6).
//!
//! Three JSON files (`settings`, `glossary`, `history`) are written one kind at
//! a time and share the `transly://schemas/local-export/v1` family from
//! `docs/design/15-data-model.md`. A file is parsed and validated in full
//! before any write; the merge itself is one serialized writer transaction, so
//! one invalid item rolls the whole file back.
//!
//! Imports never restore a Job, a source path, a cookie or a secret: settings
//! carry only the whitelisted portable fields, history snapshots are imported
//! with `document_id = NULL`, and glossary terms carry no machine state.

mod glossary;
mod history;

pub use glossary::{
    delete_glossary_term, export_glossary, import_glossary, list_glossary_terms,
    parse_glossary, upsert_glossary_term, GlossaryConflict, GlossaryImportReport,
};
pub use history::{
    export_history, history_snapshot_digest, import_history, list_history, parse_history,
    HistoryImportReport, HistorySummary, HISTORY_FIRST_SCREEN,
};

use std::collections::BTreeSet;

use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};

use transly_core::{
    Digest, Id, PortableSettings, Settings, SettingsExportFile, Time, Validate,
};

use crate::database::{Database, StoreError, WriterTx};

/// §2.10 engineering limits, not measured performance.
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_RECORDS: usize = 100_000;
pub const MAX_FIELD_BYTES: usize = 1024 * 1024;

/// `SHA256` over `canonical_json` (sorted keys, UTF-8, no whitespace). A
/// `BTreeMap` serializes in key order and `serde_json::to_vec` is compact, so
/// the convention is satisfied by construction, matching
/// [`glossary_fingerprint`](crate::queries::glossary_fingerprint).
pub(crate) fn canonical_digest(value: &serde_json::Value) -> Digest {
    let bytes = serde_json::to_vec(value).expect("canonical JSON serializes");
    sha256(&bytes)
}

pub(crate) fn sha256(bytes: &[u8]) -> Digest {
    Digest::of_hex(&format!("{:x}", Sha256::digest(bytes))).expect("sha256 hex")
}

pub(crate) fn now_time() -> Time {
    Time::try_from(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .expect("millisecond RFC3339 timestamp")
}

pub(crate) fn new_id() -> Id {
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("uuid v7")
}

/// `Settings` imported as a single `SettingsImportReport` (§2.10): only the
/// whitelisted portable fields are applied, so cloud state, Provider selection,
/// hotkeys and device choice never change.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct SettingsImportReport {
    pub revision: u32,
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Project the stored `Settings` onto the portable subset.
pub fn export_settings(db: &Database) -> Result<SettingsExportFile, StoreError> {
    let settings = read_settings(db)?;
    Ok(SettingsExportFile {
        schema_version: 1,
        kind: transly_core::ExportKindSettings::Settings,
        exported_at: now_time(),
        data: portable_settings(&settings),
    })
}

/// Parse and fully validate a settings file.
pub fn parse_settings(bytes: &[u8]) -> Result<SettingsExportFile, StoreError> {
    let file: SettingsExportFile = parse_checked(bytes, "settings")?;
    Ok(file)
}

/// Merge a parsed settings file into the store. `cloud_enabled`,
/// `history_enabled`, `quality_overrides`, `video_link`, `desktop` and the
/// default Provider selection are all preserved; only the six portable fields
/// are overwritten.
pub fn import_settings(
    db: &Database,
    file: SettingsExportFile,
) -> Result<SettingsImportReport, StoreError> {
    let portable = file.data;
    db.write(move |tx| {
        let (revision, default_provider, mut merged) = read_settings_in_tx(tx)?;
        merged.ui_language = portable.ui_language;
        merged.source_lang = portable.source_lang;
        merged.target_lang = portable.target_lang;
        merged.quality = portable.quality;
        merged.bilingual = portable.bilingual;
        merged.theme = portable.theme;
        let new_revision = revision.saturating_add(1).max(1);
        tx.write_settings(
            new_revision,
            default_provider.as_ref(),
            &merged,
            &now_time(),
        )?;
        Ok(SettingsImportReport {
            revision: new_revision,
        })
    })
}

fn portable_settings(settings: &Settings) -> PortableSettings {
    PortableSettings {
        ui_language: settings.ui_language.clone(),
        source_lang: settings.source_lang.clone(),
        target_lang: settings.target_lang.clone(),
        quality: settings.quality,
        bilingual: settings.bilingual,
        theme: settings.theme,
    }
}

pub(crate) fn read_settings(db: &Database) -> Result<Settings, StoreError> {
    db.read(|connection| {
        let mut statement = connection.prepare(
            "SELECT value_json FROM settings WHERE id = 1",
        )?;
        let mut rows = statement.query([])?;
        match rows.next()? {
            Some(row) => {
                let value: String = row.get(0)?;
                Ok(serde_json::from_str(&value)?)
            }
            None => Ok(Settings::default()),
        }
    })
}

/// The current settings row, read inside the writer transaction. The row is the
/// one authoritative state; the default Provider selection is preserved.
pub(crate) fn read_settings_in_tx(
    tx: &WriterTx<'_>,
) -> Result<(u32, Option<Id>, Settings), StoreError> {
    let mut statement = tx.connection().prepare(
        "SELECT revision, default_provider_profile_id, value_json FROM settings WHERE id = 1",
    )?;
    let mut rows = statement.query([])?;
    match rows.next()? {
        Some(row) => {
            let revision = u32::try_from(row.get::<_, i64>(0)?)
                .map_err(|_| StoreError::Corrupt("settings.revision out of range".into()))?;
            let default_provider = match row.get::<_, Option<String>>(1)? {
                Some(value) => Some(Id::try_from(value).map_err(StoreError::Corrupt)?),
                None => None,
            };
            let value: String = row.get(2)?;
            Ok((revision, default_provider, serde_json::from_str(&value)?))
        }
        None => Ok((0, None, Settings::default())),
    }
}

// ---------------------------------------------------------------------------
// Shared parse / validation
// ---------------------------------------------------------------------------

/// Parse one export file, rejecting any oversized payload, duplicate JSON key,
/// unknown field, unsupported schema version or invalid item. The whole file is
/// validated before any write, so one invalid item rejects the entire import.
pub(crate) fn parse_checked<T>(bytes: &[u8], kind: &'static str) -> Result<T, StoreError>
where
    T: DeserializeOwned + Validate,
{
    if bytes.len() > MAX_FILE_BYTES {
        return Err(StoreError::InvalidArgument("portable file exceeds 64 MiB"));
    }
    reject_duplicate_keys(bytes)?;
    let value: T = serde_json::from_slice(bytes)
        .map_err(|_| StoreError::InvalidEntity { entity: kind, code: "INVALID_ARGUMENT" })?;
    value
        .validate()
        .map_err(|code| StoreError::InvalidEntity { entity: kind, code })?;
    Ok(value)
}

/// Reject a JSON document whose objects contain duplicate keys. `serde_json`
/// silently keeps the last value, so the canonical parse cannot see them; this
/// walk runs first and treats any duplicate key as a whole-file failure.
fn reject_duplicate_keys(bytes: &[u8]) -> Result<(), StoreError> {
    struct Check;

    impl<'de> Visitor<'de> for Check {
        type Value = ();

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON value without duplicate object keys")
        }

        fn visit_bool<E>(self, _: bool) -> Result<(), E> {
            Ok(())
        }
        fn visit_i64<E>(self, _: i64) -> Result<(), E> {
            Ok(())
        }
        fn visit_u64<E>(self, _: u64) -> Result<(), E> {
            Ok(())
        }
        fn visit_f64<E>(self, _: f64) -> Result<(), E> {
            Ok(())
        }
        fn visit_str<E>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
        fn visit_string<E>(self, _: String) -> Result<(), E> {
            Ok(())
        }
        fn visit_none<E>(self) -> Result<(), E> {
            Ok(())
        }
        fn visit_unit<E>(self) -> Result<(), E> {
            Ok(())
        }
        fn visit_some<D>(self, deserializer: D) -> Result<(), D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }
        fn visit_newtype_struct<D>(self, deserializer: D) -> Result<(), D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }
        fn visit_seq<A>(self, mut sequence: A) -> Result<(), A::Error>
        where
            A: SeqAccess<'de>,
        {
            while sequence.next_element_seed(Check)?.is_some() {}
            Ok(())
        }
        fn visit_map<A>(self, mut map: A) -> Result<(), A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut seen = BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !seen.insert(key) {
                    return Err(serde::de::Error::custom("duplicate JSON key"));
                }
                map.next_value_seed(Check)?;
            }
            Ok(())
        }
    }

    impl<'de> DeserializeSeed<'de> for Check {
        type Value = ();
        fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }
    }

    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    deserializer
        .deserialize_any(Check)
        .map_err(|_| StoreError::InvalidArgument("duplicate JSON key"))
}

/// Reject a single text field above the §2.10 limit.
pub(crate) fn check_field(value: &str, entity: &'static str) -> Result<(), StoreError> {
    if value.len() > MAX_FIELD_BYTES {
        return Err(StoreError::InvalidEntity {
            entity,
            code: "INVALID_ARGUMENT",
        });
    }
    Ok(())
}
