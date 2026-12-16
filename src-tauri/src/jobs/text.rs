//! Canonical Job creation, option resolution and fingerprinting.
//!
//! Creation is idempotent by `client_request_id`: a retry with the same
//! canonical fingerprints returns the same Job, a retry with different
//! parameters is `REVISION_CONFLICT`, and no second Document/Segment/Asset is
//! written. The source text is stored once as a persistent `text/plain` Asset so
//! a restart can re-run segmentation and every fingerprint stays reproducible.

use std::collections::BTreeMap;
use std::path::Path;

use transly_core::{
    Asset, AssetKind, AssetMetadata, AttemptReason, CaptureMethod, ContextMode, Digest,
    Document, DocumentFlags, DocumentKind, DocumentMetadata, DocumentSummary, ErrorCode, Id,
    InputRef, InputVideoRef, InputWebRef, Job, JobAttempt, JobAttemptParameters, JobCheckpoint, JobExecution,
    JobOptions, JobState, JobSummary, Lang, OutputFormat, Pipeline, Progress, ProgressUnit,
    ProviderDefaults, ProviderKind, ProviderProfile, Quality, ReadingDirection, Retention,
    Segment, SourceAssetTag, SourceCaptureTag, SourceRef, SourceVideoTag, SourceWebTag, Stage,
    Time,
    TranslationOrigin, VideoSourceRef,
};
use transly_runtime::llm::ProviderGate;
use transly_core::Validate;
use transly_runtime::llm::{ensure_route, TEMPLATE_VERSION};
use transly_store::{execution_fingerprint, execution_parameters};

use crate::jobs::error::JobFailure;
use crate::jobs::host::Host;
use crate::jobs::keywords::{keyword_rules_version, RULE_TABLE_VERSION};
use crate::jobs::store_ext;
use crate::jobs::types::{
    CreateAudioJobArgs, CreateImageJobArgs, CreateJobArgs, CreatePdfJobArgs, CreateSubtitleJobArgs,
    CreateTextJobArgs, CreateWebJobArgs, ExportDocumentArgs, JobIdArgs, OptionsArgs, RetranslateArgs,
};
use crate::jobs::util::{
    canonical_digest, label, new_id, now, sha256, sha256_str,
};

mod remote_image;
pub(crate) use remote_image::{resolve_link_preview, ImagePreview, PreviewArgs};

/// Largest accepted text capture input. Matches the frozen `SegmentUnit` bound
/// so a create never queues a block the segment stage must reject.
pub(crate) const MAX_TEXT_BYTES: usize = transly_core::MAX_SEGMENT_SOURCE_BYTES;

pub(crate) struct ResolvedOptions {
    pub options: JobOptions,
    pub profile: ProviderProfile,
    pub model: Option<transly_core::ModelMetadata>,
    pub parameters: transly_core::TranslationParameters,
    pub execution: Digest,
}

pub(crate) fn options_digest(options: &JobOptions) -> Digest {
    let value = serde_json::to_value(options).expect("options serialize");
    match value {
        serde_json::Value::Object(map) => {
            canonical_digest(&map.into_iter().collect::<BTreeMap<_, _>>())
        }
        _ => sha256(b"invalid options"),
    }
}

fn provider_defaults() -> ProviderDefaults {
    ProviderDefaults {
        temperature: 0.0,
        max_tokens: 1,
        thinking: false,
        effort: transly_core::EffortLevel::None,
        response_format: transly_core::ResponseFormat::None,
    }
}

/// Resolve the partial command options into the frozen `JobOptions`, the
/// selected provider profile and the requested execution fingerprint.
pub(crate) fn resolve_options(
    host: &Host,
    args: &OptionsArgs,
    source_lang: &Lang,
    document_target: Option<&Lang>,
) -> Result<ResolvedOptions, JobFailure> {
    // A fresh install has no Settings row yet; the canonical defaults are the
    // same value `settings_get` reports, so a first Job must not fail here.
    let record = host.db.get_settings().map_err(JobFailure::from)?;
    let settings = record
        .as_ref()
        .map(|record| record.value.clone())
        .unwrap_or_default();
    let quality = args.quality.unwrap_or(settings.quality);
    let target_lang = args
        .target_lang
        .clone()
        .or_else(|| document_target.cloned())
        .or_else(|| Some(settings.target_lang.clone()))
        .ok_or_else(|| JobFailure::invalid("options.target_lang"))?;
    if target_lang.is_unknown() {
        return Err(JobFailure::invalid("options.target_lang"));
    }
    if let Some(version) = args.pipeline_schema_version {
        if version != 1 {
            return Err(JobFailure::invalid("options.pipeline_schema_version"));
        }
    }
    let keyword_version = match &args.keyword_rules_version {
        Some(version) if version.as_str() != RULE_TABLE_VERSION => {
            return Err(JobFailure::invalid("options.keyword_rules_version"));
        }
        _ => keyword_rules_version(),
    };
    let mut selected_segment_ids = args.selected_segment_ids.clone().unwrap_or_default();
    let mut seen = std::collections::BTreeSet::new();
    selected_segment_ids.retain(|id| seen.insert(id.as_str().to_owned()));
    let rerun_nonce = match &args.rerun_nonce {
        Some(nonce) if nonce.is_empty() || nonce.len() > 128 => {
            return Err(JobFailure::invalid("options.rerun_nonce"));
        }
        Some(nonce) => Some(nonce.clone()),
        None => None,
    };

    let quality_override = match quality {
        Quality::Fast => settings.quality_overrides.fast.clone(),
        Quality::Standard => settings.quality_overrides.standard.clone(),
        Quality::Refined => settings.quality_overrides.refined.clone(),
    };
    let selected_id = args
        .provider_profile_id
        .clone()
        .or(quality_override)
        .or_else(|| record.as_ref().and_then(|r| r.default_provider_profile_id.clone()))
        .or_else(|| host.profile.as_ref().map(|profile| profile.id.clone()))
        .ok_or_else(|| {
            JobFailure::new(
                ErrorCode::ProviderDisabled,
                "error.provider_unselected",
                false,
            )
        })?;

    let profile = match host.profile.as_ref() {
        Some(profile) if profile.id == selected_id => profile.clone(),
        _ => host
            .db
            .get_provider_profile(&selected_id)
            .map_err(JobFailure::from)?,
    };
    if !profile.enabled {
        return Err(JobFailure::new(
            ErrorCode::ProviderDisabled,
            "error.provider_disabled",
            false,
        ));
    }
    let gate = ProviderGate {
        cloud_enabled: host.cloud_enabled_effective(),
        selected_profile_id: profile.id.clone(),
    };
    if profile.kind == ProviderKind::Cloud && !gate.cloud_enabled {
        return Err(JobFailure::new(
            ErrorCode::ProviderDisabled,
            "provider.cloud_disabled",
            false,
        ));
    }
    ensure_route(&profile, &gate).map_err(JobFailure::from)?;
    if profile.kind == ProviderKind::Cloud
        && profile.protocol.requires_credential_for(profile.auth_style)
        && host.resolve_credential(&profile).is_none()
    {
        return Err(JobFailure::new(
            ErrorCode::ProviderDisabled,
            "error.provider_missing_secret",
            false,
        ));
    }
    let model = match profile.model_ref.as_ref() {
        Some(model_id) => {
            let asset = host.db.get_asset(model_id).map_err(JobFailure::from)?;
            match asset.metadata.model {
                Some(model) => Some(model),
                None => {
                    return Err(JobFailure::new(
                        ErrorCode::ModelUnavailable,
                        "error.model_unavailable",
                        false,
                    ))
                }
            }
        }
        None => None,
    };
    if profile.kind == ProviderKind::Local && model.is_none() {
        return Err(JobFailure::new(
            ErrorCode::ModelUnavailable,
            "error.model_unavailable",
            false,
        ));
    }

    let parameters = execution_parameters(&profile.defaults);
    let template = transly_runtime::llm::prompt_template_sha256();
    let execution = execution_fingerprint(
        &profile,
        model.as_ref(),
        Some(&template),
        &parameters,
        quality,
    );

    let options = JobOptions {
        quality,
        target_lang,
        provider_profile_id: Some(profile.id.clone()),
        source_lang: Some(source_lang.clone()),
        output_format: args.output_format.unwrap_or(OutputFormat::None),
        bilingual: args.bilingual.unwrap_or(settings.bilingual),
        polish: args.polish.unwrap_or(false),
        allow_stale_user: args.allow_stale_user.unwrap_or(false),
        rerun_nonce,
        selected_segment_ids,
        keyword_rules_version: keyword_version,
        pipeline_schema_version: 1,
    };
    options
        .validate()
        .map_err(|_| JobFailure::invalid("options"))?;
    let _ = source_lang;
    Ok(ResolvedOptions {
        options,
        profile,
        model,
        parameters,
        execution,
    })
}

pub(crate) fn job_input_digest_for_text(
    host: &Host,
    source_text: &str,
    source_lang: &Lang,
    target_lang: &Lang,
) -> Result<Digest, JobFailure> {
    let glossary = host
        .db
        .glossary_fingerprint(source_lang, target_lang)
        .map_err(JobFailure::from)?;
    let mut value = BTreeMap::new();
    value.insert(
        "source_text".to_owned(),
        serde_json::Value::String(source_text.to_owned()),
    );
    value.insert(
        "source_lang".to_owned(),
        serde_json::Value::String(source_lang.as_str().to_owned()),
    );
    value.insert(
        "target_lang".to_owned(),
        serde_json::Value::String(target_lang.as_str().to_owned()),
    );
    value.insert(
        "glossary_fingerprint".to_owned(),
        serde_json::Value::String(glossary.as_str().to_owned()),
    );
    value.insert(
        "prompt_template_version".to_owned(),
        serde_json::Value::String(TEMPLATE_VERSION.to_owned()),
    );
    value.insert(
        "pipeline_schema_version".to_owned(),
        serde_json::Value::from(1u32),
    );
    Ok(canonical_digest(&value))
}

