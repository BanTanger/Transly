use std::collections::BTreeSet;
use std::time::SystemTime;

use tempfile::TempDir;
use transly_core::*;
use transly_store::{
    builtin_migrations, Database, Migration, StoreError, MAX_PAGE_ITEMS, PAGE_UTF8_BUDGET,
    TEXT_REF_THRESHOLD,
};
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
            canonical_url: "https://example.com/article".to_owned(),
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
        origin_key: label(&format!("locator-{ordinal}-{}", segment_count(text))),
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

fn segment_count(text: &str) -> usize {
    text.chars().count()
}

fn asset(document_id: &Id, name: &str) -> Asset {
    Asset {
        id: id(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Page,
        retention: Retention::Persistent,
        relative_path: format!("docs/{name}.png"),
        sha256: Some(digest(9)),
        mime_type: "image/png".to_owned(),
        byte_size: 16,
        page_index: Some(0),
        width_px: Some(10),
        height_px: Some(10),
        duration_ms: None,
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: time(),
    }
}

fn text_block(segment_id: &Id, asset_id: &Id, ordinal: u32, start: u32, end: u32) -> TextBlock {
    TextBlock {
        id: id(),
        segment_id: segment_id.clone(),
        asset_id: Some(asset_id.clone()),
        page_index: Some(0),
        ordinal,
        container_path: ContainerPath::new(vec![0]).expect("container path"),
        source_start: start,
        source_end: end,
        bbox: None,
        polygon: None,
        writing_mode: WritingMode::HorizontalLtr,
        order_source: OrderSource::Extractor,
        confidence: None,
        style: TextBlockStyle {
            font_family: None,
            font_size_norm: None,
            foreground: None,
            background: None,
            stroke_color: None,
            stroke_width_norm: None,
            rotation_deg: 0.0,
            align: TextAlign::Start,
            bubble_polygon: None,
            mask_asset_id: None,
        },
        structure: TextBlockStructure {
            block_type: BlockType::Text,
            heading_level: None,
            list_ordered: None,
            list_index: None,
            row: None,
            column: None,
            language: None,
            links: Vec::new(),
            alt: None,
            title: None,
        },
    }
}

fn translation(
    segment_id: &Id,
    version: u32,
    source_revision: u32,
    text: &str,
    glossary_fingerprint: Digest,
    selected: bool,
) -> Translation {
    let segment_id = segment_id.clone();
    Translation {
        id: id(),
        segment_id: segment_id.clone(),
        target_lang: lang("zh-Hans"),
        version,
        text: text.to_owned(),
        origin: TranslationOrigin::User,
        quality: Quality::Standard,
        provider_profile_id: None,
        provider_profile_revision: None,
        job_id: None,
        source_revision,
        input_fingerprint: digest(2),
        execution_fingerprint: digest(3),
        glossary_fingerprint,
        context: TranslationContext {
            mode: ContextMode::SentenceWindow,
            segment_ids: Vec::new(),
            source_revisions: Vec::new(),
            context_hash: digest(4),
            prompt_template_version: label("1"),
        },
        provenance: TranslationProvenance {
            model_label: label("manual"),
            model_sha256: None,
            runtime_version: None,
            model_files: Vec::new(),
            template_hash: None,
            requested_execution_fingerprint: digest(3),
            parameters: TranslationParameters {
                temperature: 0.2,
                top_p: None,
                top_k: None,
                thinking: false,
                effort: EffortLevel::None,
            },
            usage: TranslationUsage {
                input_tokens: None,
                output_tokens: None,
            },
            provider_kind: ProvenanceKind::User,
            source_text_hash: digest(5),
        },
        qa: TranslationQa {
            back_translation: None,
            flags: Vec::new(),
            reviewed: false,
        },
        is_selected: selected,
        created_at: time(),
    }
}

fn subtitle_cue(document_id: &Id, ordinal: u32) -> SubtitleCue {
    SubtitleCue {
        id: id(),
        document_id: document_id.clone(),
        track_key: label("source-ja"),
        role: SubtitleRole::Source,
        source: Some(SubtitleSource::Srt),
        ordinal,
        start_ms: 0,
        end_ms: 1_000,
        lines: vec!["line".to_owned()],
        speaker: None,
        alignment: SubtitleAlignment::Source,
        fingerprint: digest(6),
        settings: SubtitleCueSettings {
            language: lang("ja"),
            bilingual: false,
            cps_limit: 20.0,
            max_line_chars: 42,
            min_duration_ms: 100,
            max_duration_ms: 7_000,
            gap_ms: 0,
            qa_flags: Vec::new(),
        },
    }
}

fn job(document_id: &Id) -> Job {
    let job_id = id();
    Job {
        id: job_id.clone(),
        document_id: Some(document_id.clone()),
        pipeline: Pipeline::Subtitle,
        state: JobState::Queued,
        stage: Stage::Ingest,
        attempt: 1,
        generation: 1,
        client_request_id: id(),
        idempotency_key: digest(7),
        input_fingerprint: digest(8),
        options_fingerprint: digest(9),
        provider_profile_id: None,
        provider_profile_revision: None,
        execution_fingerprint: digest(10),
        execution: JobExecution {
            requested_fingerprint: digest(10),
            attempts: vec![JobAttempt {
                attempt: 1,
                generation: 1,
                effective_fingerprint: digest(10),
                model_asset_id: None,
                model_manifest_hash: None,
                model_file_hashes: Vec::new(),
                parameters: JobAttemptParameters {
                    runtime: None,
                    defaults: ProviderDefaults {
                        temperature: 0.2,
                        max_tokens: 512,
                        thinking: false,
                        effort: EffortLevel::None,
                        response_format: ResponseFormat::None,
                    },
                    quality: Quality::Standard,
                },
                reason: AttemptReason::Initial,
                committed_any: false,
            }],
        },
        options: JobOptions {
            quality: Quality::Standard,
            target_lang: lang("zh-Hans"),
            provider_profile_id: None,
            source_lang: None,
            output_format: OutputFormat::None,
            bilingual: false,
            polish: false,
            allow_stale_user: false,
            rerun_nonce: None,
            selected_segment_ids: Vec::new(),
            keyword_rules_version: label("1"),
            pipeline_schema_version: 1,
        },
        checkpoint: JobCheckpoint {
            version: 1,
            stage: Stage::Ingest,
            input_fingerprint: digest(8),
            options_fingerprint: digest(9),
            document_revision: Some(1),
            committed_units: Vec::new(),
            asr: None,
            volatile_input_required: false,
        },
        progress: Progress {
            completed: 0,
            total: None,
            unit: ProgressUnit::Step,
        },
        warnings: Vec::new(),
        error: None,
        cancel_requested: false,
        terminal_outcome: None,
        event_seq: 0,
        created_at: time(),
        updated_at: time(),
        finished_at: None,
    }
}

fn cloud_profile(name: &str, enabled: bool) -> ProviderProfile {
    ProviderProfile {
        id: id(),
        name: label(name),
        kind: ProviderKind::Cloud,
        revision: 1,
        enabled,
        protocol: Protocol::OpenaiChat,
        base_url: Some("https://api.example.com".to_owned()),
        api_key_ref: Some("keychain:test".to_owned()),
        auth_style: AuthStyle::Bearer,
        model_ref: None,
        models: ProviderModels {
            translate: Some(label("test-model")),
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

fn open() -> (TempDir, Database) {
    let directory = tempfile::tempdir().expect("tempdir");
    let database = Database::open(directory.path()).expect("open database");
    (directory, database)
}

fn table_names(database: &Database) -> Vec<String> {
    database
        .read(|connection| {
            let mut statement = connection.prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .expect("tables")
}

fn index_names(database: &Database) -> Vec<String> {
    database
        .read(|connection| {
            let mut statement = connection.prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'index' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .expect("indexes")
}

#[test]
fn creates_the_canonical_schema() {
    let (_directory, database) = open();
    assert_eq!(
        table_names(&database),
        vec![
            "asset",
            "document",
            "glossary_term",
            "hidden_job",
            "history_entry",
            "job",
            "model_license_acceptance",
            "provider_profile",
            "segment",
            "settings",
            "subtitle_cue",
            "subtitle_cue_segment",
            "text_block",
            "translation",
        ]
    );
    assert_eq!(
        index_names(&database),
        vec![
            "asset_document_page",
            "asset_job_retention",
            "cue_segment_lookup",
            "cue_translation_lookup",
            "document_recent",
            "history_deduplicate",
            "history_recent",
            "job_document",
            "job_recovery",
            "model_license_acceptance_catalog",
            "text_block_asset",
            "translation_job",
            "translation_selected",
        ]
    );
    let version = database.schema_version().expect("schema version");
    assert_eq!(version, transly_store::CURRENT_SCHEMA_VERSION);
    let strict_tables: i64 = database
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_list
                     WHERE schema = 'main' AND strict = 1 AND type = 'table'
                       AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )
                .map_err(Into::into)
        })
        .expect("strict table count");
    assert_eq!(strict_tables, 14);
}

#[test]
fn a_future_schema_is_rejected_without_any_write() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("transly.sqlite3");
    {
        let database = Database::open(directory.path()).expect("open");
        database.insert_document(document("future")).expect("insert");
    }

    let mut bytes = std::fs::read(&path).expect("read database");
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&path, &bytes).expect("write future version");
    let modified: SystemTime = std::fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    let entries: BTreeSet<String> = std::fs::read_dir(directory.path())
        .expect("entries")
        .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();

    let error = match Database::open(directory.path()) {
        Ok(_) => panic!("future schema must fail"),
        Err(error) => error,
    };
    match error {
        StoreError::DatabaseTooNew { found, supported } => {
            assert_eq!(found, 99);
            assert_eq!(supported, transly_store::CURRENT_SCHEMA_VERSION);
        }
        other => panic!("unexpected error: {other}"),
    }

    assert_eq!(std::fs::read(&path).expect("read after"), bytes);
    assert_eq!(
        std::fs::metadata(&path)
            .expect("metadata after")
            .modified()
            .expect("mtime after"),
        modified
    );
    let after: BTreeSet<String> = std::fs::read_dir(directory.path())
        .expect("entries after")
        .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(after, entries);
}

#[test]
fn every_connection_enables_foreign_keys() {
    let (_directory, database) = open();
    let writer: i64 = database
        .write(|tx| {
            tx.connection()
                .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .map_err(Into::into)
        })
        .expect("writer pragma");
    assert_eq!(writer, 1);
    for _ in 0..8 {
        let reader: i64 = database
            .read(|connection| {
                connection
                    .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                    .map_err(Into::into)
            })
            .expect("reader pragma");
        assert_eq!(reader, 1);
    }

    let orphan = segment(&id(), 0, "orphan");
    let error = database
        .insert_segment(orphan)
        .expect_err("foreign key must reject an orphan segment");
    assert!(matches!(error, StoreError::Sqlite(_)));
}

#[test]
fn cross_document_references_are_rejected() {
    let (_directory, database) = open();
    let document_a = document("a");
    let document_b = document("b");
    let document_a_id = document_a.id.clone();
    let document_b_id = document_b.id.clone();
    database.insert_document(document_a).expect("doc a");
    database.insert_document(document_b).expect("doc b");

    let segment_a = segment(&document_a_id, 0, "alpha");
    let segment_a_id = segment_a.id.clone();
    database.insert_segment(segment_a).expect("segment a");
    let segment_b = segment(&document_b_id, 0, "beta");
    let segment_b_id = segment_b.id.clone();
    database.insert_segment(segment_b).expect("segment b");

    let asset_b = asset(&document_b_id, "b");
    let asset_b_id = asset_b.id.clone();
    database.insert_asset(asset_b).expect("asset b");
    let block = text_block(&segment_a_id, &asset_b_id, 0, 0, 5);
    let error = database
        .insert_text_block(block)
        .expect_err("cross-document text block");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "text_block",
            ..
        }
    ));

    let cue_a = subtitle_cue(&document_a_id, 0);
    let cue_a_id = cue_a.id.clone();
    database.insert_subtitle_cue(cue_a).expect("cue a");
    let mapping = SubtitleCueSegment {
        cue_id: cue_a_id,
        segment_id: segment_b_id.clone(),
        ordinal: 0,
        translation_id: None,
        source_start: 0,
        source_end: 4,
        target_start: None,
        target_end: None,
    };
    let error = database
        .insert_subtitle_cue_segment(mapping)
        .expect_err("cross-document cue mapping");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "subtitle_cue_segment",
            ..
        }
    ));

    let glossary = database
        .glossary_fingerprint(&lang("ja"), &lang("zh-Hans"))
        .expect("glossary");
    let job_b = job(&document_b_id);
    let job_b_id = job_b.id.clone();
    database.insert_job(job_b).expect("job b");
    let mut candidate = translation(&segment_a_id, 1, 1, "译文", glossary, false);
    candidate.job_id = Some(job_b_id);
    let error = database
        .insert_translation(candidate)
        .expect_err("cross-document translation job");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "translation",
            ..
        }
    ));
}

