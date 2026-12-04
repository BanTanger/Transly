//! Stale-reason computation. Staleness is derived at read time from the source
//! revision, context revisions, the live glossary fingerprint and the user's
//! current provider selection; no stale boolean is persisted.
//!
//! `execution_changed` compares the current per-quality selection fingerprint
//! against `Translation.provenance.requested_execution_fingerprint`, never
//! against the OOM-downgraded model that actually ran (`design/15-data-model.md`
//! §2.6). Missing, disabled or cleared selections make a model draft stale; a
//! user-authored version stays readable because its execution is not tied to a
//! provider selection.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{params_from_iter, Connection};
use serde_json::Value;
use sha2::{Digest as ShaDigest, Sha256};
use transly_core::{
    Digest, Lang, ModelMetadata, ProviderDefaults, ProviderKind, ProviderProfile, Quality,
    QualityOverrides, StaleReason, Translation, TranslationOrigin, TranslationParameters,
};

use crate::database::{
    rows::{
        row_to_asset, row_to_provider_profile, row_to_settings, SettingsRecord, ASSET_COLUMNS,
        PROVIDER_PROFILE_COLUMNS,
    },
    StoreError,
};

#[derive(Clone, Debug)]
struct CurrentExecution {
    profile: ProviderProfile,
    model: Option<ModelMetadata>,
}

#[derive(Clone, Debug)]
pub(crate) struct StaleInputs {
    pub revisions: HashMap<String, u32>,
    pub glossary: Digest,
    current: HashMap<Quality, Option<CurrentExecution>>,
}

fn placeholders(count: usize) -> String {
    (1..=count)
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn sha256(bytes: &[u8]) -> Digest {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        hex.push_str(&format!("{:02x}", *byte));
    }
    Digest::of_hex(&hex).expect("sha256 hex is a valid digest")
}

fn canonical(value: &BTreeMap<String, Value>) -> Digest {
    let bytes = serde_json::to_vec(value).expect("canonical JSON serializes");
    sha256(&bytes)
}

fn bytes(value: Option<&Digest>) -> Value {
    value
        .map(|digest| Value::String(digest.as_str().to_owned()))
        .unwrap_or(Value::Null)
}

/// `SHA256` over the canonical JSON of every enabled term for the language
/// pair, sorted by id. T10 must call this function rather than reimplement it.
///
/// The bytes hashed are the UTF-8 serialization of the sorted term array, using
/// the same canonical JSON convention as [`execution_fingerprint`].
pub fn glossary_fingerprint(
    connection: &Connection,
    source_lang: &Lang,
    target_lang: &Lang,
) -> Result<Digest, StoreError> {
    let mut statement = connection.prepare(
        "SELECT id, revision, source_lang, target_lang, source, target, match_mode,
                case_sensitive, note
         FROM glossary_term
         WHERE enabled = 1 AND source_lang = ?1 AND target_lang = ?2
         ORDER BY id",
    )?;
    let mut rows = statement.query(rusqlite::params![
        source_lang.as_str(),
        target_lang.as_str()
    ])?;
    let mut terms = Vec::new();
    while let Some(row) = rows.next()? {
        let revision: i64 = row.get(1)?;
        let mut term = BTreeMap::new();
        term.insert("id".to_owned(), Value::String(row.get::<_, String>(0)?));
        term.insert(
            "revision".to_owned(),
            Value::from(
                u32::try_from(revision)
                    .map_err(|_| StoreError::Corrupt("glossary_term.revision".into()))?,
            ),
        );
        term.insert(
            "source_lang".to_owned(),
            Value::String(row.get::<_, String>(2)?),
        );
        term.insert(
            "target_lang".to_owned(),
            Value::String(row.get::<_, String>(3)?),
        );
        term.insert("source".to_owned(), Value::String(row.get::<_, String>(4)?));
        term.insert("target".to_owned(), Value::String(row.get::<_, String>(5)?));
        term.insert(
            "match_mode".to_owned(),
            Value::String(row.get::<_, String>(6)?),
        );
        term.insert(
            "case_sensitive".to_owned(),
            Value::Bool(row.get::<_, i64>(7)? != 0),
        );
        term.insert("note".to_owned(), Value::String(row.get::<_, String>(8)?));
        terms.push(Value::Object(term.into_iter().collect()));
    }
    drop(rows);
    drop(statement);
    let bytes = serde_json::to_vec(&terms)?;
    Ok(sha256(&bytes))
}

/// Effective call parameters derived from a profile's defaults. Request-time
/// code and the stale check both use this function so the fingerprint cannot
/// drift from the parameters that will actually be sent.
///
/// The shape matches `Translation.provenance.parameters`; `max_tokens` and
/// `response_format` are not part of that contract and are guarded by
/// `provider_profile_revision` changing with any profile edit.
pub fn execution_parameters(defaults: &ProviderDefaults) -> TranslationParameters {
    TranslationParameters {
        temperature: defaults.temperature,
        top_p: None,
        top_k: None,
        thinking: defaults.thinking,
        effort: defaults.effort,
    }
}

