//! Regressions for T05 stale-reason computation. The execution check must
//! compare the current per-quality user selection with the requested execution
//! fingerprint, not the default provider alone and not any OOM actual model.

use tempfile::TempDir;
use transly_core::*;
use transly_store::{execution_fingerprint, execution_parameters, Database};
use uuid::Uuid;

fn id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("uuid v7")
}

fn lang(value: &str) -> Lang {
    Lang::try_from(value).expect("language")
}

fn label(value: &str) -> Label {
    Label::try_from(value).expect("label")
}

fn digest(seed: u8) -> Digest {
    Digest::of_hex(&format!("{seed:02x}").repeat(32)).expect("digest")
}

fn time() -> Time {
    Time::try_from("2026-12-04T00:00:00.000Z").expect("time")
}

fn later() -> Time {
    Time::try_from("2026-12-04T00:00:01.000Z").expect("time")
}

fn document(title: &str) -> Document {
    Document {
        id: id(),
        kind: DocumentKind::Web,
        title: label(title),
        source_lang: lang("ja"),
        target_lang: lang("zh-Hans"),
        source_ref: SourceRef::Web(WebSourceRef {
            kind: SourceWebTag::Web,
            canonical_url: "https://example.com/stale".to_owned(),
        }),
        source_fingerprint: digest(1),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: label("1"),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("test"),
            pipeline_schema_version: 1,
        },
        created_at: time(),
        updated_at: time(),
    }
}

fn segment(document_id: &Id, ordinal: u32, text: &str) -> Segment {
    Segment {
        id: id(),
        document_id: document_id.clone(),
        ordinal,
        kind: SegmentKind::Sentence,
        source_text: text.to_owned(),
        source_lang: lang("ja"),
        source_revision: 1,
        origin_key: label(&format!("locator-{ordinal}")),
        translatable: true,
        flags: SegmentFlags {
            keyword_blocked: false,
            matched_rule_ids: Vec::new(),
            keyword_rules_version: label("1"),
            needs_review: false,
        },
        created_at: time(),
        updated_at: time(),
    }
}

fn cloud_profile(name: &str, revision: u32, enabled: bool) -> ProviderProfile {
    ProviderProfile {
        id: id(),
        name: label(name),
        kind: ProviderKind::Cloud,
        revision,
        enabled,
        protocol: Protocol::OpenaiChat,
        base_url: Some("https://api.example.com".to_owned()),
        api_key_ref: Some("keychain:stale".to_owned()),
        auth_style: AuthStyle::Bearer,
        model_ref: None,
        models: ProviderModels {
            translate: Some(label("cloud-translate")),
            structured: None,
            fast: None,
            vision: None,
        },
        capabilities: ProviderCapabilities {
            stream: true,
            json_object: true,
            json_schema: false,
            thinking_toggle: false,
            effort_levels: Vec::new(),
            vision: false,
            max_context: Some(8192),
        },
        pricing: ProviderPricing {
            input: Some(0.0),
            output: Some(0.0),
            cache_read: None,
            currency: label("USD"),
        },
        limits: ProviderLimits {
            rpm: None,
            tpm: None,
            concurrency: None,
            rpd: None,
        },
        defaults: ProviderDefaults {
            temperature: 0.2,
            max_tokens: 512,
            thinking: false,
            effort: EffortLevel::None,
            response_format: ResponseFormat::None,
        },
        transport: ProviderTransport {
            timeout_ms: 1_000,
            max_retries: 0,
            proxy_ref: None,
        },
        headers: ProviderHeaders {
            http_referer: None,
            x_title: None,
            subscription_region: None,
        },
        runtime: None,
        created_at: time(),
        updated_at: time(),
    }
}

fn model_asset(manifest_seed: u8, file_seed: u8) -> Asset {
    Asset {
        id: id(),
        document_id: None,
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Model,
        retention: Retention::Persistent,
        relative_path: format!("models/stale-{}.gguf", id()),
        sha256: Some(digest(20)),
        mime_type: "application/octet-stream".to_owned(),
        byte_size: 1_024,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: Some(ModelMetadata {
                catalog_id: label("stale-model"),
                format: ModelFormat::Gguf,
                role: ModelRole::Translate,
                verified: true,
                manifest_hash: digest(manifest_seed),
                files: vec![ModelFile {
                    path: "stale.gguf".to_owned(),
                    sha256: digest(file_seed),
                    byte_size: 1_024,
                }],
            }),
        },
        created_at: time(),
    }
}