pub(crate) fn job_input_digest_for_document(
    host: &Host,
    document: &Document,
) -> Result<Digest, JobFailure> {
    let glossary = host
        .db
        .glossary_fingerprint(&document.source_lang, &document.target_lang)
        .map_err(JobFailure::from)?;
    let mut value = BTreeMap::new();
    value.insert(
        "document_id".to_owned(),
        serde_json::Value::String(document.id.as_str().to_owned()),
    );
    value.insert(
        "source_fingerprint".to_owned(),
        serde_json::Value::String(document.source_fingerprint.as_str().to_owned()),
    );
    value.insert(
        "document_revision".to_owned(),
        serde_json::Value::from(document.revision),
    );
    value.insert(
        "target_lang".to_owned(),
        serde_json::Value::String(document.target_lang.as_str().to_owned()),
    );
    value.insert(
        "glossary_fingerprint".to_owned(),
        serde_json::Value::String(glossary.as_str().to_owned()),
    );
    value.insert(
        "prompt_template_version".to_owned(),
        serde_json::Value::String(TEMPLATE_VERSION.to_owned()),
    );
    value.insert(
        "pipeline_schema_version".to_owned(),
        serde_json::Value::from(1u32),
    );
    Ok(canonical_digest(&value))
}

pub(crate) fn idempotency_digest(
    client_request_id: &Id,
    document_id: &Id,
    pipeline: Pipeline,
    input: &Digest,
    options: &Digest,
) -> Digest {
    let mut value = BTreeMap::new();
    value.insert(
        "client_request_id".to_owned(),
        serde_json::Value::String(client_request_id.as_str().to_owned()),
    );
    value.insert(
        "document_id".to_owned(),
        serde_json::Value::String(document_id.as_str().to_owned()),
    );
    value.insert(
        "pipeline".to_owned(),
        serde_json::Value::String(pipeline.as_str().to_owned()),
    );
    value.insert(
        "input_fingerprint".to_owned(),
        serde_json::Value::String(input.as_str().to_owned()),
    );
    value.insert(
        "options_fingerprint".to_owned(),
        serde_json::Value::String(options.as_str().to_owned()),
    );
    canonical_digest(&value)
}

fn initial_attempt(
    resolved: &ResolvedOptions,
    quality: Quality,
    reason: AttemptReason,
) -> JobAttempt {
    JobAttempt {
        attempt: 1,
        generation: 1,
        effective_fingerprint: resolved.execution.clone(),
        model_asset_id: resolved.profile.model_ref.clone(),
        model_manifest_hash: resolved.model.as_ref().map(|model| model.manifest_hash.clone()),
        model_file_hashes: resolved
            .model
            .as_ref()
            .map(|model| model.files.iter().map(|file| file.sha256.clone()).collect())
            .unwrap_or_default(),
        parameters: JobAttemptParameters {
            runtime: resolved.profile.runtime.clone(),
            defaults: resolved.profile.defaults.clone(),
            quality,
        },
        reason,
        committed_any: false,
    }
}

fn new_job(
    document_id: Id,
    client_request_id: Id,
    idempotency_key: Digest,
    input_fingerprint: Digest,
    options: &JobOptions,
    resolved: &ResolvedOptions,
    pipeline: Pipeline,
    stage: Stage,
    checkpoint_document_revision: Option<u32>,
    at: Time,
) -> Job {
    let options_fingerprint = options_digest(options);
    Job {
        id: new_id(),
        document_id: Some(document_id),
        pipeline,
        state: JobState::Queued,
        stage,
        attempt: 1,
        generation: 1,
        client_request_id,
        idempotency_key,
        input_fingerprint: input_fingerprint.clone(),
        options_fingerprint: options_fingerprint.clone(),
        provider_profile_id: Some(resolved.profile.id.clone()),
        provider_profile_revision: Some(resolved.profile.revision),
        execution_fingerprint: resolved.execution.clone(),
        execution: JobExecution {
            requested_fingerprint: resolved.execution.clone(),
            attempts: vec![initial_attempt(resolved, options.quality, AttemptReason::Initial)],
        },
        options: options.clone(),
        checkpoint: JobCheckpoint {
            version: 1,
            stage,
            input_fingerprint,
            options_fingerprint,
            document_revision: checkpoint_document_revision,
            committed_units: Vec::new(),
            asr: None,
            volatile_input_required: false,
        },
        progress: Progress {
            completed: 0,
            total: None,
            unit: ProgressUnit::Segment,
        },
        warnings: Vec::new(),
        error: None,
        cancel_requested: false,
        terminal_outcome: None,
        event_seq: 0,
        created_at: at.clone(),
        updated_at: at,
        finished_at: None,
    }
}

pub(crate) fn create_text_job(
    host: &Host,
    args: CreateTextJobArgs,
) -> Result<JobSummary, JobFailure> {
    let text = args.text;
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        return Err(JobFailure::invalid("text"));
    }
    let resolved = resolve_options(host, &args.options, &args.source_lang, None)?;
    let target_lang = resolved.options.target_lang.clone();
    let input_fingerprint =
        job_input_digest_for_text(host, &text, &args.source_lang, &target_lang)?;
    let options_fingerprint = options_digest(&resolved.options);
    let document_id = new_id();
    let idempotency_key = idempotency_digest(
        &args.client_request_id,
        &document_id,
        Pipeline::Capture,
        &input_fingerprint,
        &options_fingerprint,
    );

    if let Some(existing) = fetch_by_request(host, &args.client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }

    let asset_id = new_id();
    let relative_path = transly_store::Assets::asset_relative_path(&asset_id, "source.txt")
        .map_err(JobFailure::from)?;
    let staged = host
        .assets
        .prepare_bytes(&relative_path, text.as_bytes())
        .map_err(JobFailure::from)?;
    let bytes_hash = staged.sha256().clone();
    let bytes_size = staged.byte_size();
    let published = staged.rename().map_err(JobFailure::from)?;

    let created_at = now();
    let source_text = text.clone();
    let source_lang = args.source_lang.clone();
    let options = resolved.options.clone();
    let resolved_owned = ResolvedOptionsCopy::from(&resolved);
    let job = new_job(
        document_id.clone(),
        args.client_request_id.clone(),
        idempotency_key.clone(),
        input_fingerprint.clone(),
        &options,
        &resolved_owned.as_resolved(),
        Pipeline::Capture,
        Stage::Segment,
        Some(1),
        created_at.clone(),
    );
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Text,
        title: title_for(&source_text),
        source_lang: source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Asset(transly_core::AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: asset_id.clone(),
        }),
        source_fingerprint: sha256_str(&source_text),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("text.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: transly_core::AssetKind::Source,
        retention: transly_core::Retention::Persistent,
        relative_path,
        sha256: Some(bytes_hash),
        mime_type: "text/plain; charset=utf-8".to_owned(),
        byte_size: bytes_size,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: created_at.clone(),
    };

    let client_request_id = args.client_request_id.clone();
    let job_for_tx = job.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document)?;
            tx.insert_asset(&asset)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        let _ = std::fs::remove_file(published.absolute());
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

/// Create a subtitle Job from a local UTF-8 SRT file.
///
/// The product whitelist is one UTF-8 `.srt` file (T11); its cues travel as the
/// `segment` unit so the engine parses and splits them in one pass. The Job then
/// translates and, when the user asks for a file, exports SRT/ASS/VTT.
pub(crate) fn create_subtitle_job(
    host: &Host,
    args: CreateSubtitleJobArgs,
) -> Result<JobSummary, JobFailure> {
    let raw_path = args.srt_path.trim();
    if raw_path.is_empty() {
        return Err(JobFailure::invalid("srt_path"));
    }
    let source = Path::new(raw_path);
    if !source.is_file() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        ));
    }
    let is_srt = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("srt"))
        .unwrap_or(false);
    if !is_srt {
        return Err(JobFailure::invalid("subtitle.format"));
    }
    let bytes = std::fs::read(source).map_err(|_| {
        JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
    })?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(JobFailure::invalid("subtitle.size"));
    }
    let text = String::from_utf8(bytes.clone()).map_err(|_| JobFailure::invalid("subtitle.encoding"))?;
    if text.trim().is_empty() {
        return Err(JobFailure::invalid("subtitle.empty"));
    }
    let mut resolved =
        resolve_options(host, &args.options, &args.source_lang, args.target_lang.as_ref())?;
    // The engine selects the subtitle route by the requested artifact format, so
    // a subtitle Job always carries one. SRT is the product default; ASS/VTT are
    // explicit export requests.
    if resolved.options.output_format == OutputFormat::None {
        resolved.options.output_format = OutputFormat::Srt;
    }
    let target_lang = resolved.options.target_lang.clone();
    let input_fingerprint =
        job_input_digest_for_text(host, &text, &args.source_lang, &target_lang)?;
    let options_fingerprint = options_digest(&resolved.options);
    let document_id = new_id();
    let idempotency_key = idempotency_digest(
        &args.client_request_id,
        &document_id,
        Pipeline::Subtitle,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &args.client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }

    let asset_id = new_id();
    let relative_path = transly_store::Assets::asset_relative_path(&asset_id, "source.srt")
        .map_err(JobFailure::from)?;
    let staged = host
        .assets
        .prepare_bytes(&relative_path, &bytes)
        .map_err(JobFailure::from)?;
    let bytes_hash = staged.sha256().clone();
    let bytes_size = staged.byte_size();
    let published = staged.rename().map_err(JobFailure::from)?;

    let created_at = now();
    let options = resolved.options.clone();
    let resolved_owned = ResolvedOptionsCopy::from(&resolved);
    let job = new_job(
        document_id.clone(),
        args.client_request_id.clone(),
        idempotency_key.clone(),
        input_fingerprint.clone(),
        &options,
        &resolved_owned.as_resolved(),
        Pipeline::Subtitle,
        Stage::Segment,
        Some(1),
        created_at.clone(),
    );
    let title = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("Subtitle");
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Subtitle,
        title: label(title),
        source_lang: args.source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Asset(transly_core::AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: asset_id.clone(),
        }),
        source_fingerprint: bytes_hash.clone(),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("subtitle.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Source,
        retention: Retention::Persistent,
        relative_path,
        sha256: Some(bytes_hash),
        mime_type: "application/x-subrip".to_owned(),
        byte_size: bytes_size,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: created_at.clone(),
    };

    let client_request_id = args.client_request_id.clone();
    let job_for_tx = job.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document)?;
            tx.insert_asset(&asset)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        let _ = std::fs::remove_file(published.absolute());
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