#[test]
fn a_failed_migration_rolls_back_and_keeps_a_readable_backup() {
    let builtin = builtin_migrations();
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("transly.sqlite3");
    let document_id = {
        let database =
            Database::open_with_migrations(&path, &builtin[..2]).expect("open");
        let document = document("before migration");
        let id = document.id.clone();
        database.insert_document(document).expect("insert");
        id
    };

    let migrations = [
        builtin[0],
        builtin[1],
        Migration::new(
            3,
            "broken",
            "CREATE TABLE interrupted (id INTEGER PRIMARY KEY);\n\
             INSERT INTO missing_table VALUES (1);",
        ),
    ];
    let error = match Database::open_with_migrations(&path, &migrations) {
        Ok(_) => panic!("migration must fail"),
        Err(error) => error,
    };
    let backup = match error {
        StoreError::MigrationFailed { backup_path, .. } => {
            backup_path.expect("pre-migration backup")
        }
        other => panic!("unexpected error: {other}"),
    };
    assert!(backup.exists(), "backup must exist at {}", backup.display());

    let database = Database::open_file(&path).expect("old database still opens");
    let version = database.schema_version().expect("version");
    assert_eq!(version, transly_store::CURRENT_SCHEMA_VERSION);
    let document_count: i64 = database
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM document WHERE id = ?1",
                    rusqlite::params![document_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(Into::into)
        })
        .expect("document survives");
    assert_eq!(document_count, 1);
    let interrupted: i64 = database
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'interrupted'",
                    [],
                    |row| row.get(0),
                )
                .map_err(Into::into)
        })
        .expect("rolled back table");
    assert_eq!(interrupted, 0);

    let copy = Database::open_file(&backup).expect("backup opens");
    let copied_document: i64 = copy
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM document WHERE id = ?1",
                    rusqlite::params![document_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(Into::into)
        })
        .expect("backup content");
    assert_eq!(copied_document, 1);
}