/// `SHA256(canonical_json({...}))` for an execution configuration, as defined
/// by `docs/design/15-data-model.md` §2.6:
///
/// ```text
/// execution_fingerprint = SHA256(canonical_json({
///     provider_profile_id, provider_profile_revision,
///     model_manifest_hash_or_cloud_model,
///     model_file_hashes_sorted, runtime_version, template_hash,
///     effective_parameters, quality
/// }))
/// ```
///
/// `canonical_json` is the same convention as [`glossary_fingerprint`]: keys
/// sorted, UTF-8, no whitespace, finite numbers, absent values as JSON null.
/// `model_manifest_hash_or_cloud_model` is the local model's manifest hash or
/// the cloud `models.translate` label; `model_file_hashes_sorted` is the
/// lexicographically sorted set of local model file digests; `runtime_version`
/// comes from `ProviderProfile.runtime`. T10 must call this function (or record
/// a fingerprint it accepts) instead of defining its own hash shape.
pub fn execution_fingerprint(
    profile: &ProviderProfile,
    model: Option<&ModelMetadata>,
    template_hash: Option<&Digest>,
    parameters: &TranslationParameters,
    quality: Quality,
) -> Digest {
    let mut value = BTreeMap::new();
    value.insert(
        "provider_profile_id".to_owned(),
        Value::String(profile.id.as_str().to_owned()),
    );
    value.insert(
        "provider_profile_revision".to_owned(),
        Value::from(profile.revision),
    );
    let model_or_cloud = match profile.kind {
        ProviderKind::Local => model
            .map(|model| Value::String(model.manifest_hash.as_str().to_owned()))
            .unwrap_or(Value::Null),
        ProviderKind::Cloud => profile
            .models
            .translate
            .as_ref()
            .map(|label| Value::String(label.as_str().to_owned()))
            .unwrap_or(Value::Null),
    };
    value.insert("model_manifest_hash_or_cloud_model".to_owned(), model_or_cloud);
    let mut file_hashes: Vec<String> = model
        .map(|model| {
            model
                .files
                .iter()
                .map(|file| file.sha256.as_str().to_owned())
                .collect()
        })
        .unwrap_or_default();
    file_hashes.sort();
    value.insert(
        "model_file_hashes_sorted".to_owned(),
        Value::Array(file_hashes.into_iter().map(Value::String).collect()),
    );
    value.insert(
        "runtime_version".to_owned(),
        profile
            .runtime
            .as_ref()
            .map(|runtime| Value::String(runtime.runtime_version.as_str().to_owned()))
            .unwrap_or(Value::Null),
    );
    value.insert("template_hash".to_owned(), bytes(template_hash));
    let mut effective = BTreeMap::new();
    effective.insert(
        "temperature".to_owned(),
        Value::from(parameters.temperature),
    );
    effective.insert(
        "top_p".to_owned(),
        parameters
            .top_p
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    effective.insert(
        "top_k".to_owned(),
        parameters
            .top_k
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    effective.insert("thinking".to_owned(), Value::Bool(parameters.thinking));
    effective.insert(
        "effort".to_owned(),
        Value::String(parameters.effort.as_str().to_owned()),
    );
    value.insert(
        "effective_parameters".to_owned(),
        Value::Object(effective.into_iter().collect()),
    );
    value.insert(
        "quality".to_owned(),
        Value::String(quality.as_str().to_owned()),
    );
    canonical(&value)
}

fn quality_selection(
    overrides: Option<&QualityOverrides>,
    default: &Option<transly_core::Id>,
    quality: Quality,
) -> Option<transly_core::Id> {
    let specific = overrides.and_then(|overrides| match quality {
        Quality::Fast => overrides.fast.clone(),
        Quality::Standard => overrides.standard.clone(),
        Quality::Refined => overrides.refined.clone(),
    });
    specific.or_else(|| default.clone())
}

fn load_revisions(
    connection: &Connection,
    ids: &BTreeSet<String>,
    revisions: &mut HashMap<String, u32>,
) -> Result<(), StoreError> {
    let ids: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| !revisions.contains_key(*id))
        .collect();
    for chunk in ids.chunks(500) {
        let sql = format!(
            "SELECT id, source_revision FROM segment WHERE id IN ({})",
            placeholders(chunk.len())
        );
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            let source_revision: i64 = row.get(1)?;
            let revision = u32::try_from(source_revision)
                .map_err(|_| StoreError::Corrupt("segment.source_revision".into()))?;
            revisions.insert(row.get::<_, String>(0)?, revision);
        }
    }
    Ok(())
}