/// Create a web-link Job from one pasted public URL.
///
/// The URL is transient: the Job carries it in the host's in-memory input map so
/// the engine can resolve it, and the canonical stored form drops the query and
/// fragment. After a restart an unfinished web Job needs an explicit reimport.
pub(crate) fn create_web_job(
    host: &Host,
    args: CreateWebJobArgs,
) -> Result<JobSummary, JobFailure> {
    let canonical = canonical_web_url(&args.url).ok_or_else(|| JobFailure::invalid("url"))?;
    let input = InputWebRef {
        kind: transly_core::InputWebTag::Web,
        url: args.url.trim().to_owned(),
    };
    input
        .validate()
        .map_err(|_| JobFailure::invalid("url"))?;
    let source_lang = args
        .source_lang
        .clone()
        .unwrap_or_else(|| Lang::try_from("auto").expect("frozen language tag"));
    let resolved = resolve_options(host, &args.options, &source_lang, None)?;
    let target_lang = resolved.options.target_lang.clone();
    let input_fingerprint = sha256_str(&format!(
        "web.v1:{}:{}:{}",
        canonical,
        source_lang.as_str(),
        target_lang.as_str()
    ));
    let options_fingerprint = options_digest(&resolved.options);
    let document_id = new_id();
    let idempotency_key = idempotency_digest(
        &args.client_request_id,
        &document_id,
        Pipeline::WebLink,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &args.client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }

    let created_at = now();
    let options = resolved.options.clone();
    let resolved_owned = ResolvedOptionsCopy::from(&resolved);
    let job = new_job(
        document_id.clone(),
        args.client_request_id.clone(),
        idempotency_key.clone(),
        input_fingerprint.clone(),
        &options,
        &resolved_owned.as_resolved(),
        Pipeline::WebLink,
        Stage::ResolveLink,
        Some(1),
        created_at.clone(),
    );
    let host_name = canonical
        .split("//")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .filter(|host| !host.is_empty())
        .unwrap_or("Web");
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Web,
        title: label(host_name),
        source_lang: source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Web(transly_core::WebSourceRef {
            kind: SourceWebTag::Web,
            canonical_url: canonical.clone(),
        }),
        source_fingerprint: sha256_str(&canonical),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("web.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };

    let client_request_id = args.client_request_id.clone();
    let job_for_tx = job.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.store_video_ref(&job.id, InputRef::Web(input));
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

/// Store-canonical web URL: `http(s)`, no userinfo, no query, no fragment.
fn canonical_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let scheme = if trimmed.starts_with("https://") { "https" } else { "http" };
    let cut = rest.find(['?', '#']).unwrap_or(rest.len());
    let rest = &rest[..cut];
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() {
        return None;
    }
    let path = &rest[authority_end..];
    Some(format!("{scheme}://{host}{path}"))
}

/// Create an audio-file Job from one picked media file.
///
/// The file is copied into the persistent Asset store, so the ASR stages read a
/// store-owned path and the WebView never hands a path to the engine. VAD and
/// transcription run against the real adapter; a missing weight pauses the Job
/// with a classified error instead of fabricating cues.
pub(crate) fn create_audio_job(
    host: &Host,
    args: CreateAudioJobArgs,
) -> Result<JobSummary, JobFailure> {
    let raw_path = args.audio_path.trim();
    if raw_path.is_empty() {
        return Err(JobFailure::invalid("audio_path"));
    }
    let source = Path::new(raw_path);
    if !source.is_file() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        ));
    }
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .filter(|extension| {
            matches!(
                extension.as_str(),
                "mp3" | "m4a" | "wav" | "flac" | "aac" | "ogg" | "opus"
            )
        })
        .ok_or_else(|| JobFailure::invalid("audio.format"))?;
    let metadata = std::fs::metadata(source).map_err(|_| {
        JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
    })?;
    if metadata.len() > MAX_AUDIO_BYTES {
        return Err(JobFailure::invalid("audio.size"));
    }
    let bytes = std::fs::read(source).map_err(|_| {
        JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
    })?;
    let resolved = resolve_options(host, &args.options, &args.source_lang, args.target_lang.as_ref())?;
    let target_lang = resolved.options.target_lang.clone();
    let input_fingerprint =
        job_input_digest_for_text(host, &sha256(&bytes).as_str(), &args.source_lang, &target_lang)?;
    let options_fingerprint = options_digest(&resolved.options);
    let document_id = new_id();
    let idempotency_key = idempotency_digest(
        &args.client_request_id,
        &document_id,
        Pipeline::Audio,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &args.client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }
    let asset_id = new_id();
    let relative_path =
        transly_store::Assets::asset_relative_path(&asset_id, &format!("source.{extension}"))
            .map_err(JobFailure::from)?;
    let staged = host
        .assets
        .prepare_bytes(&relative_path, &bytes)
        .map_err(JobFailure::from)?;
    let bytes_hash = staged.sha256().clone();
    let bytes_size = staged.byte_size();
    let published = staged.rename().map_err(JobFailure::from)?;
    let created_at = now();
    let options = resolved.options.clone();
    let resolved_owned = ResolvedOptionsCopy::from(&resolved);
    let job = new_job(
        document_id.clone(),
        args.client_request_id.clone(),
        idempotency_key.clone(),
        input_fingerprint.clone(),
        &options,
        &resolved_owned.as_resolved(),
        Pipeline::Audio,
        Stage::Vad,
        Some(1),
        created_at.clone(),
    );
    let title = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("Audio");
    let mime = match extension.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        _ => "application/octet-stream",
    };
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Audio,
        title: label(title),
        source_lang: args.source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Asset(transly_core::AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: asset_id.clone(),
        }),
        source_fingerprint: bytes_hash.clone(),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("audio.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Source,
        retention: Retention::Persistent,
        relative_path,
        sha256: Some(bytes_hash),
        mime_type: mime.to_owned(),
        byte_size: bytes_size,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: created_at.clone(),
    };
    let client_request_id = args.client_request_id.clone();
    let job_for_tx = job.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document)?;
            tx.insert_asset(&asset)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        let _ = std::fs::remove_file(published.absolute());
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

const MAX_AUDIO_BYTES: u64 = 1024 * 1024 * 1024;

/// HEIC/HEIF cannot be decoded by Pillow without a plugin. macOS has `sips`;
/// convert into a temp PNG, read it, and always remove the temp file.
#[cfg(target_os = "macos")]
fn heic_to_png_bytes(source: &Path) -> Result<Vec<u8>, JobFailure> {
    let converted = std::env::temp_dir().join(format!("transly-heic-{}.png", new_id()));
    let status = std::process::Command::new("sips")
        .args(["-s", "format", "png"])
        .arg(source)
        .arg("--out")
        .arg(&converted)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let result = match status {
        Ok(status) if status.success() => {
            std::fs::read(&converted).map_err(|_| JobFailure::invalid("image.format"))
        }
        _ => Err(JobFailure::invalid("image.format")),
    };
    let _ = std::fs::remove_file(&converted);
    result
}

#[cfg(not(target_os = "macos"))]
fn heic_to_png_bytes(_: &Path) -> Result<Vec<u8>, JobFailure> {
    Err(JobFailure::invalid("image.heic_unsupported"))
}

/// Create an image/comic page Job from one picked image file.
///
/// The page is copied into the Asset store; `detect_text`/`ocr` read the stored
/// path and return ordered blocks. A missing OCR weight pauses the Job with a
/// classified error instead of fabricating a region.
pub(crate) fn create_image_job(
    host: &Host,
    args: CreateImageJobArgs,
) -> Result<JobSummary, JobFailure> {
    create_image_job_with_download(host, args, |request_id, url| {
        remote_image::download(host, request_id, url)
    })
}

fn create_image_job_with_download(
    host: &Host,
    args: CreateImageJobArgs,
    download: impl FnOnce(&Id, &str) -> Result<Vec<u8>, JobFailure>,
) -> Result<JobSummary, JobFailure> {
    let raw_path = args.image_path.trim();
    if raw_path.is_empty() {
        return Err(JobFailure::invalid("image_path"));
    }
    // A pasted image URL downloads here so the OCR pipeline always reads a
    // store-owned local page; a local pick keeps the existing file path.
    let (extension, bytes) = if is_http_url(raw_path) {
        decode_remote_image(download(&args.client_request_id, raw_path)?)?
    } else {
        load_local_image_bytes(raw_path)?
    };
    let resolved = resolve_options(host, &args.options, &args.source_lang, args.target_lang.as_ref())?;
    let target_lang = resolved.options.target_lang.clone();
    let input_fingerprint =
        job_input_digest_for_text(host, sha256(&bytes).as_str(), &args.source_lang, &target_lang)?;
    let options_fingerprint = options_digest(&resolved.options);
    let document_id = new_id();
    let idempotency_key = idempotency_digest(
        &args.client_request_id,
        &document_id,
        Pipeline::Capture,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &args.client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }
    let asset_id = new_id();
    let relative_path =
        transly_store::Assets::asset_relative_path(&asset_id, &format!("source.{extension}"))
            .map_err(JobFailure::from)?;
    let staged = host
        .assets
        .prepare_bytes(&relative_path, &bytes)
        .map_err(JobFailure::from)?;
    let bytes_hash = staged.sha256().clone();
    let bytes_size = staged.byte_size();
    let published = staged.rename().map_err(JobFailure::from)?;
    let created_at = now();
    let options = resolved.options.clone();
    let resolved_owned = ResolvedOptionsCopy::from(&resolved);
    let job = new_job(
        document_id.clone(),
        args.client_request_id.clone(),
        idempotency_key.clone(),
        input_fingerprint.clone(),
        &options,
        &resolved_owned.as_resolved(),
        Pipeline::Capture,
        Stage::DetectText,
        Some(1),
        created_at.clone(),
    );
    let title = image_title(raw_path);
    let mime = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "gif" => "image/gif",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    };
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Image,
        title: label(&title),
        source_lang: args.source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Asset(transly_core::AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: asset_id.clone(),
        }),
        source_fingerprint: bytes_hash.clone(),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: Some(1),
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("image.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Source,
        retention: Retention::Persistent,
        relative_path,
        sha256: Some(bytes_hash),
        mime_type: mime.to_owned(),
        byte_size: bytes_size,
        page_index: Some(0),
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: created_at.clone(),
    };
    let client_request_id = args.client_request_id.clone();
    let job_for_tx = job.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document)?;
            tx.insert_asset(&asset)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        let _ = std::fs::remove_file(published.absolute());
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}