#[test]
fn migrating_to_v4_keeps_provider_profiles_and_their_references() {
    let builtin = builtin_migrations();
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("transly.sqlite3");
    let profile_id = {
        let database =
            Database::open_with_migrations(&path, &builtin[..3]).expect("open v3");
        let mut profile = cloud_profile("legacy-anthropic", true);
        profile.protocol = Protocol::AnthropicMessages;
        profile.auth_style = AuthStyle::XApiKey;
        let profile_id = profile.id.clone();
        database.insert_provider_profile(profile).expect("profile");
        let mut settings = Settings::default();
        settings.cloud_enabled = true;
        database
            .write_settings(1, Some(profile_id.clone()), settings, time())
            .expect("settings point at the profile");
        assert_eq!(database.schema_version().expect("version"), 3);
        profile_id
    };

    let database =
        Database::open_with_migrations(&path, &builtin[..4]).expect("migrated database");
    assert_eq!(database.schema_version().expect("version"), 4);

    // The rebuilt table keeps the row and the Settings reference to it.
    let profile = database
        .get_provider_profile(&profile_id)
        .expect("profile row survives");
    assert_eq!(profile.protocol, Protocol::AnthropicMessages);
    assert_eq!(profile.auth_style, AuthStyle::XApiKey);
    let settings = database.get_settings().expect("settings").expect("row");
    assert_eq!(
        settings.default_provider_profile_id.as_ref(),
        Some(&profile_id)
    );
    assert!(settings.value.cloud_enabled);

    // The widened CHECK accepts the new protocol.
    let mut google = cloud_profile("google", true);
    google.protocol = Protocol::GoogleTranslate;
    google.auth_style = AuthStyle::QueryKey;
    let google_id = google.id.clone();
    database
        .insert_provider_profile(google)
        .expect("google-translate profile");
    let stored = database
        .get_provider_profile(&google_id)
        .expect("google row");
    assert_eq!(stored.protocol, Protocol::GoogleTranslate);

    // `migrate()` turned foreign key enforcement back on, so a row that points
    // at a missing Job is still refused.
    let missing_job = id();
    let refused = database.write(move |tx| {
        tx.connection().execute(
            "INSERT INTO hidden_job (job_id, hidden_at) VALUES (?1, ?2)",
            rusqlite::params![missing_job.as_str(), "2026-12-04T00:00:00.000Z"],
        )?;
        Ok(())
    });
    assert!(
        refused.is_err(),
        "foreign keys stay enforced after the table rebuild"
    );
}