fn read_settings(connection: &Connection) -> Result<Option<SettingsRecord>, StoreError> {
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

/// Loads every selection used by the page in three batched queries: settings,
/// provider profiles and model assets. No per-translation query is issued.
fn load_current_executions(
    connection: &Connection,
    settings: Option<&SettingsRecord>,
    qualities: &HashSet<Quality>,
) -> Result<HashMap<Quality, Option<CurrentExecution>>, StoreError> {
    let overrides = settings.map(|record| &record.value.quality_overrides);
    let default = settings.and_then(|record| record.default_provider_profile_id.clone());
    let selected: Vec<(Quality, Option<transly_core::Id>)> = qualities
        .iter()
        .map(|quality| (*quality, quality_selection(overrides, &default, *quality)))
        .collect();

    let profile_ids: BTreeSet<String> = selected
        .iter()
        .filter_map(|(_, id)| id.as_ref().map(|id| id.as_str().to_owned()))
        .collect();
    let profile_ids: Vec<&str> = profile_ids.iter().map(String::as_str).collect();
    let mut profiles = HashMap::new();
    for chunk in profile_ids.chunks(500) {
        let sql = format!(
            "SELECT {PROVIDER_PROFILE_COLUMNS} FROM provider_profile WHERE id IN ({})",
            placeholders(chunk.len())
        );
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            let profile = row_to_provider_profile(row)?;
            let id = profile.id.as_str().to_owned();
            profiles.insert(id, profile);
        }
    }

    let model_ids: BTreeSet<String> = profiles
        .values()
        .filter_map(|profile| profile.model_ref.as_ref())
        .map(|id| id.as_str().to_owned())
        .collect();
    let model_ids: Vec<&str> = model_ids.iter().map(String::as_str).collect();
    let mut models = HashMap::new();
    for chunk in model_ids.chunks(500) {
        let sql = format!(
            "SELECT {ASSET_COLUMNS} FROM asset WHERE id IN ({})",
            placeholders(chunk.len())
        );
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            let asset = row_to_asset(row)?;
            let asset_id = asset.id.as_str().to_owned();
            if let Some(model) = asset.metadata.model {
                models.insert(asset_id, model);
            }
        }
    }

    let mut current = HashMap::new();
    for (quality, id) in selected {
        let execution = id.as_ref().and_then(|id| {
            let profile = profiles.get(id.as_str())?;
            if !profile.enabled {
                return None;
            }
            let model = match profile.model_ref.as_ref() {
                Some(model_id) => Some(models.get(model_id.as_str())?.clone()),
                None => None,
            };
            Some(CurrentExecution {
                profile: profile.clone(),
                model,
            })
        });
        current.insert(quality, execution);
    }
    Ok(current)
}

pub(crate) fn load_stale_inputs(
    connection: &Connection,
    source_lang: &Lang,
    target_lang: &Lang,
    seed_revisions: HashMap<String, u32>,
    translations: &[&Translation],
) -> Result<StaleInputs, StoreError> {
    let mut revisions = seed_revisions;
    let mut needed: BTreeSet<String> = BTreeSet::new();
    let mut qualities = HashSet::new();
    for translation in translations {
        needed.insert(translation.segment_id.as_str().to_owned());
        for id in &translation.context.segment_ids {
            needed.insert(id.as_str().to_owned());
        }
        qualities.insert(translation.quality);
    }
    load_revisions(connection, &needed, &mut revisions)?;

    let glossary = glossary_fingerprint(connection, source_lang, target_lang)?;
    let settings = read_settings(connection)?;
    let current = load_current_executions(connection, settings.as_ref(), &qualities)?;

    Ok(StaleInputs {
        revisions,
        glossary,
        current,
    })
}

fn execution_changed(translation: &Translation, inputs: &StaleInputs) -> bool {
    if translation.origin == TranslationOrigin::User {
        return false;
    }
    let Some(Some(execution)) = inputs.current.get(&translation.quality) else {
        return true;
    };
    let parameters = execution_parameters(&execution.profile.defaults);
    let current = execution_fingerprint(
        &execution.profile,
        execution.model.as_ref(),
        translation.provenance.template_hash.as_ref(),
        &parameters,
        translation.quality,
    );
    current != translation.provenance.requested_execution_fingerprint
}

pub(crate) fn translation_stale_reasons(
    source_revision: u32,
    translation: &Translation,
    inputs: &StaleInputs,
) -> Vec<StaleReason> {
    let mut reasons = Vec::new();
    if translation.source_revision != source_revision {
        reasons.push(StaleReason::SourceChanged);
    }
    let context_changed = translation
        .context
        .segment_ids
        .iter()
        .zip(translation.context.source_revisions.iter())
        .any(|(id, revision)| inputs.revisions.get(id.as_str()) != Some(revision));
    if context_changed {
        reasons.push(StaleReason::ContextChanged);
    }
    if inputs.glossary != translation.glossary_fingerprint {
        reasons.push(StaleReason::GlossaryChanged);
    }
    if execution_changed(translation, inputs) {
        reasons.push(StaleReason::ExecutionChanged);
    }
    reasons
}