/// The image extensions the image Job knows, kept only as a name hint: the
/// page title drops one from a URL basename, and the Windows drag cursor checks
/// a promise name against this list. The stored extension is always sniffed
/// from the bytes, never this list.
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "avif", "heic", "heif",
];

fn is_http_url(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The format a page's bytes declare, independent of its name, path, query or
/// Content-Type. A browser stages a dragged AVIF picture as `.png` and a URL
/// can name a JPEG `image/png`; only the magic signature decides, so the page
/// is stored under the extension Pillow will actually decode.
pub(crate) fn sniff_image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == *b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some("jpg");
    }
    if bytes.len() >= 6 && (bytes[..6] == *b"GIF87a" || bytes[..6] == *b"GIF89a") {
        return Some("gif");
    }
    if bytes.len() >= 2 && bytes[..2] == *b"BM" {
        return Some("bmp");
    }
    if bytes.len() >= 4 && (bytes[..4] == *b"II*\x00" || bytes[..4] == *b"MM\x00*") {
        return Some("tiff");
    }
    if bytes.len() >= 12 && bytes[..4] == *b"RIFF" && bytes[8..12] == *b"WEBP" {
        return Some("webp");
    }
    // ISO-BMFF: a four-byte big-endian size, then `ftyp`, then the major brand
    // and the compatible-brand list. AVIF wins, then the HEIC family, then
    // generic HEIF. A box shorter than its declared size cannot hold its brand
    // list, so it is refused instead of reading past the buffer.
    if bytes.len() >= 8 && bytes[4..8] == *b"ftyp" {
        let size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if size < 12 || size > bytes.len() {
            return None;
        }
        let mut avif = false;
        let mut heic = false;
        let mut heif = false;
        for brand in bytes[8..size].chunks_exact(4) {
            match brand {
                b"avif" | b"avis" => avif = true,
                b"heic" | b"heix" | b"hevc" | b"hevx" => heic = true,
                b"mif1" | b"msf1" | b"heif" => heif = true,
                _ => {}
            }
        }
        if avif {
            return Some("avif");
        }
        if heic {
            return Some("heic");
        }
        if heif {
            return Some("heif");
        }
    }
    None
}

fn image_extension_of(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .find(|extension| lower.ends_with(&format!(".{extension}")))
        .map(|extension| (*extension).to_owned())
}

fn load_local_image_bytes(raw_path: &str) -> Result<(String, Vec<u8>), JobFailure> {
    let source = Path::new(raw_path);
    if !source.is_file() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        ));
    }
    let byte_size = std::fs::metadata(source)
        .map_err(|_| {
            JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
        })?
        .len();
    if byte_size > MAX_IMAGE_BYTES {
        return Err(JobFailure::invalid("image.size"));
    }
    let bytes = std::fs::read(source).map_err(|_| {
        JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
    })?;
    let extension =
        sniff_image_extension(&bytes).ok_or_else(|| JobFailure::invalid("image.format"))?;
    // HEIC/HEIF is the iPhone default and Pillow cannot open it. macOS ships
    // `sips`; convert once here so the OCR engine only ever sees a PNG.
    if matches!(extension, "heic" | "heif") {
        return Ok(("png".to_owned(), heic_to_png_bytes(source)?));
    }
    Ok((extension.to_owned(), bytes))
}

fn decode_remote_image(bytes: Vec<u8>) -> Result<(String, Vec<u8>), JobFailure> {
    let extension =
        sniff_image_extension(&bytes).ok_or_else(|| JobFailure::invalid("image.not_image"))?;
    if matches!(extension, "heic" | "heif") {
        // Remote HEIC needs a local path for `sips`; write a short-lived file.
        let temp = std::env::temp_dir().join(format!(
            "transly-image-{}.{}",
            uuid::Uuid::now_v7(),
            extension
        ));
        std::fs::write(&temp, &bytes).map_err(|_| {
            JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
        })?;
        let converted = heic_to_png_bytes(&temp);
        let _ = std::fs::remove_file(&temp);
        return Ok(("png".to_owned(), converted?));
    }
    Ok((extension.to_owned(), bytes))
}