fn local_profile(model_ref: Id, name: &str, revision: u32, enabled: bool) -> ProviderProfile {
    let mut profile = cloud_profile(name, revision, enabled);
    profile.kind = ProviderKind::Local;
    profile.protocol = Protocol::LlamaServer;
    profile.base_url = None;
    profile.api_key_ref = None;
    profile.auth_style = AuthStyle::None;
    profile.model_ref = Some(model_ref);
    profile.runtime = Some(ProviderRuntime {
        backend: RuntimeBackend::Auto,
        ctx_size: 4_096,
        kv_type_k: KvCacheType::F16,
        kv_type_v: KvCacheType::F16,
        gpu_layers: 0,
        parallel: 1,
        runtime_version: label("b5000"),
    });
    profile
}

fn model_fingerprint(profile: &ProviderProfile, model: Option<&ModelMetadata>, quality: Quality) -> Digest {
    execution_fingerprint(
        profile,
        model,
        Some(&digest(30)),
        &execution_parameters(&profile.defaults),
        quality,
    )
}

fn translation(
    segment_id: &Id,
    text: &str,
    quality: Quality,
    origin: TranslationOrigin,
    provider_kind: ProvenanceKind,
    profile: Option<&ProviderProfile>,
    model: Option<&ModelMetadata>,
    glossary: Digest,
) -> Translation {
    let (provider_id, provider_revision) = match profile {
        Some(profile) => (Some(profile.id.clone()), Some(profile.revision)),
        None => (None, None),
    };
    let requested = match profile {
        Some(profile) => model_fingerprint(profile, model, quality),
        None => digest(99),
    };
    Translation {
        id: id(),
        segment_id: segment_id.clone(),
        target_lang: lang("zh-Hans"),
        version: 1,
        text: text.to_owned(),
        origin,
        quality,
        provider_profile_id: provider_id,
        provider_profile_revision: provider_revision,
        job_id: None,
        source_revision: 1,
        input_fingerprint: digest(2),
        execution_fingerprint: requested.clone(),
        glossary_fingerprint: glossary,
        context: TranslationContext {
            mode: ContextMode::SentenceWindow,
            segment_ids: Vec::new(),
            source_revisions: Vec::new(),
            context_hash: digest(4),
            prompt_template_version: label("1"),
        },
        provenance: TranslationProvenance {
            model_label: label("stale-model"),
            model_sha256: model.map(|model| model.manifest_hash.clone()),
            runtime_version: profile.and_then(|profile| {
                profile
                    .runtime
                    .as_ref()
                    .map(|runtime| runtime.runtime_version.clone())
            }),
            model_files: model
                .map(|model| {
                    model
                        .files
                        .iter()
                        .map(|file| ModelProvenanceFile {
                            path: file.path.clone(),
                            sha256: file.sha256.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            template_hash: Some(digest(30)),
            requested_execution_fingerprint: requested,
            parameters: profile
                .map(|profile| execution_parameters(&profile.defaults))
                .unwrap_or(TranslationParameters {
                    temperature: 0.2,
                    top_p: None,
                    top_k: None,
                    thinking: false,
                    effort: EffortLevel::None,
                }),
            usage: TranslationUsage {
                input_tokens: None,
                output_tokens: None,
            },
            provider_kind,
            source_text_hash: digest(5),
        },
        qa: TranslationQa {
            back_translation: None,
            flags: Vec::new(),
            reviewed: false,
        },
        is_selected: true,
        created_at: time(),
    }
}

fn open() -> (TempDir, Database) {
    let directory = tempfile::tempdir().expect("tempdir");
    let database = Database::open(directory.path()).expect("open database");
    (directory, database)
}

fn reasons_for(database: &Database, document_id: &Id, segment_id: &Id) -> Vec<StaleReason> {
    let revision = database
        .get_document_entity(document_id)
        .expect("document")
        .revision;
    database
        .list_segments(document_id, None, 50, Some(revision))
        .expect("segments")
        .items
        .into_iter()
        .find(|item| &item.id == segment_id)
        .expect("segment")
        .stale_reasons
}

#[test]
fn quality_override_and_default_selection_drive_execution_staleness() {
    let (_directory, database) = open();
    let doc = document("selection");
    let document_id = doc.id.clone();
    database.insert_document(doc).expect("document");

    let profile_a = cloud_profile("a", 1, true);
    let profile_a_id = profile_a.id.clone();
    let profile_b = cloud_profile("b", 1, true);
    let profile_b_id = profile_b.id.clone();
    let profile_c = cloud_profile("disabled", 1, false);
    let profile_c_id = profile_c.id.clone();
    database.insert_provider_profile(profile_a.clone()).expect("a");
    database.insert_provider_profile(profile_b).expect("b");
    database.insert_provider_profile(profile_c).expect("disabled");
    let glossary = database
        .glossary_fingerprint(&lang("ja"), &lang("zh-Hans"))
        .expect("glossary");

    let standard = segment(&document_id, 0, "standard");
    let standard_id = standard.id.clone();
    database.insert_segment(standard).expect("standard");
    let refined = segment(&document_id, 1, "refined");
    let refined_id = refined.id.clone();
    database.insert_segment(refined).expect("refined");

    let standard_translation = translation(
        &standard_id,
        "标准",
        Quality::Standard,
        TranslationOrigin::Model,
        ProvenanceKind::Cloud,
        Some(&profile_a),
        None,
        glossary.clone(),
    );
    let standard_translation_id = standard_translation.id.clone();
    database.insert_translation(standard_translation).expect("standard translation");
    database
        .select_translation(&standard_id, &standard_translation_id, 1)
        .expect("select standard");

    let refined_translation = translation(
        &refined_id,
        "精修",
        Quality::Refined,
        TranslationOrigin::Model,
        ProvenanceKind::Cloud,
        Some(&profile_a),
        None,
        glossary,
    );
    let refined_translation_id = refined_translation.id.clone();
    database.insert_translation(refined_translation).expect("refined translation");
    database
        .select_translation(&refined_id, &refined_translation_id, 1)
        .expect("select refined");

    // Default alone matches both requested fingerprints.
    database
        .write_settings(1, Some(profile_a_id.clone()), Settings::default(), time())
        .expect("default a");
    assert!(reasons_for(&database, &document_id, &standard_id).is_empty());
    assert!(reasons_for(&database, &document_id, &refined_id).is_empty());

    // An override scoped to `refined` must not touch the standard version.
    let refined_override = Settings {
        quality_overrides: QualityOverrides {
            fast: None,
            standard: None,
            refined: Some(profile_b_id.clone()),
        },
        ..Settings::default()
    };
    database
        .write_settings(2, Some(profile_a_id.clone()), refined_override, later())
        .expect("refined override");
    assert!(reasons_for(&database, &document_id, &standard_id).is_empty());
    assert_eq!(
        reasons_for(&database, &document_id, &refined_id),
        vec![StaleReason::ExecutionChanged]
    );

    // An override scoped to `standard` matches the probe's A to B switch.
    let standard_override = Settings {
        quality_overrides: QualityOverrides {
            fast: None,
            standard: Some(profile_b_id.clone()),
            refined: None,
        },
        ..Settings::default()
    };
    database
        .write_settings(3, Some(profile_a_id.clone()), standard_override, later())
        .expect("standard override");
    assert_eq!(
        reasons_for(&database, &document_id, &standard_id),
        vec![StaleReason::ExecutionChanged]
    );
    assert!(reasons_for(&database, &document_id, &refined_id).is_empty());

    // Switching back to A restores both selections.
    database
        .write_settings(4, Some(profile_a_id.clone()), Settings::default(), later())
        .expect("back to a");
    assert!(reasons_for(&database, &document_id, &standard_id).is_empty());
    assert!(reasons_for(&database, &document_id, &refined_id).is_empty());

    // A cleared default with no override has no selection at all.
    database
        .write_settings(5, None, Settings::default(), later())
        .expect("clear default");
    assert_eq!(
        reasons_for(&database, &document_id, &standard_id),
        vec![StaleReason::ExecutionChanged]
    );
    assert_eq!(
        reasons_for(&database, &document_id, &refined_id),
        vec![StaleReason::ExecutionChanged]
    );

    // An explicit override survives a cleared default.
    let standard_only = Settings {
        quality_overrides: QualityOverrides {
            fast: None,
            standard: Some(profile_a_id.clone()),
            refined: None,
        },
        ..Settings::default()
    };
    database
        .write_settings(6, None, standard_only, later())
        .expect("standard only");
    assert!(reasons_for(&database, &document_id, &standard_id).is_empty());
    assert_eq!(
        reasons_for(&database, &document_id, &refined_id),
        vec![StaleReason::ExecutionChanged]
    );

    // A disabled profile as the default is loaded but unusable, so both
    // qualities have no current execution.
    database
        .write_settings(7, Some(profile_c_id), Settings::default(), later())
        .expect("disabled default");
    assert_eq!(
        reasons_for(&database, &document_id, &standard_id),
        vec![StaleReason::ExecutionChanged]
    );
    assert_eq!(
        reasons_for(&database, &document_id, &refined_id),
        vec![StaleReason::ExecutionChanged]
    );

    // The summary uses the same selection, so stale_count follows.
    database
        .write_settings(8, Some(profile_a_id.clone()), Settings::default(), later())
        .expect("fresh again");
    let summary = database.get_document(&document_id).expect("summary");
    assert_eq!(summary.translated_count, 2);
    assert_eq!(summary.stale_count, 0);
}

#[test]
fn local_model_manifest_files_and_revision_participate_in_the_fingerprint() {
    let (_directory, database) = open();
    let doc = document("local");
    let document_id = doc.id.clone();
    database.insert_document(doc).expect("document");

    let asset = model_asset(40, 41);
    let asset_id = asset.id.clone();
    let model = asset.metadata.model.clone().expect("model metadata");
    database.insert_asset(asset).expect("asset");
    let profile = local_profile(asset_id.clone(), "local-a", 1, true);
    let profile_id = profile.id.clone();
    database.insert_provider_profile(profile.clone()).expect("profile");
    let renamed = local_profile(asset_id, "local-b", 2, true);
    let renamed_id = renamed.id.clone();
    database.insert_provider_profile(renamed.clone()).expect("renamed profile");
    // The helper is pure: every field in the §2.6 object changes the digest.
    let quality = Quality::Standard;
    let base = model_fingerprint(&profile, Some(&model), quality);
    assert_eq!(base, model_fingerprint(&profile, Some(&model), quality));
    assert_ne!(base, model_fingerprint(&profile, None, quality));
    assert_ne!(base, model_fingerprint(&profile, Some(&model), Quality::Refined));
    assert_ne!(base, model_fingerprint(&renamed, Some(&model), quality));
    let other_model = model_metadata(42, 43);
    assert_ne!(base, model_fingerprint(&profile, Some(&other_model), quality));
    let mut parameters = execution_parameters(&profile.defaults);
    parameters.temperature = 0.7;
    assert_ne!(
        base,
        execution_fingerprint(&profile, Some(&model), Some(&digest(30)), &parameters, quality)
    );

    let source = segment(&document_id, 0, "local source");
    let source_id = source.id.clone();
    database.insert_segment(source).expect("segment");
    let glossary = database
        .glossary_fingerprint(&lang("ja"), &lang("zh-Hans"))
        .expect("glossary");
    let item = translation(
        &source_id,
        "本地",
        quality,
        TranslationOrigin::Model,
        ProvenanceKind::Local,
        Some(&profile),
        Some(&model),
        glossary,
    );
    let item_id = item.id.clone();
    database.insert_translation(item).expect("translation");
    database
        .select_translation(&source_id, &item_id, 1)
        .expect("select");

    database
        .write_settings(1, Some(profile_id), Settings::default(), time())
        .expect("default local");
    assert!(reasons_for(&database, &document_id, &source_id).is_empty());

    database
        .write_settings(2, Some(renamed_id), Settings::default(), later())
        .expect("default renamed");
    assert_eq!(
        reasons_for(&database, &document_id, &source_id),
        vec![StaleReason::ExecutionChanged]
    );
}

#[test]
fn cleared_selection_flags_model_drafts_but_user_versions_stay_readable() {
    let (_directory, database) = open();
    let doc = document("user");
    let document_id = doc.id.clone();
    database.insert_document(doc).expect("document");

    let profile = cloud_profile("a", 1, true);
    let profile_id = profile.id.clone();
    database.insert_provider_profile(profile.clone()).expect("profile");
    let glossary = database
        .glossary_fingerprint(&lang("ja"), &lang("zh-Hans"))
        .expect("glossary");

    let model_segment = segment(&document_id, 0, "model source");
    let model_segment_id = model_segment.id.clone();
    database.insert_segment(model_segment).expect("model segment");
    let model_item = translation(
        &model_segment_id,
        "模型",
        Quality::Standard,
        TranslationOrigin::Model,
        ProvenanceKind::Cloud,
        Some(&profile),
        None,
        glossary.clone(),
    );
    let model_item_id = model_item.id.clone();
    database.insert_translation(model_item).expect("model translation");
    database
        .select_translation(&model_segment_id, &model_item_id, 1)
        .expect("select model");

    let user_segment = segment(&document_id, 1, "user source");
    let user_segment_id = user_segment.id.clone();
    database.insert_segment(user_segment).expect("user segment");
    let user_item = translation(
        &user_segment_id,
        "人工译文",
        Quality::Standard,
        TranslationOrigin::User,
        ProvenanceKind::User,
        None,
        None,
        glossary,
    );
    let user_item_id = user_item.id.clone();
    database.insert_translation(user_item).expect("user translation");
    database
        .select_translation(&user_segment_id, &user_item_id, 1)
        .expect("select user");

    // No current selection: the model draft is stale, the manual version is not.
    database
        .write_settings(1, None, Settings::default(), time())
        .expect("no selection");
    assert_eq!(
        reasons_for(&database, &document_id, &model_segment_id),
        vec![StaleReason::ExecutionChanged]
    );
    assert!(reasons_for(&database, &document_id, &user_segment_id).is_empty());

    let revision = database
        .get_document_entity(&document_id)
        .expect("document")
        .revision;
    let page = database
        .list_segments(&document_id, None, 10, Some(revision))
        .expect("page");
    let user = page
        .items
        .iter()
        .find(|item| item.id == user_segment_id)
        .expect("user item");
    assert_eq!(
        user.selected_translation
            .as_ref()
            .and_then(|selection| selection.text.as_deref()),
        Some("人工译文")
    );

    // Selecting A again clears the model draft; the manual version still reads.
    database
        .write_settings(2, Some(profile_id), Settings::default(), later())
        .expect("selection a");
    assert!(reasons_for(&database, &document_id, &model_segment_id).is_empty());
    assert!(reasons_for(&database, &document_id, &user_segment_id).is_empty());
}

#[test]
fn historical_row_without_a_profile_remains_readable() {
    let (_directory, database) = open();
    let doc = document("historical");
    let document_id = doc.id.clone();
    database.insert_document(doc).expect("document");

    // The deleted profile's snapshot survives in provenance, while the foreign
    // key is null. Reading must return the row and flag it, not fail.
    let deleted = cloud_profile("deleted", 1, true);
    database.insert_provider_profile(deleted.clone()).expect("deleted profile");
    let replacement = cloud_profile("replacement", 1, true);
    let replacement_id = replacement.id.clone();
    database.insert_provider_profile(replacement).expect("replacement");
    let glossary = database
        .glossary_fingerprint(&lang("ja"), &lang("zh-Hans"))
        .expect("glossary");

    let source = segment(&document_id, 0, "historical source");
    let source_id = source.id.clone();
    database.insert_segment(source).expect("segment");
    let mut item = translation(
        &source_id,
        "历史",
        Quality::Standard,
        TranslationOrigin::Model,
        ProvenanceKind::Cloud,
        Some(&deleted),
        None,
        glossary,
    );
    item.provider_profile_id = None;
    item.provider_profile_revision = None;
    let item_id = item.id.clone();
    database.insert_translation(item).expect("translation");
    database
        .select_translation(&source_id, &item_id, 1)
        .expect("select");

    database
        .write_settings(1, Some(replacement_id), Settings::default(), time())
        .expect("replacement selection");
    assert_eq!(
        reasons_for(&database, &document_id, &source_id),
        vec![StaleReason::ExecutionChanged]
    );
    let fetched = database.get_translation(&item_id).expect("fetch");
    assert_eq!(fetched.text, "历史");
    assert!(fetched.provider_profile_id.is_none());
}

fn model_metadata(manifest_seed: u8, file_seed: u8) -> ModelMetadata {
    ModelMetadata {
        catalog_id: label("stale-model"),
        format: ModelFormat::Gguf,
        role: ModelRole::Translate,
        verified: true,
        manifest_hash: digest(manifest_seed),
        files: vec![ModelFile {
            path: "stale.gguf".to_owned(),
            sha256: digest(file_seed),
            byte_size: 1_024,
        }],
    }
}