#[test]
fn migrating_to_v5_seeds_the_keyless_machine_translation_profiles() {
    let builtin = builtin_migrations();
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("transly.sqlite3");
    let profile_id = {
        let database = Database::open_with_migrations(&path, &builtin[..4]).expect("open v4");
        let mut profile = cloud_profile("legacy-anthropic", true);
        profile.protocol = Protocol::AnthropicMessages;
        profile.auth_style = AuthStyle::XApiKey;
        let profile_id = profile.id.clone();
        database.insert_provider_profile(profile).expect("profile");
        let mut settings = Settings::default();
        settings.cloud_enabled = true;
        database
            .write_settings(1, Some(profile_id.clone()), settings, time())
            .expect("settings point at the profile");
        assert_eq!(database.schema_version().expect("version"), 4);
        profile_id
    };

    let database = Database::open_file(&path).expect("migrated database");
    assert_eq!(
        database.schema_version().expect("version"),
        transly_store::CURRENT_SCHEMA_VERSION
    );

    // The table rebuild keeps the row that was already there.
    let existing = database
        .get_provider_profile(&profile_id)
        .expect("existing profile survives");
    assert_eq!(existing.protocol, Protocol::AnthropicMessages);
    assert_eq!(existing.auth_style, AuthStyle::XApiKey);

    // Both free presets arrive keyless and read back as canonical profiles.
    let google_id = Id::try_from("019ba100-0000-7000-8000-00000000b001".to_owned())
        .expect("seed id");
    let google = database
        .get_provider_profile(&google_id)
        .expect("google-web seed");
    assert_eq!(google.name.as_str(), "Google 翻译（免费）");
    assert_eq!(google.protocol, Protocol::GoogleWeb);
    assert_eq!(google.auth_style, AuthStyle::None);
    assert_eq!(google.api_key_ref, None);
    assert_eq!(
        google.base_url.as_deref(),
        Some("https://clients5.google.com/translate_a/t")
    );
    assert!(google.enabled);
    assert_eq!(
        google.models.translate.as_ref().map(Label::as_str),
        Some("nmt")
    );

    let edge_id = Id::try_from("019ba100-0000-7000-8000-00000000b002".to_owned())
        .expect("seed id");
    let edge = database
        .get_provider_profile(&edge_id)
        .expect("microsoft-edge seed");
    assert_eq!(edge.name.as_str(), "Microsoft 翻译（免费）");
    assert_eq!(edge.protocol, Protocol::MicrosoftEdge);
    assert_eq!(edge.auth_style, AuthStyle::None);
    assert_eq!(edge.api_key_ref, None);
    assert_eq!(
        edge.base_url.as_deref(),
        Some("https://edge.microsoft.com/translate/translatetext")
    );

    // An operator who already selected a provider keeps it; the seeded engine
    // only fills an empty selection.
    let settings = database.get_settings().expect("settings").expect("row");
    assert_eq!(
        settings.default_provider_profile_id.as_ref(),
        Some(&profile_id)
    );
    assert_eq!(settings.revision, 1);
    assert!(settings.value.cloud_enabled);
}

#[test]
fn migrating_to_v5_fills_only_an_empty_provider_selection() {
    let builtin = builtin_migrations();
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("transly.sqlite3");
    {
        let database = Database::open_with_migrations(&path, &builtin[..4]).expect("open v4");
        database
            .write_settings(1, None, Settings::default(), time())
            .expect("settings without a selection");
        assert_eq!(database.schema_version().expect("version"), 4);
    }

    let database = Database::open_file(&path).expect("migrated database");
    let settings = database.get_settings().expect("settings").expect("row");
    assert_eq!(
        settings
            .default_provider_profile_id
            .as_ref()
            .map(Id::as_str),
        Some("019ba100-0000-7000-8000-00000000b001")
    );
    // Seeding the selection is the only settings write; the cloud switch is
    // still the operator's call.
    assert_eq!(settings.revision, 2);
    assert!(!settings.value.cloud_enabled);
}

#[test]
fn text_blocks_and_history_use_the_same_pagination_rules() {
    let (_directory, database) = open();
    let document = document("blocks");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let segment = segment(&document_id, 0, "0123456789abcdefghij");
    let segment_id = segment.id.clone();
    database.insert_segment(segment).expect("segment");
    let page_asset = asset(&document_id, "page");
    let asset_id = page_asset.id.clone();
    database.insert_asset(page_asset).expect("asset");

    database
        .insert_text_block(text_block(&segment_id, &asset_id, 0, 0, 5))
        .expect("block 0");
    database
        .insert_text_block(text_block(&segment_id, &asset_id, 1, 5, 10))
        .expect("block 1");
    let document_revision = database
        .get_document_entity(&document_id)
        .expect("document revision")
        .revision;
    let first = database
        .list_text_blocks(&segment_id, None, 1, document_revision)
        .expect("first block page");
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].ordinal, 0);
    let cursor = first.next_cursor.expect("block cursor");
    let second = database
        .list_text_blocks(&segment_id, Some(cursor), 1, document_revision)
        .expect("second block page");
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].ordinal, 1);
    assert!(second.next_cursor.is_none());

    let history_id = id();
    let entry = HistoryEntry {
        id: history_id.clone(),
        document_id: Some(document_id),
        kind: DocumentKind::Text,
        title: label("history"),
        snapshot: HistorySnapshot {
            source_lang: lang("ja"),
            target_lang: lang("zh-Hans"),
            quality: Quality::Standard,
            items: vec![
                HistoryItem {
                    ordinal: 0,
                    source: "長".repeat(2_000),
                    target: Some("长".repeat(2_000)),
                    start_ms: None,
                    end_ms: None,
                    keyword_blocked: false,
                },
                HistoryItem {
                    ordinal: 1,
                    source: "short".to_owned(),
                    target: Some("短".to_owned()),
                    start_ms: Some(0),
                    end_ms: Some(1_000),
                    keyword_blocked: false,
                },
            ],
        },
        snapshot_hash: digest(11),
        saved_at: time(),
    };
    database.insert_history_entry(entry).expect("history");
    let page = database
        .list_history_items(&history_id, None, 1)
        .expect("history page");
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].source.is_none());
    let reference = page.items[0].source_text_ref.as_ref().expect("history ref");
    assert_eq!(reference.entity_kind, TextEntityKind::History);
    let range = database
        .read_text_range(
            TextEntityKind::History,
            &history_id,
            "items.0.source",
            1,
            0,
            262_144,
        )
        .expect("history range");
    assert_eq!(range.text, "長".repeat(2_000));
    let cursor = page.next_cursor.expect("history cursor");
    let page = database
        .list_history_items(&history_id, Some(cursor), 1)
        .expect("history second page");
    assert_eq!(page.items[0].ordinal, 1);
    assert!(page.next_cursor.is_none());
}