/// Document title for an image Job. A local pick keeps its file stem, as
/// before. A pasted image URL uses the last non-empty segment of its path
/// with the query and fragment dropped and a known image extension removed,
/// so `https://cdn.example/shots/page.png?w=800` titles the document `page`.
/// A URL with no path (`https://cdn.example/`) keeps its host. Falls back to
/// "Image" when neither yields a name.
fn image_title(raw_path: &str) -> String {
    let title = if is_http_url(raw_path) {
        let without_query = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
        let after_scheme = without_query
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(without_query);
        let (host, path) = after_scheme.split_once('/').unwrap_or((after_scheme, ""));
        let segment = path
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or(host);
        match image_extension_of(segment) {
            Some(extension) => &segment[..segment.len() - extension.len() - 1],
            None => segment,
        }
    } else {
        Path::new(raw_path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("")
    };
    if title.is_empty() {
        "Image".to_owned()
    } else {
        title.to_owned()
    }
}

/// One cap for a dropped or picked image: the Job rejects a larger file, and the
/// drop staging refuses to write one.
pub(crate) const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// A resolved-profile copy that does not borrow the host. Needed because the
/// writer closure must be `'static`.
struct ResolvedOptionsCopy {
    profile: ProviderProfile,
    model: Option<transly_core::ModelMetadata>,
    parameters: transly_core::TranslationParameters,
    execution: Digest,
}

impl From<&ResolvedOptions> for ResolvedOptionsCopy {
    fn from(value: &ResolvedOptions) -> Self {
        Self {
            profile: value.profile.clone(),
            model: value.model.clone(),
            parameters: value.parameters.clone(),
            execution: value.execution.clone(),
        }
    }
}

impl ResolvedOptionsCopy {
    fn as_resolved(&self) -> ResolvedOptions {
        ResolvedOptions {
            options: JobOptions {
                quality: Quality::Standard,
                target_lang: Lang::try_from("und").expect("unknown language tag"),
                provider_profile_id: None,
                source_lang: None,
                output_format: OutputFormat::None,
                bilingual: false,
                polish: false,
                allow_stale_user: false,
                rerun_nonce: None,
                selected_segment_ids: Vec::new(),
                keyword_rules_version: keyword_rules_version(),
                pipeline_schema_version: 1,
            },
            profile: self.profile.clone(),
            model: self.model.clone(),
            parameters: self.parameters.clone(),
            execution: self.execution.clone(),
        }
    }
}

fn title_for(text: &str) -> transly_core::Label {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Untitled");
    let title: String = line.chars().take(120).collect();
    label(&if title.is_empty() { "Untitled".to_owned() } else { title })
}

fn fetch_by_request(host: &Host, client_request_id: &Id) -> Result<Option<Job>, JobFailure> {
    let Some(job_id) = store_ext::job_id_for_client_request(host.db.as_ref(), client_request_id)
        .map_err(JobFailure::from)?
    else {
        return Ok(None);
    };
    Ok(Some(host.db.get_job_entity(&job_id).map_err(JobFailure::from)?))
}

fn existing_or_conflict(existing: Job, idempotency_key: &Digest) -> Result<JobSummary, JobFailure> {
    if &existing.idempotency_key != idempotency_key {
        return Err(JobFailure::conflict("job.idempotency_conflict"));
    }
    Ok(super::job_summary_of(&existing))
}

/// A retry of one `client_request_id` replays the same request only when the
/// input and options fingerprints match. The stored idempotency key embeds the
/// document id chosen by the first call, so a retry must compare the stable
/// fingerprints instead of a freshly generated document id.
fn same_request(
    existing: Job,
    input_fingerprint: &Digest,
    options_fingerprint: &Digest,
    idempotency_key: &Digest,
) -> Result<JobSummary, JobFailure> {
    if &existing.input_fingerprint == input_fingerprint
        && &existing.options_fingerprint == options_fingerprint
    {
        return Ok(super::job_summary_of(&existing));
    }
    existing_or_conflict(existing, idempotency_key)
}

pub(crate) fn create_job(host: &Host, args: CreateJobArgs) -> Result<JobSummary, JobFailure> {
    match (&args.pipeline, &args.input_ref) {
        (Pipeline::VideoLink, InputRef::Video(video)) => create_video_job(
            host,
            args.client_request_id,
            args.source_lang,
            args.options,
            video.clone(),
            None,
        ),
        (Pipeline::Capture, _) => create_capture_job(host, args),
        _ => Err(JobFailure::invalid("pipeline.unsupported")),
    }
}

fn create_capture_job(host: &Host, args: CreateJobArgs) -> Result<JobSummary, JobFailure> {
    match &args.input_ref {
        InputRef::Document(reference) => {
            let document = host
                .db
                .get_document_entity(&reference.document_id)
                .map_err(JobFailure::from)?;
            create_document_job(
                host,
                document,
                args.client_request_id,
                args.options,
                Stage::ScreenKeywords,
            )
        }
        InputRef::Asset(reference) => {
            let asset = host
                .db
                .get_asset(&reference.asset_id)
                .map_err(JobFailure::from)?;
            if !asset.mime_type.starts_with("text/") {
                return Err(JobFailure::invalid("input_ref.unsupported"));
            }
            let path = host
                .assets
                .absolute(&asset.relative_path)
                .map_err(JobFailure::from)?;
            let bytes = std::fs::read(&path).map_err(|_| {
                JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
            })?;
            let text = String::from_utf8(bytes).map_err(|_| JobFailure::invalid("text.encoding"))?;
            let source_lang = args
                .source_lang
                .clone()
                .ok_or_else(|| JobFailure::invalid("source_lang"))?;
            create_text_job(
                host,
                CreateTextJobArgs {
                    client_request_id: args.client_request_id,
                    text,
                    source_lang,
                    options: args.options,
                },
            )
        }
        _ => Err(JobFailure::invalid("input_ref.unsupported")),
    }
}

pub(crate) fn create_video_job(
    host: &Host,
    client_request_id: Id,
    source_lang: Option<Lang>,
    options_args: OptionsArgs,
    video: InputVideoRef,
    region: Option<transly_core::BBox>,
) -> Result<JobSummary, JobFailure> {
    // The backend re-validates the IPC input before any Job row exists: the URL
    // bound, newline and userinfo rules are enforced here, never after the Job
    // is already persisted (design §输入 rule 1).
    video
        .validate()
        .map_err(|_| JobFailure::invalid("input_ref.video"))?;
    // A video Job pins the same profile snapshot every other pipeline does.
    // Without it the download/ASR run, then `translate` finds neither the Job's
    // profile nor an in-memory selection and the whole Job dies with
    // `error.provider_disabled` after paying for the media work.
    let source_lang_value = source_lang.clone().unwrap_or_else(und_lang);
    let resolved = resolve_options(host, &options_args, &source_lang_value, None)?;
    let target_lang = resolved.options.target_lang.clone();

    let origin = video_origin(&video);
    let document_id = new_id();
    let input_fingerprint = job_input_digest_for_video(
        host,
        &video,
        source_lang.as_ref(),
        &target_lang,
    )?;
    let options_fingerprint = options_digest(&resolved.options);
    let idempotency_key = idempotency_digest(
        &client_request_id,
        &document_id,
        Pipeline::VideoLink,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }

    let created_at = now();
    let job = new_job(
        document_id.clone(),
        client_request_id.clone(),
        idempotency_key.clone(),
        input_fingerprint.clone(),
        &resolved.options,
        &resolved,
        Pipeline::VideoLink,
        Stage::ProbeMedia,
        Some(1),
        created_at.clone(),
    );
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Video,
        title: label(&video_title(&video)),
        source_lang: source_lang.clone().unwrap_or_else(und_lang),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Video(VideoSourceRef {
            kind: SourceVideoTag::Video,
            origin: origin.clone(),
            extractor: video.browser.as_str().to_owned(),
            media_id: sha256_str(&origin).as_str().to_owned(),
        }),
        source_fingerprint: sha256_str(&origin),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("video.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };

    if let Some(region) = region {
        write_video_region(host, &job.id, &region)?;
    }
    let client_request_id_for_tx = client_request_id.clone();
    let job_for_tx = job.clone();
    let document_for_tx = document.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id_for_tx)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document_for_tx)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.store_video_ref(&job.id, InputRef::Video(video));
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

pub(crate) fn write_video_region(
    host: &Host,
    job_id: &Id,
    region: &transly_core::BBox,
) -> Result<(), JobFailure> {
    let workspace = host.workspace.as_ref().ok_or_else(|| {
        JobFailure::new(ErrorCode::InternalError, "error.workspace_unavailable", false)
    })?;
    let bytes = serde_json::to_vec(region).map_err(|_| JobFailure::invalid("video.region_invalid"))?;
    std::fs::write(workspace.join(format!("region-{job_id}.json")), bytes)
        .map_err(|_| JobFailure::new(ErrorCode::StorageError, "video.region_write_failed", false))
}

fn video_origin(video: &InputVideoRef) -> String {
    match &video.media_path {
        Some(path) if !path.is_empty() => path.clone(),
        _ => video.url.clone(),
    }
}

fn video_title(video: &InputVideoRef) -> String {
    let origin = video_origin(video);
    // The query string and fragment are not part of the identity. Without this
    // cut a bilibili link whose path ends in `/` titled the document
    // "?spm_id_from=…", which is what the launcher list showed.
    let path = origin.split(['?', '#']).next().unwrap_or(&origin);
    let fallback = path
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or("Video");
    let title: String = fallback.chars().take(120).collect();
    if title.is_empty() {
        "Video".to_owned()
    } else {
        title
    }
}

fn und_lang() -> Lang {
    Lang::try_from("und".to_owned()).expect("und is a valid language tag")
}

fn job_input_digest_for_video(
    _host: &Host,
    video: &InputVideoRef,
    source_lang: Option<&Lang>,
    target_lang: &Lang,
) -> Result<Digest, JobFailure> {
    let mut value = BTreeMap::new();
    value.insert(
        "origin".to_owned(),
        serde_json::Value::String(video_origin(video)),
    );
    value.insert(
        "browser".to_owned(),
        serde_json::Value::String(video.browser.as_str().to_owned()),
    );
    value.insert(
        "media_path".to_owned(),
        match &video.media_path {
            Some(path) => serde_json::Value::String(path.clone()),
            None => serde_json::Value::Null,
        },
    );
    value.insert(
        "source_lang".to_owned(),
        match source_lang {
            Some(lang) => serde_json::Value::String(lang.as_str().to_owned()),
            None => serde_json::Value::Null,
        },
    );
    value.insert(
        "target_lang".to_owned(),
        serde_json::Value::String(target_lang.as_str().to_owned()),
    );
    value.insert(
        "pipeline_schema_version".to_owned(),
        serde_json::Value::from(1u32),
    );
    Ok(canonical_digest(&value))
}

/// Create a PDF Job at ``Stage::RenderPages`` from a granted source path.
///
/// This is the product entry the PDF stage depends on: it stages the source
/// bytes once as a persistent ``application/pdf`` Asset, creates the
/// ``DocumentKind::Pdf`` document and queues a Job whose first stage is
/// ``render_pages``. The worker resolves the granted source, materializes the
/// manifest through ``produce_pdf_manifest`` and dispatches the empty unit, so
/// the capability is reached only through the fixed Stage routing. No
/// translation provider is resolved here: ``render_pages`` never translates.
pub(crate) fn create_pdf_job(
    host: &Host,
    args: CreatePdfJobArgs,
) -> Result<JobSummary, JobFailure> {
    let pdf_path = args.pdf_path.trim();
    if pdf_path.is_empty() {
        return Err(JobFailure::invalid("pdf_path"));
    }
    let source = Path::new(pdf_path);
    if !source.is_file() {
        return Err(JobFailure::new(
            ErrorCode::SourceUnavailable,
            "error.source_unavailable",
            false,
        ));
    }
    let bytes = std::fs::read(source).map_err(|_| {
        JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", false)
    })?;
    let source_lang = args.source_lang;
    let target_lang = match args.target_lang {
        Some(lang) if !lang.is_unknown() => lang,
        _ => {
            let settings = host
                .db
                .get_settings()
                .map_err(JobFailure::from)?
                .map(|record| record.value)
                .unwrap_or_default();
            if settings.target_lang.is_unknown() {
                return Err(JobFailure::invalid("options.target_lang"));
            }
            settings.target_lang
        }
    };
    let input_fingerprint = sha256(&bytes);
    let options = JobOptions {
        quality: Quality::Standard,
        target_lang: target_lang.clone(),
        provider_profile_id: None,
        source_lang: Some(source_lang.clone()),
        output_format: OutputFormat::None,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: keyword_rules_version(),
        pipeline_schema_version: 1,
    };
    let options_fingerprint = options_digest(&options);
    let document_id = new_id();
    let idempotency_key = idempotency_digest(
        &args.client_request_id,
        &document_id,
        Pipeline::Capture,
        &input_fingerprint,
        &options_fingerprint,
    );

    if let Some(existing) = fetch_by_request(host, &args.client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }

    let asset_id = new_id();
    let relative_path = transly_store::Assets::asset_relative_path(&asset_id, "source.pdf")
        .map_err(JobFailure::from)?;
    let staged = host
        .assets
        .prepare_bytes(&relative_path, &bytes)
        .map_err(JobFailure::from)?;
    let bytes_hash = staged.sha256().clone();
    let bytes_size = staged.byte_size();
    let published = staged.rename().map_err(JobFailure::from)?;

    let created_at = now();
    let title = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("PDF");
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Pdf,
        title: label(title),
        source_lang: source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Asset(transly_core::AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: asset_id.clone(),
        }),
        source_fingerprint: bytes_hash.clone(),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("pdf.v1"),
            pipeline_schema_version: 1,
        },
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
    };
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Source,
        retention: Retention::Persistent,
        relative_path,
        sha256: Some(bytes_hash),
        mime_type: "application/pdf".to_owned(),
        byte_size: bytes_size,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: created_at.clone(),
    };
    let execution = sha256_str(&format!("render_pages.v1:{}", document_id.as_str()));
    let job = Job {
        id: new_id(),
        document_id: Some(document_id.clone()),
        pipeline: Pipeline::Capture,
        state: JobState::Queued,
        stage: Stage::RenderPages,
        attempt: 1,
        generation: 1,
        client_request_id: args.client_request_id.clone(),
        idempotency_key: idempotency_key.clone(),
        input_fingerprint: input_fingerprint.clone(),
        options_fingerprint: options_fingerprint.clone(),
        provider_profile_id: None,
        provider_profile_revision: None,
        execution_fingerprint: execution.clone(),
        execution: JobExecution {
            requested_fingerprint: execution.clone(),
            attempts: vec![JobAttempt {
                attempt: 1,
                generation: 1,
                effective_fingerprint: execution,
                model_asset_id: None,
                model_manifest_hash: None,
                model_file_hashes: Vec::new(),
                parameters: JobAttemptParameters {
                    runtime: None,
                    defaults: provider_defaults(),
                    quality: Quality::Standard,
                },
                reason: AttemptReason::Initial,
                committed_any: false,
            }],
        },
        options: options.clone(),
        checkpoint: JobCheckpoint {
            version: 1,
            stage: Stage::RenderPages,
            input_fingerprint,
            options_fingerprint,
            document_revision: None,
            committed_units: Vec::new(),
            asr: None,
            volatile_input_required: false,
        },
        progress: Progress {
            completed: 0,
            total: None,
            unit: ProgressUnit::Segment,
        },
        warnings: Vec::new(),
        error: None,
        cancel_requested: false,
        terminal_outcome: None,
        event_seq: 0,
        created_at: created_at.clone(),
        updated_at: created_at,
        finished_at: None,
    };

    let client_request_id = args.client_request_id.clone();
    let job_for_tx = job.clone();
    let outcome = host
        .db
        .write(move |tx| {
            if let Some(existing) = tx.job_by_client_request_id(&client_request_id)? {
                return Ok(Some(existing));
            }
            tx.insert_document(&document)?;
            tx.insert_asset(&asset)?;
            tx.insert_job(&job_for_tx)?;
            Ok(None)
        })
        .map_err(JobFailure::from)?;
    if let Some(existing) = outcome {
        let _ = std::fs::remove_file(published.absolute());
        return existing_or_conflict(existing, &idempotency_key);
    }
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

/// The format a document's own content implies when the caller does not pick
/// one: transcripts export as SRT, prose as JSON. Page documents keep JSON until
/// their page export route is wired, so the export never claims a format it
/// cannot render.
fn default_export_format(kind: &DocumentKind) -> OutputFormat {
    match kind {
        DocumentKind::Subtitle | DocumentKind::Audio | DocumentKind::Speech | DocumentKind::Video => {
            OutputFormat::Srt
        }
        DocumentKind::Text | DocumentKind::Web | DocumentKind::Image | DocumentKind::Comic | DocumentKind::Pdf => {
            OutputFormat::Json
        }
    }
}

/// A Job that reuses an existing Document and its Segments (retranslate, export,
/// or a document-asset create). Segment ids are never regenerated here.
pub(crate) fn create_document_job(
    host: &Host,
    document: Document,
    client_request_id: Id,
    options_args: OptionsArgs,
    stage: Stage,
) -> Result<JobSummary, JobFailure> {
    if store_ext::active_job_count(host.db.as_ref(), &document.id).map_err(JobFailure::from)? > 0 {
        return Err(JobFailure::conflict("job.busy"));
    }
    let resolved = resolve_options(
        host,
        &options_args,
        &document.source_lang,
        Some(&document.target_lang),
    )?;
    let input_fingerprint = job_input_digest_for_document(host, &document)?;
    let options_fingerprint = options_digest(&resolved.options);
    let idempotency_key = idempotency_digest(
        &client_request_id,
        &document.id,
        Pipeline::Capture,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &client_request_id)? {
        return same_request(
            existing,
            &input_fingerprint,
            &options_fingerprint,
            &idempotency_key,
        );
    }
    let at = now();
    let job = new_job(
        document.id.clone(),
        client_request_id,
        idempotency_key,
        input_fingerprint,
        &resolved.options,
        &resolved,
        Pipeline::Capture,
        stage,
        Some(document.revision),
        at,
    );
    let job_for_tx = job.clone();
    host.db
        .write(move |tx| tx.insert_job(&job_for_tx))
        .map_err(JobFailure::from)?;
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

pub(crate) fn retranslate(host: &Host, args: RetranslateArgs) -> Result<JobSummary, JobFailure> {
    let document = host
        .db
        .get_document_entity(&args.document_id)
        .map_err(JobFailure::from)?;
    let options_json = serde_json::to_string(&job_options_probe(&args.options))
        .unwrap_or_else(|_| String::new());
    let client_request_id = transly_core::Id::try_from(
        crate::jobs::util::deterministic_id(
            "transly.retranslate.v1",
            &[
                document.id.as_str(),
                &document.revision.to_string(),
                args.options.target_lang.as_ref().map(|lang| lang.as_str()).unwrap_or(""),
                &options_json,
                args.options.rerun_nonce.as_deref().unwrap_or(""),
            ],
        )
        .to_string(),
    )
    .expect("deterministic uuid");
    create_document_job(host, document, client_request_id, args.options, Stage::ScreenKeywords)
}

fn job_options_probe(options: &OptionsArgs) -> serde_json::Value {
    serde_json::json!({
        "quality": options.quality.map(|quality| quality.as_str()),
        "target_lang": options.target_lang.as_ref().map(|lang| lang.as_str()),
        "provider_profile_id": options.provider_profile_id.as_ref().map(|id| id.as_str()),
        "output_format": options.output_format.map(|format| format.as_str()),
        "bilingual": options.bilingual,
        "polish": options.polish,
        "allow_stale_user": options.allow_stale_user,
        "rerun_nonce": options.rerun_nonce,
        "selected_segment_ids": options.selected_segment_ids,
        "keyword_rules_version": options.keyword_rules_version.as_ref().map(|v| v.as_str()),
    })
}

/// Explicit export. It never translates: the Job starts at `export` and a
/// failed export resumes only the export stage.
pub(crate) fn export_document(
    host: &Host,
    args: ExportDocumentArgs,
) -> Result<JobSummary, JobFailure> {
    let document = host
        .db
        .get_document_entity(&args.document_id)
        .map_err(JobFailure::from)?;
    if store_ext::active_job_count(host.db.as_ref(), &document.id).map_err(JobFailure::from)? > 0 {
        return Err(JobFailure::conflict("job.busy"));
    }
    let output_format = args
        .output_format
        .unwrap_or_else(|| default_export_format(&document.kind));
    let options = JobOptions {
        quality: Quality::Standard,
        target_lang: document.target_lang.clone(),
        provider_profile_id: None,
        source_lang: None,
        output_format,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: keyword_rules_version(),
        pipeline_schema_version: 1,
    };
    let input_fingerprint = job_input_digest_for_document(host, &document)?;
    let options_fingerprint = options_digest(&options);
    let client_request_id = transly_core::Id::try_from(
        crate::jobs::util::deterministic_id(
            "transly.export.request.v1",
            &[
                document.id.as_str(),
                &document.revision.to_string(),
                output_format.as_str(),
            ],
        )
        .to_string(),
    )
    .expect("deterministic uuid");
    let idempotency_key = idempotency_digest(
        &client_request_id,
        &document.id,
        Pipeline::Capture,
        &input_fingerprint,
        &options_fingerprint,
    );
    if let Some(existing) = fetch_by_request(host, &client_request_id)? {
        return existing_or_conflict(existing, &idempotency_key);
    }
    let at = now();
    let execution = sha256_str(&format!(
        "export.v1:{}:{}:{}",
        document.id, document.revision, output_format.as_str()
    ));
    let job = Job {
        id: new_id(),
        document_id: Some(document.id.clone()),
        pipeline: Pipeline::Capture,
        state: JobState::Queued,
        stage: Stage::Export,
        attempt: 1,
        generation: 1,
        client_request_id,
        idempotency_key,
        input_fingerprint: input_fingerprint.clone(),
        options_fingerprint: options_fingerprint.clone(),
        provider_profile_id: None,
        provider_profile_revision: None,
        execution_fingerprint: execution.clone(),
        execution: JobExecution {
            requested_fingerprint: execution.clone(),
            attempts: vec![JobAttempt {
                attempt: 1,
                generation: 1,
                effective_fingerprint: execution,
                model_asset_id: None,
                model_manifest_hash: None,
                model_file_hashes: Vec::new(),
                parameters: JobAttemptParameters {
                    runtime: None,
                    defaults: provider_defaults(),
                    quality: Quality::Standard,
                },
                reason: AttemptReason::Initial,
                committed_any: false,
            }],
        },
        options: options.clone(),
        checkpoint: JobCheckpoint {
            version: 1,
            stage: Stage::Export,
            input_fingerprint,
            options_fingerprint,
            document_revision: Some(document.revision),
            committed_units: Vec::new(),
            asr: None,
            volatile_input_required: false,
        },
        progress: Progress {
            completed: 0,
            total: None,
            unit: ProgressUnit::Segment,
        },
        warnings: Vec::new(),
        error: None,
        cancel_requested: false,
        terminal_outcome: None,
        event_seq: 0,
        created_at: at.clone(),
        updated_at: at,
        finished_at: None,
    };
    let job_for_tx = job.clone();
    host.db
        .write(move |tx| tx.insert_job(&job_for_tx))
        .map_err(JobFailure::from)?;
    host.enqueue(job.id.clone());
    host.db.get_job(&job.id).map_err(JobFailure::from)
}

pub(crate) fn get_job(host: &Host, args: JobIdArgs) -> Result<JobSummary, JobFailure> {
    host.db.get_job(&args.job_id).map_err(JobFailure::from)
}

/// Helper used by the worker: the sentence-window mode for plain text.
pub(crate) const TEXT_CONTEXT_MODE: ContextMode = ContextMode::SentenceWindow;

/// Build the segment-stage source asset id of a text document. Used by resume
/// validation to prove the original input still exists.
pub(crate) fn source_asset_id(document: &Document) -> Option<Id> {
    match &document.source_ref {
        SourceRef::Asset(reference) => Some(reference.asset_id.clone()),
        _ => None,
    }
}

#[allow(dead_code)]
fn unused_segment_probe(segment: &Segment) -> Option<&str> {
    Some(segment.source_text.as_str())
}

#[allow(dead_code)]
fn unused_marker(_: TranslationOrigin, _: CaptureMethod, _: SourceCaptureTag, _: DocumentSummary) {}

#[cfg(test)]
mod tests {
    use super::*;

    use transly_runtime::engine::EngineLaunch;

    #[test]
    fn an_image_title_uses_the_file_stem_or_the_url_basename() {
        assert_eq!(image_title("/home/u/shots/page.png"), "page");
        assert_eq!(image_title("https://cdn.example/shots/page.png?w=800"), "page");
        assert_eq!(image_title("https://cdn.example/shots/Page.JPEG#top"), "Page");
        assert_eq!(image_title("https://cdn.example/"), "cdn.example");
        assert_eq!(image_title("https://"), "Image");
    }

    #[test]
    fn a_link_title_ignores_the_query_string() {
        let video: InputVideoRef = serde_json::from_value(serde_json::json!({
            "type": "video",
            "url": "https://www.bilibili.com/video/BV1Wb1czGEh2/?spm_id_from=333.1387.homepage.video_card.click",
            "browser": "none",
            "profile_ref": "none",
            "media_path": null,
        }))
        .expect("video ref");
        assert_eq!(video_title(&video), "BV1Wb1czGEh2");
    }

    #[test]
    fn fresh_text_job_requires_consent_then_pins_the_seeded_service() {
        let root = tempfile::tempdir().expect("data root");
        let host = crate::jobs::JobHost::open_hermetic(
            crate::jobs::JobHostConfig::new(root.path().to_owned(), EngineLaunch::new("python3"))
                .without_worker(),
        )
        .expect("host");
        let host = host.host();
        let request = || CreateTextJobArgs {
            client_request_id: new_id(),
            text: "hello".to_owned(),
            source_lang: Lang::try_from("en".to_owned()).expect("language"),
            options: OptionsArgs::default(),
        };
        let failure = create_text_job(host.as_ref(), request()).expect_err("no consent");
        assert_eq!(failure.message_key, "provider.cloud_disabled");
        let mut saved = host.db.get_settings().unwrap().expect("initial settings");
        assert!(!saved.value.cloud_enabled);
        saved.value.cloud_enabled = true;
        host.db.write_settings(
            saved.revision + 1,
            saved.default_provider_profile_id,
            saved.value,
            now(),
        ).expect("consent");
        let summary = create_text_job(host.as_ref(), request()).expect("queued");
        let job = host.db.get_job_entity(&summary.id).unwrap();
        assert_eq!(
            job.provider_profile_id.as_ref().map(Id::as_str),
            Some("019ba100-0000-7000-8000-00000000b001")
        );
    }

    #[test]
    fn host_open_preserves_explicit_free_provider_and_consent() {
        let root = tempfile::tempdir().expect("data root");
        let microsoft = Id::try_from("019ba100-0000-7000-8000-00000000b002".to_owned()).unwrap();
        let settings = transly_core::Settings {
            cloud_enabled: true,
            ..Default::default()
        };
        transly_store::Database::open(root.path()).unwrap()
            .write_settings(1, Some(microsoft.clone()), settings.clone(), now()).unwrap();
        let host = crate::jobs::JobHost::open_hermetic(
            crate::jobs::JobHostConfig::new(root.path().to_owned(), EngineLaunch::new("python3"))
                .without_worker(),
        ).expect("host");
        let saved = host.host().db.get_settings().unwrap().unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.default_provider_profile_id, Some(microsoft));
        assert_eq!(saved.value, settings);
    }

    /// A video Job pays for download and ASR before its translate tail runs.
    /// Without a pinned profile the tail dies with `error.provider_disabled`
    /// after that work, which is exactly what a desktop Job hit when its Job
    /// row stored `provider_profile_id = NULL`.
    #[test]
    fn create_video_job_pins_the_default_provider_profile() {
        let workspace = tempfile::tempdir().expect("workspace");
        let root = tempfile::tempdir().expect("data root");
        let host = crate::jobs::JobHost::open_hermetic(
            crate::jobs::JobHostConfig::new(
                root.path().to_path_buf(),
                EngineLaunch::new("python3"),
            )
            .with_workspace(workspace.path())
            .without_worker()
            .with_provider_credential(transly_runtime::llm::ProviderCredential::new(
                "test-token",
            ))
            .with_cloud_enabled(true),
        )
        .expect("hermetic host");
        std::mem::forget(root);
        let profile = cloud_profile();
        host.host()
            .db
            .insert_provider_profile(profile.clone())
            .expect("profile");
        let mut settings = transly_core::Settings::default();
        settings.cloud_enabled = true;
        host.host()
            .db
            .write_settings(2, Some(profile.id.clone()), settings, now())
            .expect("settings");

        let video: InputVideoRef = serde_json::from_value(serde_json::json!({
            "type": "video",
            "url": "https://www.bilibili.com/video/BV1Wb1czGEh2/",
            "browser": "none",
            "profile_ref": "none",
            "media_path": null,
        }))
        .expect("video ref");
        let summary = create_video_job(
            host.host().as_ref(),
            Id::try_from(uuid::Uuid::now_v7().to_string()).expect("request id"),
            None,
            OptionsArgs::default(),
            video,
            None,
        )
        .expect("video job");

        let job = host
            .host()
            .db
            .get_job_entity(&summary.id)
            .expect("job entity");
        assert_eq!(job.pipeline, Pipeline::VideoLink);
        assert_eq!(job.provider_profile_id, Some(profile.id.clone()));
        assert_eq!(
            job.provider_profile_revision,
            Some(profile.revision),
            "the Job pins the profile revision it was created with"
        );
        assert_eq!(
            job.options.provider_profile_id,
            Some(profile.id.clone()),
            "the frozen options carry the same snapshot"
        );
        assert_eq!(
            job.execution.attempts[0].parameters.defaults.max_tokens,
            profile.defaults.max_tokens,
            "the attempt parameters come from the profile, not the placeholder"
        );
        host.shutdown();
    }

    fn cloud_profile() -> ProviderProfile {
        serde_json::from_value(serde_json::json!({
            "id": "019ba100-0000-7000-8000-000000000011",
            "name": "OpenAI",
            "kind": "cloud",
            "revision": 1,
            "enabled": true,
            "protocol": "anthropic-messages",
            "base_url": "https://api.example.com/v1",
            "api_key_ref": "keychain:transly/openai",
            "auth_style": "x-api-key",
            "model_ref": null,
            "models": { "fast": null, "structured": null, "translate": "gpt", "vision": null },
            "capabilities": {
                "effort_levels": ["none", "low"],
                "json_object": true,
                "json_schema": true,
                "max_context": 128000,
                "stream": true,
                "thinking_toggle": false,
                "vision": false
            },
            "pricing": { "currency": "USD", "input": 1.0, "output": 2.0, "cache_read": null },
            "limits": { "concurrency": 2, "rpd": null, "rpm": 60, "tpm": null },
            "defaults": {
                "temperature": 0.2,
                "max_tokens": 4096,
                "thinking": false,
                "effort": "none",
                "response_format": "none"
            },
            "transport": { "timeout_ms": 60000, "max_retries": 2, "proxy_ref": null },
            "headers": {},
            "runtime": null,
            "created_at": "2026-12-04T00:00:00.000Z",
            "updated_at": "2026-12-04T00:00:01.000Z"
        }))
        .expect("fixture profile")
    }

    pub(super) fn hermetic_job_host(workspace: &std::path::Path) -> crate::jobs::JobHost {
        let root = tempfile::tempdir().expect("data root");
        let config = crate::jobs::JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("python3"),
        )
        .with_workspace(workspace)
        .without_worker()
        .with_provider_profile(cloud_profile())
        .with_provider_credential(transly_runtime::llm::ProviderCredential::new("test-token"))
        .with_cloud_enabled(true);
        let host = crate::jobs::JobHost::open_hermetic(config).expect("hermetic host");
        std::mem::forget(root);
        host
    }

    fn hermetic_pdf_host(workspace: &std::path::Path) -> crate::jobs::JobHost {
        let root = tempfile::tempdir().expect("data root");
        let config = crate::jobs::JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("python3"),
        )
        .with_workspace(workspace);
        let host = crate::jobs::JobHost::open_hermetic(config).expect("hermetic host");
        std::mem::forget(root);
        host
    }

    #[test]
    fn create_pdf_job_queues_a_render_pages_job_for_a_pdf_document() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pdf = workspace.path().join("source.pdf");
        std::fs::write(&pdf, b"%PDF-1.4 test").expect("write pdf");
        let host = hermetic_pdf_host(workspace.path());

        let value = host
            .invoke(
                "create_pdf_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "pdf_path": pdf.to_string_lossy(),
                    "source_lang": "en",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect("create_pdf_job");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");

        // The document is a PDF whose source is a persistent application/pdf
        // asset, and the Job's checkpoint pins the render_pages entry stage even
        // after the hermetic worker fails the dispatch (no engine).
        let document_id = summary.document_id.expect("document_id");
        let document = host
            .host()
            .db
            .get_document_entity(&document_id)
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Pdf);
        assert_eq!(document.source_lang.as_str(), "en");
        let asset_id = match &document.source_ref {
            SourceRef::Asset(reference) => reference.asset_id.clone(),
            other => panic!("unexpected source ref {other:?}"),
        };
        let asset = host.host().db.get_asset(&asset_id).expect("asset");
        assert_eq!(asset.mime_type, "application/pdf");

        let job = host
            .host()
            .db
            .get_job_entity(&summary.id)
            .expect("job entity");
        assert_eq!(job.checkpoint.stage, Stage::RenderPages);

        host.shutdown();
    }

    #[test]
    fn create_subtitle_job_pins_the_subtitle_pipeline_and_stage() {
        let workspace = tempfile::tempdir().expect("workspace");
        let srt = workspace.path().join("sample.srt");
        std::fs::write(&srt, b"1\n00:00:01,000 --> 00:00:03,000\n\xe4\xbb\x8a\xe6\x97\xa5\xe3\x81\xaf\xe6\x99\xb4\xe3\x82\x8c\xe3\x81\xa7\xe3\x81\x99\n").expect("write srt");
        let host = hermetic_job_host(workspace.path());
        let value = host
            .invoke(
                "create_subtitle_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "srt_path": srt.to_string_lossy(),
                    "source_lang": "ja",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect("create_subtitle_job");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");
        let document_id = summary.document_id.expect("document_id");
        let document = host
            .host()
            .db
            .get_document_entity(&document_id)
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Subtitle);
        assert_eq!(document.source_lang.as_str(), "ja");
        let job = host
            .host()
            .db
            .get_job_entity(&summary.id)
            .expect("job entity");
        assert_eq!(job.pipeline, Pipeline::Subtitle);
        assert_eq!(job.stage, Stage::Segment);
        host.shutdown();
    }

    #[test]
    fn create_web_job_drops_the_query_from_the_stored_source() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = hermetic_job_host(workspace.path());
        let value = host
            .invoke(
                "create_web_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "url": "https://example.com/article?utm_source=x#top",
                    "options": {},
                }),
            )
            .expect("create_web_job");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        match &document.source_ref {
            SourceRef::Web(reference) => {
                assert_eq!(reference.canonical_url, "https://example.com/article");
            }
            other => panic!("unexpected source ref {other:?}"),
        }
        let job = host.host().db.get_job_entity(&summary.id).expect("job");
        assert_eq!(job.pipeline, Pipeline::WebLink);
        assert_eq!(job.stage, Stage::ResolveLink);
        host.shutdown();
    }

    #[test]
    fn create_image_job_pins_the_page_ocr_entry_stage() {
        let workspace = tempfile::tempdir().expect("workspace");
        let image = workspace.path().join("page.png");
        std::fs::write(&image, b"\x89PNG\r\n\x1a\nmock").expect("write image");
        let host = hermetic_job_host(workspace.path());
        let value = host
            .invoke(
                "create_image_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "image_path": image.to_string_lossy(),
                    "source_lang": "ja",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect("create_image_job");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Image);
        let job = host.host().db.get_job_entity(&summary.id).expect("job");
        assert_eq!(job.stage, Stage::DetectText);
        host.shutdown();
    }

    #[test]
    fn create_image_job_accepts_a_gif_page() {
        let workspace = tempfile::tempdir().expect("workspace");
        let image = workspace.path().join("page.gif");
        std::fs::write(&image, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").expect("write image");
        let host = hermetic_job_host(workspace.path());
        let value = host
            .invoke(
                "create_image_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "image_path": image.to_string_lossy(),
                    "source_lang": "ja",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect("create_image_job");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Image);
        host.shutdown();
    }

    /// A minimal AVIF header: an ISO-BMFF `ftyp` box whose major and compatible
    /// brands are AVIF, the bytes a browser drag publishes on Windows.
    const AVIF_HEADER: &[u8] = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1";

    #[test]
    fn an_ftyp_box_whose_last_byte_is_not_a_whole_brand_is_not_read_past() {
        assert_eq!(sniff_image_extension(AVIF_HEADER), Some("avif"));
        // Declared 13 bytes: the brand scan stops at the declared box end
        // instead of slicing four bytes past it.
        assert_eq!(
            sniff_image_extension(b"\x00\x00\x00\x0dftypavif\x00"),
            Some("avif")
        );
        // A box smaller than its own `ftyp` fields is not an image at all.
        assert_eq!(sniff_image_extension(b"\x00\x00\x00\x0bftypavif"), None);
    }

    fn create_image_from(host: &crate::jobs::JobHost, image: &Path) -> serde_json::Value {
        host.invoke(
            "create_image_job",
            serde_json::json!({
                "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                "image_path": image.to_string_lossy(),
                "source_lang": "ja",
                "target_lang": "zh-Hans",
                "options": {},
            }),
        )
        .expect("create_image_job")
    }

    #[test]
    fn an_avif_page_with_unknown_suffix_is_stored_as_avif() {
        let workspace = tempfile::tempdir().expect("workspace");
        let image = workspace.path().join("page.dat");
        std::fs::write(&image, AVIF_HEADER).expect("write avif");
        let host = hermetic_job_host(workspace.path());

        let summary: JobSummary =
            serde_json::from_value(create_image_from(&host, &image)).expect("JobSummary");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        let SourceRef::Asset(reference) = &document.source_ref else {
            panic!("an image page is an asset");
        };
        let asset = host.host().db.get_asset(&reference.asset_id).expect("asset");
        assert_eq!(asset.mime_type, "image/avif");
        assert!(
            asset.relative_path.ends_with("source.avif"),
            "{}",
            asset.relative_path
        );
        host.shutdown();
    }

    #[test]
    fn unknown_suffix_and_extensionless_drops_use_the_file_signature() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = hermetic_job_host(workspace.path());
        for (name, bytes, mime) in [
            ("page.dat", b"\x89PNG\r\n\x1a\nfixture".as_slice(), "image/png"),
            ("screenshot", b"\xff\xd8\xfffixture".as_slice(), "image/jpeg"),
        ] {
            let path = workspace.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let summary: JobSummary = serde_json::from_value(create_image_from(&host, &path)).unwrap();
            let document = host.host().db.get_document_entity(&summary.document_id.unwrap()).unwrap();
            let SourceRef::Asset(reference) = document.source_ref else { panic!("missing page") };
            let asset = host.host().db.get_asset(&reference.asset_id).unwrap();
            assert_eq!(asset.mime_type, mime);
        }
        let text = workspace.path().join("notes.txt");
        std::fs::write(&text, b"plain text").unwrap();
        assert_eq!(load_local_image_bytes(text.to_str().unwrap()).unwrap_err().message_key, "image.format");
        host.shutdown();
    }

    #[test]
    fn bytes_that_are_not_an_image_are_refused_before_a_job_exists() {
        let workspace = tempfile::tempdir().expect("workspace");
        let image = workspace.path().join("page.png");
        std::fs::write(&image, b"<html>not an image</html>").expect("write html");
        let host = hermetic_job_host(workspace.path());

        let error = host
            .invoke(
                "create_image_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "image_path": image.to_string_lossy(),
                    "source_lang": "ja",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect_err("non-image bytes must be refused");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message_key.as_str(), "image.format");
        host.shutdown();
    }

    #[test]
    fn create_image_job_downloads_a_direct_image_url() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = hermetic_job_host(workspace.path());
        let url = "https://images.test/shots/page?width=100#top";
        let args = CreateImageJobArgs {
            client_request_id: Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap(),
            image_path: url.to_owned(),
            source_lang: Lang::try_from("ja".to_owned()).unwrap(),
            target_lang: Some(Lang::try_from("zh-Hans".to_owned()).unwrap()),
            options: Default::default(),
        };
        let summary = create_image_job_with_download(host.host(), args, |_, src| {
            assert_eq!(src, url);
            Ok(b"\x89PNG\r\n\x1a\nremote-mock".to_vec())
        })
        .expect("create_image_job from url");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Image);
        assert_eq!(document.title.as_str(), "page");
        let job = host.host().db.get_job_entity(&summary.id).expect("job");
        assert_eq!(job.stage, Stage::DetectText);
        host.shutdown();
    }


    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unsupported_platform_reports_heic_specific_error() {
        let error = heic_to_png_bytes(Path::new("unread-image.heic"))
            .expect_err("non-macOS has no HEIC converter");
        assert_eq!(error.message_key, "image.heic_unsupported");
    }

    #[cfg(target_os = "macos")]

    #[test]
    fn create_image_job_converts_an_iphone_heic_page_to_png() {
        const PNG: [u8; 75] = [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2,
            8, 2, 0, 0, 0, 253, 212, 154, 115, 0, 0, 0, 18, 73, 68, 65, 84, 120, 156, 99, 228,
            58, 17, 197, 192, 192, 192, 196, 0, 6, 0, 13, 234, 1, 48, 69, 215, 120, 140, 0, 0,
            0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let workspace = tempfile::tempdir().expect("workspace");
        let png = workspace.path().join("page.png");
        std::fs::write(&png, PNG).expect("write png");
        let heic = workspace.path().join("page.heic");
        let status = std::process::Command::new("sips")
            .args(["-s", "format", "heic"])
            .arg(&png)
            .arg("--out")
            .arg(&heic)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run sips");
        assert!(status.success(), "sips could not create a HEIC fixture");
        assert_eq!(&heic_to_png_bytes(&heic).expect("convert heic")[..8], b"\x89PNG\r\n\x1a\n");

        let host = hermetic_job_host(workspace.path());
        let value = host
            .invoke(
                "create_image_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "image_path": heic.to_string_lossy(),
                    "source_lang": "ja",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect("create_image_job from heic");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Image);
        host.shutdown();
    }

    #[test]
    fn create_audio_job_copies_the_media_and_pins_the_audio_pipeline() {
        let workspace = tempfile::tempdir().expect("workspace");
        let audio = workspace.path().join("sample.wav");
        std::fs::write(&audio, b"RIFF....WAVE").expect("write audio");
        let host = hermetic_job_host(workspace.path());
        let value = host
            .invoke(
                "create_audio_job",
                serde_json::json!({
                    "client_request_id": Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap().as_str(),
                    "audio_path": audio.to_string_lossy(),
                    "source_lang": "ja",
                    "target_lang": "zh-Hans",
                    "options": {},
                }),
            )
            .expect("create_audio_job");
        let summary: JobSummary = serde_json::from_value(value).expect("JobSummary");
        let document = host
            .host()
            .db
            .get_document_entity(&summary.document_id.expect("document_id"))
            .expect("document");
        assert_eq!(document.kind, DocumentKind::Audio);
        let job = host.host().db.get_job_entity(&summary.id).expect("job");
        assert_eq!(job.pipeline, Pipeline::Audio);
        assert_eq!(job.stage, Stage::Vad);
        host.shutdown();
    }
}