#[test]
fn job_warnings_paginate_and_bind_event_seq() {
    let (_directory, database) = open();
    let document = document("warnings");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let mut job = job(&document_id);
    job.warnings = (0..3)
        .map(|index| Warning {
            code: WarningCode::KeywordBlocked,
            stage: Stage::Translate,
            segment_ids: Vec::new(),
            asset_ids: Vec::new(),
            message_key: label(&format!("warning-{index}")),
        })
        .collect();
    let job_id = job.id.clone();
    database.insert_job(job).expect("job");

    let first = database
        .list_job_warnings(&job_id, None, 2)
        .expect("first warning page");
    assert_eq!(first.items.len(), 2);
    let cursor = first.next_cursor.expect("warning cursor");
    let second = database
        .list_job_warnings(&job_id, Some(cursor.clone()), 2)
        .expect("second warning page");
    assert_eq!(second.items.len(), 1);
    assert!(second.next_cursor.is_none());

    let mut job = database.get_job_entity(&job_id).expect("job");
    job.event_seq = 1;
    database.update_job(job, 1).expect("update job");
    let stale = database
        .list_job_warnings(&job_id, Some(cursor), 2)
        .expect_err("warning cursor stale");
    assert!(matches!(stale, StoreError::CursorStale));
}

#[test]
fn a_job_error_persisted_before_component_still_loads() {
    let (_directory, database) = open();
    let document = document("legacy-error");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");

    let mut job = job(&document_id);
    job.state = JobState::Failed;
    job.stage = Stage::Cleanup;
    job.terminal_outcome = Some(TerminalOutcome::Failed);
    job.finished_at = Some(time());
    job.error = Some(JobError {
        code: ErrorCode::DependencyMissing,
        domain: None,
        domain_code: None,
        stage: Stage::Translate,
        retryable: false,
        message_key: label("error.dependency_missing"),
        details: JobErrorDetails {
            segment_id: Some(id()),
            asset_id: None,
            component: None,
            model_download: None,
            model_install_error: None,
        },
    });

    // A row written by a build before `component` existed: `details` carries
    // `segment_id`/`asset_id` but no `component` key. Serialize the typed error
    // and strip the key so the stored bytes match the legacy shape exactly.
    let legacy_error_json = {
        let mut value = serde_json::to_value(job.error.as_ref().expect("error set"))
            .expect("serialize error");
        value["details"]
            .as_object_mut()
            .expect("details object")
            .remove("component");
        serde_json::to_string(&value).expect("legacy error json")
    };

    let job_id = job.id.clone();
    database.insert_job(job).expect("insert job");
    let id_for_sql = job_id.clone();
    database
        .write(move |tx| {
            tx.connection().execute(
                "UPDATE job SET error_json = ?1, options_json = json_remove(options_json, '$.source_lang') WHERE id = ?2",
                rusqlite::params![legacy_error_json, id_for_sql.as_str()],
            )?;
            Ok(())
        })
        .expect("rewrite error_json to the legacy shape");

    // `list_jobs` reads every page through `get_job`; the legacy row must load
    // with `component` defaulted to `None` rather than fail the whole page.
    let summary = database.get_job(&job_id).expect("legacy job loads");
    let error = summary.error.expect("failed job keeps its error");
    assert_eq!(error.details.component, None, "missing component defaults to None");

    let entity = database.get_job_entity(&job_id).expect("legacy entity loads");
    assert_eq!(entity.options.source_lang, None);
    assert_eq!(
        entity.error.expect("error").details.component,
        None,
        "missing component defaults to None on the entity"
    );
}

#[test]
fn pagination_cursors_and_revisions_stay_consistent() {
    let (_directory, database) = open();
    let document = document("paging");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let mut segment_ids = Vec::new();
    for ordinal in 0..250 {
        let item = segment(&document_id, ordinal, &format!("segment {ordinal}"));
        segment_ids.push(item.id.clone());
        database.insert_segment(item).expect("segment");
    }

    let revision = database
        .get_document_entity(&document_id)
        .expect("document revision")
        .revision;
    let mut cursor: Option<String> = None;
    let mut seen = BTreeSet::new();
    let mut pages = 0;
    loop {
        let page = database
            .list_segments(&document_id, cursor.take(), 37, Some(revision))
            .expect("page");
        assert!(page.items.len() <= MAX_PAGE_ITEMS);
        assert!(serde_json::to_vec(&page).expect("json").len() <= PAGE_UTF8_BUDGET);
        for item in &page.items {
            assert!(seen.insert(item.id.as_str().to_owned()));
        }
        pages += 1;
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(seen.len(), 250);
    assert_eq!(pages, 7);

    let first_page = database
        .list_segments(&document_id, None, 10, None)
        .expect("first page");
    let old_cursor = first_page.next_cursor.expect("cursor");

    let first = first_page.items[0].id.clone();
    let replaced = database
        .replace_segment_source(
            &document_id,
            &first,
            revision,
            1,
            "changed source".to_owned(),
            later(),
        )
        .expect("replace");
    assert_eq!(replaced.document_revision, revision + 1);
    assert_eq!(replaced.source_revision, 2);
    let stale = database
        .list_segments(
            &document_id,
            Some(old_cursor.clone()),
            10,
            Some(revision + 1),
        )
        .expect_err("old revision cursor");
    assert!(matches!(stale, StoreError::CursorStale));
    let current = database
        .list_segments(&document_id, Some(old_cursor), 10, None)
        .expect_err("old cursor revision");
    assert!(matches!(current, StoreError::CursorStale));

    let page = database
        .list_segments(&document_id, None, 100, Some(revision + 1))
        .expect("new revision page");
    assert_eq!(page.document_revision, revision + 1);
    assert_eq!(page.items[0].source_revision, 2);
    assert_eq!(page.items[0].source_text.as_deref(), Some("changed source"));

    let mut ordered = segment_ids;
    ordered.rotate_left(1);
    let reordered = database
        .reorder_segments(&document_id, revision + 1, ordered, later())
        .expect("reorder");
    assert_eq!(reordered, revision + 2);
}

#[test]
fn large_texts_use_text_refs_and_ranges_reconstruct_exactly() {
    let (_directory, database) = open();
    let document = document("large");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let payload = "a\u{1}😀漢\n🌍\u{7f}b".repeat(700);
    assert!(payload.len() > TEXT_REF_THRESHOLD);
    let source_segment = segment(&document_id, 0, &payload);
    let segment_id = source_segment.id.clone();
    database.insert_segment(source_segment).expect("segment");

    let page = database
        .list_segments(&document_id, None, 10, None)
        .expect("page");
    let item = &page.items[0];
    assert!(item.source_text.is_none());
    let reference = item.source_text_ref.as_ref().expect("text ref");
    assert_eq!(reference.entity_kind, TextEntityKind::Segment);
    assert_eq!(reference.total_scalars, payload.chars().count() as u32);

    let mut offset = 0u32;
    let mut rebuilt = String::new();
    loop {
        let range = database
            .read_text_range(
                TextEntityKind::Segment,
                &segment_id,
                "source_text",
                1,
                offset,
                97,
            )
            .expect("range");
        assert!(range.text.len() <= 97);
        rebuilt.push_str(&range.text);
        match range.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(rebuilt, payload);

    let control = "\u{1}".repeat(200_000);
    let segment = segment(&document_id, 1, &control);
    let segment_id = segment.id.clone();
    database.insert_segment(segment).expect("control segment");
    let range = database
        .read_text_range(
            TextEntityKind::Segment,
            &segment_id,
            "source_text",
            1,
            0,
            262_144,
        )
        .expect("escaped range");
    assert!(range.next_offset.is_some());
    assert!(serde_json::to_vec(&range).expect("json").len() <= PAGE_UTF8_BUDGET);
    let mut rebuilt = range.text.clone();
    let mut next = range.next_offset.expect("more");
    loop {
        let chunk = database
            .read_text_range(
                TextEntityKind::Segment,
                &segment_id,
                "source_text",
                1,
                next,
                262_144,
            )
            .expect("chunk");
        rebuilt.push_str(&chunk.text);
        match chunk.next_offset {
            Some(value) => next = value,
            None => break,
        }
    }
    assert_eq!(rebuilt, control);

    let conflict = database
        .read_text_range(
            TextEntityKind::Segment,
            &segment_id,
            "source_text",
            2,
            0,
            16,
        )
        .expect_err("revision conflict");
    assert!(matches!(conflict, StoreError::RevisionConflict));
    let argument = database
        .read_text_range(
            TextEntityKind::Segment,
            &segment_id,
            "source_text",
            1,
            0,
            3,
        )
        .expect_err("max_bytes");
    assert!(matches!(argument, StoreError::InvalidArgument(_)));
    let offset = database
        .read_text_range(
            TextEntityKind::Segment,
            &segment_id,
            "source_text",
            1,
            300_000,
            16,
        )
        .expect_err("offset");
    assert!(matches!(offset, StoreError::InvalidArgument(_)));
}

#[test]
fn source_changes_make_old_translations_stale_and_keep_versions() {
    let (_directory, database) = open();
    let document = document("translation");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let segment = segment(&document_id, 0, "original");
    let segment_id = segment.id.clone();
    database.insert_segment(segment).expect("segment");
    let glossary = database
        .glossary_fingerprint(&lang("ja"), &lang("zh-Hans"))
        .expect("glossary");

    let first = translation(&segment_id, 1, 1, "第一版", glossary.clone(), false);
    let first_id = first.id.clone();
    database.insert_translation(first).expect("translation");
    let selected = database
        .select_translation(&segment_id, &first_id, 1)
        .expect("select");
    assert_eq!(selected.text.as_deref(), Some("第一版"));

    let mut summary = database.get_document(&document_id).expect("summary");
    assert_eq!(summary.translated_count, 1);
    assert_eq!(summary.stale_count, 0);

    let revision = database
        .get_document_entity(&document_id)
        .expect("document revision")
        .revision;
    database
        .replace_segment_source(
            &document_id,
            &segment_id,
            revision,
            1,
            "revised".to_owned(),
            later(),
        )
        .expect("replace");

    summary = database.get_document(&document_id).expect("stale summary");
    assert_eq!(summary.translated_count, 0);
    assert_eq!(summary.stale_count, 1);
    let page = database
        .list_segments(&document_id, None, 10, Some(revision + 1))
        .expect("page");
    assert_eq!(
        page.items[0].stale_reasons,
        vec![StaleReason::SourceChanged]
    );

    let second = translation(&segment_id, 2, 2, "第二版", glossary, false);
    let second_id = second.id.clone();
    database.insert_translation(second).expect("second version");
    let selected = database
        .select_translation(&segment_id, &second_id, 2)
        .expect("select second");
    assert_eq!(selected.version, 2);
    let old = database
        .get_translation(&first_id)
        .expect("old version still readable");
    assert!(!old.is_selected);
    let summary = database.get_document(&document_id).expect("fresh summary");
    assert_eq!(summary.translated_count, 1);
    assert_eq!(summary.stale_count, 0);
}

#[test]
fn structural_writes_advance_revision_once_per_transaction() {
    let (_directory, database) = open();
    let document = document("revision");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    assert_eq!(
        database
            .get_document_entity(&document_id)
            .expect("document")
            .revision,
        1
    );

    let batch: Vec<Segment> = (0..20)
        .map(|ordinal| segment(&document_id, ordinal, &format!("s{ordinal}")))
        .collect();
    database
        .write(move |tx| -> Result<(), StoreError> {
            for item in &batch {
                tx.insert_segment(item)?;
            }
            Ok(())
        })
        .expect("batch of segments");
    assert_eq!(
        database
            .get_document_entity(&document_id)
            .expect("document")
            .revision,
        2,
        "one structural transaction advances the revision once"
    );

    let page = database
        .list_segments(&document_id, None, 5, Some(2))
        .expect("first page");
    let cursor = page.next_cursor.clone().expect("cursor");
    let first_id = page.items[0].id.clone();

    database
        .insert_segment(segment(&document_id, 20, "s20"))
        .expect("append segment");
    assert_eq!(
        database
            .get_document_entity(&document_id)
            .expect("document")
            .revision,
        3
    );
    let stale = database
        .list_segments(&document_id, Some(cursor), 5, Some(3))
        .expect_err("cursor from the previous revision");
    assert!(matches!(stale, StoreError::CursorStale));

    let asset = asset(&document_id, "revision-page");
    let asset_id = asset.id.clone();
    database.insert_asset(asset).expect("asset");
    database
        .insert_text_block(text_block(&first_id, &asset_id, 0, 0, 2))
        .expect("text block");
    assert_eq!(
        database
            .get_document_entity(&document_id)
            .expect("document")
            .revision,
        4
    );
}

#[test]
fn text_block_metadata_budget_counts_json_escaping() {
    let (_directory, database) = open();
    let document = document("block-budget");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let segment = segment(&document_id, 0, "0123456789");
    let segment_id = segment.id.clone();
    database.insert_segment(segment).expect("segment");
    let asset = asset(&document_id, "budget-page");
    let asset_id = asset.id.clone();
    database.insert_asset(asset).expect("asset");

    // 65535 control characters pass a raw byte check but JSON escapes each to
    // six bytes, so the encoded item is far past the 64 KiB entry budget.
    let mut escaped = text_block(&segment_id, &asset_id, 0, 0, 2);
    escaped.structure.alt = Some("\u{1}".repeat(64 * 1024 - 1));
    let error = database
        .insert_text_block(escaped)
        .expect_err("encoded alt over budget");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "text_block",
            ..
        }
    ));

    let mut raw = text_block(&segment_id, &asset_id, 0, 0, 2);
    raw.structure.title = Some("a".repeat(64 * 1024));
    let error = database
        .insert_text_block(raw)
        .expect_err("raw title over budget");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "text_block",
            ..
        }
    ));

    // Two near-budget but legal items still fit one page under 768 KiB.
    let mut accepted = text_block(&segment_id, &asset_id, 0, 0, 2);
    accepted.structure.alt = Some("a".repeat(60_000));
    accepted.structure.title = Some("b".repeat(60_000));
    let block_id = accepted.id.clone();
    database.insert_text_block(accepted).expect("accepted block");
    let revision = database
        .get_document_entity(&document_id)
        .expect("document")
        .revision;
    let page = database
        .list_text_blocks(&segment_id, None, 100, revision)
        .expect("block page");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, block_id);
    assert!(serde_json::to_vec(&page).expect("json").len() <= PAGE_UTF8_BUDGET);
}

#[test]
fn text_block_links_cannot_sum_past_one_page() {
    let (_directory, database) = open();
    let document = document("block-page-budget");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let segment = segment(&document_id, 0, "0123456789");
    let segment_id = segment.id.clone();
    database.insert_segment(segment).expect("segment");
    let asset = asset(&document_id, "page-budget-page");
    let asset_id = asset.id.clone();
    database.insert_asset(asset).expect("asset");

    // 64 legal-length links of control characters each stay under the 64 KiB
    // item budget but make the encoded block 789 KB, past one 768 KiB page.
    let escaped_link = TextLink {
        range: Range::new(0, 1).expect("range"),
        href: "\u{1}".repeat(2_048),
    };
    let mut overflow = text_block(&segment_id, &asset_id, 0, 0, 2);
    overflow.structure.links = vec![escaped_link; 64];
    let error = database
        .insert_text_block(overflow)
        .expect_err("links summing past one page");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "text_block",
            ..
        }
    ));

    // The design cap of 64 links by 2048 plain UTF-8 bytes still fits a page.
    let plain_link = TextLink {
        range: Range::new(0, 1).expect("range"),
        href: "a".repeat(2_048),
    };
    let mut accepted = text_block(&segment_id, &asset_id, 0, 0, 2);
    accepted.structure.links = vec![plain_link; 64];
    let block_id = accepted.id.clone();
    database
        .insert_text_block(accepted)
        .expect("64 plain links fit one page");
    let revision = database
        .get_document_entity(&document_id)
        .expect("document")
        .revision;
    let page = database
        .list_text_blocks(&segment_id, None, 100, revision)
        .expect("block page");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, block_id);
    assert!(serde_json::to_vec(&page).expect("json").len() <= PAGE_UTF8_BUDGET);
}

#[test]
fn job_warning_changes_require_a_strictly_newer_event_seq() {
    let (_directory, database) = open();
    let document = document("warning-seq");
    let document_id = document.id.clone();
    database.insert_document(document).expect("document");
    let mut job = job(&document_id);
    job.warnings = (0..3)
        .map(|index| Warning {
            code: WarningCode::KeywordBlocked,
            stage: Stage::Translate,
            segment_ids: Vec::new(),
            asset_ids: Vec::new(),
            message_key: label(&format!("warning-{index}")),
        })
        .collect();
    let job_id = job.id.clone();
    database.insert_job(job).expect("job");
    let first = database
        .list_job_warnings(&job_id, None, 2)
        .expect("first page");
    let cursor = first.next_cursor.expect("warning cursor");

    let mut changed = database.get_job_entity(&job_id).expect("job");
    changed.warnings = (0..4)
        .map(|index| Warning {
            code: WarningCode::KeywordBlocked,
            stage: Stage::Translate,
            segment_ids: Vec::new(),
            asset_ids: Vec::new(),
            message_key: label(&format!("changed-{index}")),
        })
        .collect();
    assert_eq!(changed.event_seq, 0);
    let error = database
        .update_job(changed.clone(), 1)
        .expect_err("warnings changed under the same event_seq");
    assert!(matches!(error, StoreError::RevisionConflict));

    changed.event_seq = 1;
    database.update_job(changed, 1).expect("newer event_seq");
    let stale = database
        .list_job_warnings(&job_id, Some(cursor), 2)
        .expect_err("cursor from the previous warning set");
    assert!(matches!(stale, StoreError::CursorStale));

    let mut backwards = database.get_job_entity(&job_id).expect("job");
    backwards.event_seq = 0;
    let error = database
        .update_job(backwards, 1)
        .expect_err("backwards event_seq");
    assert!(matches!(error, StoreError::RevisionConflict));
}

#[test]
fn settings_writes_are_compare_and_swap_and_validate_overrides() {
    let (_directory, database) = open();
    let profile = cloud_profile("settings-default", true);
    let profile_id = profile.id.clone();
    database
        .insert_provider_profile(profile)
        .expect("provider profile");
    database
        .write_settings(1, Some(profile_id.clone()), Settings::default(), time())
        .expect("initial settings");
    assert_eq!(
        database.get_settings().expect("settings").expect("row").revision,
        1
    );

    let stale = database
        .write_settings(3, Some(profile_id.clone()), Settings::default(), later())
        .expect_err("revision 3 over revision 1");
    assert!(matches!(stale, StoreError::RevisionConflict));
    let replay = database
        .write_settings(1, Some(profile_id.clone()), Settings::default(), later())
        .expect_err("replayed revision 1");
    assert!(matches!(replay, StoreError::RevisionConflict));
    assert_eq!(
        database.get_settings().expect("settings").expect("row").revision,
        1
    );

    let overrides = Settings {
        quality_overrides: QualityOverrides {
            fast: Some(profile_id.clone()),
            standard: Some(profile_id.clone()),
            refined: None,
        },
        ..Settings::default()
    };
    database
        .write_settings(2, Some(profile_id.clone()), overrides, later())
        .expect("the same profile may serve several qualities");
    assert_eq!(
        database.get_settings().expect("settings").expect("row").revision,
        2
    );

    let disabled = cloud_profile("settings-disabled", false);
    let disabled_id = disabled.id.clone();
    database
        .insert_provider_profile(disabled)
        .expect("disabled profile");
    let disabled_override = Settings {
        quality_overrides: QualityOverrides {
            fast: Some(disabled_id),
            ..QualityOverrides::default()
        },
        ..Settings::default()
    };
    let error = database
        .write_settings(
            3,
            Some(profile_id.clone()),
            disabled_override,
            later(),
        )
        .expect_err("disabled override");
    assert!(matches!(
        error,
        StoreError::InvalidEntity {
            entity: "settings",
            ..
        }
    ));

    let missing_override = Settings {
        quality_overrides: QualityOverrides {
            standard: Some(id()),
            ..QualityOverrides::default()
        },
        ..Settings::default()
    };
    let error = database
        .write_settings(3, Some(profile_id.clone()), missing_override, later())
        .expect_err("unknown override profile");
    assert!(matches!(error, StoreError::NotFound("provider_profile")));
    assert_eq!(
        database.get_settings().expect("settings").expect("row").revision,
        2
    );
}

#[test]
fn existing_version_zero_database_keeps_an_openable_backup_on_migration_failure() {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path().join("existing.sqlite3");
    let original = rusqlite::Connection::open(&path).expect("original database");
    original.execute_batch(
        "CREATE TABLE original(value TEXT); INSERT INTO original VALUES('preserve me'); PRAGMA user_version=0;",
    ).expect("original content");
    drop(original);
    let migrations = [Migration::new(1, "failing_initial",
        "CREATE TABLE partial(id INTEGER); SELECT missing FROM no_such_table;")];
    let error = match Database::open_with_migrations(&path, &migrations) {
        Ok(_) => panic!("migration unexpectedly succeeded"),
        Err(error) => error,
    };
    let backup = error.backup_path().expect("existing v0 requires a recovery backup");
    for database_path in [path.as_path(), backup] {
        let connection = rusqlite::Connection::open(database_path).expect("open recovery source");
        let text: String = connection.query_row("SELECT value FROM original", [], |row| row.get(0)).expect("original row");
        assert_eq!(text, "preserve me");
        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0)).expect("version");
        assert_eq!(version, 0);
        let partial: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name='partial'", [], |row| row.get(0)).expect("rollback schema");
        assert_eq!(partial, 0);
    }
}

#[test]
fn idle_checkpoint_flushes_wal_before_shutdown_path() {
    let directory = TempDir::new().expect("temporary directory");
    let database = Database::open(directory.path()).expect("store");
    let path = directory.path().join("transly.sqlite3");
    let observer = rusqlite::Connection::open(&path).expect("observer");
    let _: i64 = observer.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0)).expect("open observer fully");
    database.insert_document(document("idle-checkpoint")).expect("commit document");
    std::thread::sleep(std::time::Duration::from_secs(31));
    let immutable = rusqlite::Connection::open_with_flags(
        format!("file:{}?immutable=1", path.display()),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    ).expect("main database after idle checkpoint");
    let title: String = immutable.query_row("SELECT title FROM document", [], |row| row.get(0)).expect("checkpointed document");
    assert_eq!(title, "idle-checkpoint");
    drop(immutable);
    drop(observer);
    drop(database);
}

#[test]
fn normal_shutdown_checkpoints_committed_content_with_another_connection_open() {
    let directory = TempDir::new().expect("temporary directory");
    let database = Database::open(directory.path()).expect("store");
    let path = directory.path().join("transly.sqlite3");
    let observer = rusqlite::Connection::open(&path).expect("observer");
    let _: i64 = observer.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0)).expect("open observer fully");
    database.insert_document(document("checkpointed")).expect("commit document");
    drop(database);
    let immutable = rusqlite::Connection::open_with_flags(
        format!("file:{}?immutable=1", path.display()),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    ).expect("main database without WAL");
    let title: String = immutable.query_row("SELECT title FROM document", [], |row| row.get(0)).expect("checkpointed document");
    assert_eq!(title, "checkpointed");
    drop(observer);
}
