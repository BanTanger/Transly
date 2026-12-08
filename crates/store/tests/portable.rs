//! T23 portable import/export, glossary editing and history search.
//!
//! These tests assert observable behaviour from `docs/design/15-data-model.md`
//! §2.6, §2.10 and §2.12: idempotent merges, whole-file rollback on one bad
//! item, same-key conflicts that keep the local row, settings imports that
//! never enable the cloud or change a Provider/device choice, and glossary
//! edits that only mark dependent model drafts stale.

use tempfile::TempDir;
use transly_core::*;
use transly_store::{
    delete_glossary_term, export_glossary, export_history, export_settings, history_snapshot_digest,
    import_glossary, import_history, import_settings, list_glossary_terms, list_history,
    parse_glossary, parse_history, parse_settings, upsert_glossary_term, Database,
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

fn time() -> Time {
    Time::try_from("2026-12-04T00:00:00.000Z").expect("time")
}

fn open() -> (TempDir, Database) {
    let directory = tempfile::tempdir().expect("tempdir");
    let database = Database::open(directory.path()).expect("open database");
    (directory, database)
}

fn term(source: &str, target: &str) -> GlossaryTerm {
    GlossaryTerm {
        id: id(),
        source_lang: lang("en"),
        target_lang: lang("zh-Hans"),
        source: source.to_owned(),
        target: target.to_owned(),
        match_mode: MatchMode::Exact,
        case_sensitive: false,
        note: String::new(),
        enabled: true,
        revision: 1,
        updated_at: time(),
    }
}

fn history_entry(title: &str, items: Vec<HistoryItem>) -> HistoryEntry {
    let snapshot = HistorySnapshot {
        source_lang: lang("ja"),
        target_lang: lang("zh-Hans"),
        quality: Quality::Standard,
        items,
    };
    let kind = DocumentKind::Text;
    let label = label(title);
    HistoryEntry {
        id: id(),
        document_id: Some(id()),
        kind,
        title: label.clone(),
        snapshot_hash: history_snapshot_digest(kind, &label, &snapshot),
        snapshot,
        saved_at: time(),
    }
}

fn item(ordinal: u32, source: &str, target: &str) -> HistoryItem {
    HistoryItem {
        ordinal,
        source: source.to_owned(),
        target: Some(target.to_owned()),
        start_ms: None,
        end_ms: None,
        keyword_blocked: false,
    }
}

fn glossary_file(terms: Vec<GlossaryTerm>) -> GlossaryExportFile {
    GlossaryExportFile {
        schema_version: 1,
        kind: ExportKindGlossary::Glossary,
        exported_at: time(),
        data: terms,
    }
}

fn history_file(entries: Vec<HistoryEntry>) -> HistoryExportFile {
    HistoryExportFile {
        schema_version: 1,
        kind: ExportKindHistory::History,
        exported_at: time(),
        data: entries,
    }
}

fn serialize<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("serialize")
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[test]
fn settings_import_applies_only_the_portable_fields_and_never_enables_cloud() {
    let (_dir, db) = open();

    // A local provider selection and a machine-bound desktop choice.
    let provider = cloud_profile("local", 1, true);
    let provider_id = provider.id.clone();
    db.insert_provider_profile(provider).expect("provider");

    let before = Settings {
        ui_language: lang("en"),
        target_lang: lang("ja"),
        quality: Quality::Fast,
        bilingual: false,
        theme: Theme::Quiet,
        cloud_enabled: false,
        history_enabled: true,
        ..Settings::default()
    };
    let device = before.desktop.clone();
    db.write_settings(1, Some(provider_id.clone()), before, time())
        .expect("settings");

    let imported = SettingsExportFile {
        schema_version: 1,
        kind: ExportKindSettings::Settings,
        exported_at: time(),
        data: PortableSettings {
            ui_language: lang("zh-Hans"),
            source_lang: lang("auto"),
            target_lang: lang("en"),
            quality: Quality::Refined,
            bilingual: true,
            theme: Theme::Liquid,
        },
    };
    let report = import_settings(&db, imported).expect("import");
    assert_eq!(report.revision, 2);

    let record = db.get_settings().expect("settings").expect("row");
    assert_eq!(record.value.ui_language, lang("zh-Hans"));
    assert_eq!(record.value.quality, Quality::Refined);
    assert!(record.value.bilingual);
    assert_eq!(record.value.theme, Theme::Liquid);
    // Machine state is preserved verbatim.
    assert!(!record.value.cloud_enabled, "import must not enable the cloud");
    assert_eq!(record.default_provider_profile_id, Some(provider_id), "Provider choice unchanged");
    assert_eq!(record.value.desktop, device, "device choice unchanged");
}

#[test]
fn settings_round_trips_through_export_and_parse() {
    let (_dir, db) = open();
    let settings = Settings {
        target_lang: lang("fr"),
        theme: Theme::Swiss,
        ..Settings::default()
    };
    db.write_settings(1, None, settings, time()).expect("settings");

    let exported = export_settings(&db).expect("export");
    let json = serialize(&exported);
    // The portable file carries no cloud or machine state.
    assert!(!json.contains("cloud_enabled"));
    assert!(!json.contains("api_key"));
    assert!(!json.contains("audio_device_id"));
    assert!(!json.contains("keychain"));

    let parsed = parse_settings(json.as_bytes()).expect("parse");
    assert_eq!(parsed.data.theme, Theme::Swiss);
    assert_eq!(parsed.data.target_lang, lang("fr"));
}

#[test]
fn settings_parse_rejects_a_new_schema_version() {
    let json = r#"{
        "schema_version": 2,
        "kind": "settings",
        "exported_at": "2026-12-04T00:00:00.000Z",
        "data": {"ui_language": "en", "target_lang": "zh-Hans", "quality": "fast", "bilingual": false, "theme": "quiet"}
    }"#;
    assert!(parse_settings(json.as_bytes()).is_err());
}

// ---------------------------------------------------------------------------
// Glossary
// ---------------------------------------------------------------------------

#[test]
fn glossary_import_is_idempotent_and_conflicts_keep_the_local_row() {
    let (_dir, db) = open();
    let local = term("dog", "狗");

    // First import inserts; a repeat is a no-op.
    let first = import_glossary(&db, glossary_file(vec![local.clone()])).expect("first");
    assert_eq!(first.inserted, 1);
    assert_eq!(first.unchanged, 0);
    assert!(first.conflicts.is_empty());

    let repeat = import_glossary(&db, glossary_file(vec![local.clone()])).expect("repeat");
    assert_eq!(repeat.inserted, 0);
    assert_eq!(repeat.unchanged, 1);
    assert!(repeat.conflicts.is_empty());
    assert_eq!(list_glossary_terms(&db, None, None).expect("terms").len(), 1);

    // A same-key term with different content conflicts and keeps the local row.
    let mut different = term("dog", "犬");
    different.id = id(); // a different id, same business key
    let conflict = import_glossary(&db, glossary_file(vec![different])).expect("conflict");
    assert_eq!(conflict.inserted, 0);
    assert_eq!(conflict.unchanged, 0);
    assert_eq!(conflict.conflicts.len(), 1);
    let terms = list_glossary_terms(&db, None, None).expect("terms");
    assert_eq!(terms.len(), 1, "conflict must not insert a second row");
    assert_eq!(terms[0].target, "狗", "local row is kept");
}

#[test]
fn glossary_import_rolls_back_the_whole_file_on_one_invalid_item() {
    let (_dir, db) = open();
    let valid = term("cat", "猫");
    let mut invalid = term("", "空"); // empty source violates §2.10
    invalid.id = id();

    let result = import_glossary(&db, glossary_file(vec![valid.clone(), invalid]));
    assert!(result.is_err(), "one invalid item must reject the whole file");
    assert!(list_glossary_terms(&db, None, None).expect("terms").is_empty(), "rollback");
}

#[test]
fn glossary_parse_rejects_duplicate_json_keys() {
    let json = r#"{
        "schema_version": 1,
        "kind": "glossary",
        "kind": "glossary",
        "exported_at": "2026-12-04T00:00:00.000Z",
        "data": []
    }"#;
    assert!(parse_glossary(json.as_bytes()).is_err());
}

#[test]
fn glossary_export_carries_only_term_fields() {
    let (_dir, db) = open();
    import_glossary(&db, glossary_file(vec![term("dog", "狗")])).expect("import");
    let exported = export_glossary(&db).expect("export");
    let json = serialize(&exported);
    assert!(json.contains("dog"));
    assert!(json.contains("狗"));
    // A portable glossary file carries no machine or credential state.
    assert!(!json.contains("provider"));
    assert!(!json.contains("api_key"));
    assert!(!json.contains("relative_path"));
    assert!(!json.contains("keychain"));
}

#[test]
fn editing_a_term_marks_model_drafts_stale_but_never_rewrites_user_versions() {
    let (_dir, db) = open();
    let document = document("terms");
    let document_id = document.id.clone();
    db.insert_document(document).expect("document");
    let segment = segment(&document_id, 0, "dog");
    let segment_id = segment.id.clone();
    db.insert_segment(segment).expect("segment");

    let glossary = db.glossary_fingerprint(&lang("en"), &lang("zh-Hans")).expect("glossary");
    let model = translation(&segment_id, "狗", Quality::Standard, TranslationOrigin::Model, None, &glossary);
    let model_id = model.id.clone();
    db.insert_translation(model).expect("model");
    let mut user = translation(&segment_id, "犬", Quality::Standard, TranslationOrigin::User, None, &glossary);
    user.is_selected = false; // the model draft stays the selected version
    user.version = 2; // a manual edit creates the next version
    let user_id = user.id.clone();
    db.insert_translation(user).expect("user");

    // Editing the glossary bumps the term revision and changes the fingerprint.
    let mut edited = term("dog", "犬类");
    upsert_glossary_term(&db, edited.clone()).expect("upsert");
    let changed = db.glossary_fingerprint(&lang("en"), &lang("zh-Hans")).expect("glossary");
    assert_ne!(changed, glossary, "a term edit changes the pair fingerprint");

    // Only the model draft gains the glossary stale reason.
    let reasons = stale_reasons(&db, &document_id, &segment_id);
    assert!(
        reasons.contains(&StaleReason::GlossaryChanged),
        "model draft should be stale: {reasons:?}"
    );

    // The user version is untouched: same text, same version.
    let stored_user = db.get_translation(&user_id).expect("user translation");
    assert_eq!(stored_user.text, "犬", "manual translation is never overwritten");
    assert_eq!(stored_user.version, 2);

    // Editing the term again through upsert keeps one row and bumps revision.
    edited.target = "犬类二版".to_owned();
    let updated = upsert_glossary_term(&db, edited).expect("upsert again");
    assert_eq!(updated.revision, 2);

    // Deleting the term also changes the fingerprint.
    let before_delete = db.glossary_fingerprint(&lang("en"), &lang("zh-Hans")).expect("glossary");
    delete_glossary_term(&db, &updated.id).expect("delete");
    let after_delete = db.glossary_fingerprint(&lang("en"), &lang("zh-Hans")).expect("glossary");
    assert_ne!(before_delete, after_delete);
    // The user version still stands.
    assert_eq!(db.get_translation(&user_id).expect("user").text, "犬");
    assert_eq!(db.get_translation(&model_id).expect("model").text, "狗");
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

#[test]
fn history_import_is_idempotent_and_readable_without_a_document() {
    let (_dir, db) = open();
    let entry = history_entry("示例", vec![item(0, "今日は晴れです。", "今天天气晴朗。")]);
    let original_document_id = entry.document_id.clone().expect("document id");

    let first = import_history(&db, history_file(vec![entry.clone()])).expect("first");
    assert_eq!(first.inserted, 1);
    assert_eq!(first.unchanged, 0);

    let repeat = import_history(&db, history_file(vec![entry])).expect("repeat");
    assert_eq!(repeat.inserted, 0);
    assert_eq!(repeat.unchanged, 1);

    // The snapshot is listed and searchable, and it never references the
    // original Document.
    let summaries = list_history(&db, None, 10).expect("list");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].title, label("示例"));
    assert_eq!(summaries[0].item_count, 1);

    let found = list_history(&db, Some("示例"), 10).expect("search");
    assert_eq!(found.len(), 1);
    assert!(list_history(&db, Some("不存在"), 10).expect("miss").is_empty());

    // The imported row is a read-only snapshot: document_id is null and the
    // exported JSON never carries the original Document id.
    let exported = export_history(&db).expect("export");
    let json = serialize(&exported);
    assert!(!json.contains(original_document_id.as_str()), "no foreign key leaked");
    assert!(!json.contains("relative_path"), "no source path leaked");

    // The snapshot body is readable through the item page.
    let items = db.list_history_items(&summaries[0].id, None, 10).expect("items");
    assert_eq!(items.items.len(), 1);
    assert_eq!(items.items[0].source, Some("今日は晴れです。".to_owned()));
}

#[test]
fn history_import_rolls_back_on_one_invalid_item_and_rejects_a_tampered_hash() {
    let (_dir, db) = open();
    let good = history_entry("好", vec![item(0, "a", "甲")]);
    let mut bad = history_entry("坏", vec![item(0, "b", "乙")]);
    // A non-dense ordinal is invalid (§2.10).
    bad.snapshot.items[0].ordinal = 3;
    bad.snapshot_hash = history_snapshot_digest(bad.kind, &bad.title, &bad.snapshot);

    assert!(import_history(&db, history_file(vec![good, bad])).is_err());
    assert!(list_history(&db, None, 10).expect("list").is_empty(), "rollback");

    // A file whose snapshot_hash disagrees with its content is rejected.
    let mut tampered = history_entry("篡改", vec![item(0, "c", "丙")]);
    tampered.snapshot_hash = history_snapshot_digest(
        DocumentKind::Text,
        &label("别的标题"),
        &tampered.snapshot,
    );
    let json = serialize(&history_file(vec![tampered]));
    assert!(parse_history(json.as_bytes()).is_err());
}

#[test]
fn history_first_screen_caps_at_six_and_orders_most_recent_first() {
    let (_dir, db) = open();
    let mut entries = Vec::new();
    for index in 0..8 {
        let mut entry = history_entry(&format!("条目{index}"), vec![item(0, "s", "t")]);
        entry.saved_at = Time::try_from(format!("2026-12-04T00:00:0{index}.000Z")).expect("time");
        entries.push(entry);
    }
    import_history(&db, history_file(entries)).expect("import");

    let summaries = list_history(&db, None, 100).expect("list");
    assert_eq!(summaries.len(), 6, "first screen is at most six rows");
    assert_eq!(summaries[0].title, label("条目7"), "most recent first");
    assert_eq!(summaries[5].title, label("条目2"));
}

// ---------------------------------------------------------------------------
// Fixtures shared with the stale test.
// ---------------------------------------------------------------------------

fn cloud_profile(name: &str, revision: u32, enabled: bool) -> ProviderProfile {
    ProviderProfile {
        id: id(),
        name: label(name),
        kind: ProviderKind::Cloud,
        revision,
        enabled,
        protocol: Protocol::OpenaiChat,
        base_url: Some("https://api.example.com".to_owned()),
        api_key_ref: Some("keychain:test".to_owned()),
        auth_style: AuthStyle::Bearer,
        model_ref: None,
        models: ProviderModels {
            translate: Some(label("cloud-translate")),
            structured: None,
            fast: None,
            vision: None,
        },
        capabilities: ProviderCapabilities {
            stream: false,
            json_object: false,
            json_schema: false,
            thinking_toggle: false,
            effort_levels: Vec::new(),
            vision: false,
            max_context: None,
        },
        pricing: ProviderPricing {
            input: None,
            output: None,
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

fn document(title: &str) -> Document {
    Document {
        id: id(),
        kind: DocumentKind::Text,
        title: label(title),
        source_lang: lang("en"),
        target_lang: lang("zh-Hans"),
        source_ref: SourceRef::Asset(AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: id(),
        }),
        source_fingerprint: Digest::of_hex(&"11".repeat(32)).expect("digest"),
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
        source_lang: lang("en"),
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

fn translation(
    segment_id: &Id,
    text: &str,
    quality: Quality,
    origin: TranslationOrigin,
    provider: Option<&ProviderProfile>,
    glossary: &Digest,
) -> Translation {
    Translation {
        id: id(),
        segment_id: segment_id.clone(),
        target_lang: lang("zh-Hans"),
        version: 1,
        text: text.to_owned(),
        origin,
        quality,
        provider_profile_id: provider.map(|profile| profile.id.clone()),
        provider_profile_revision: provider.map(|profile| profile.revision),
        job_id: None,
        source_revision: 1,
        input_fingerprint: Digest::of_hex(&"22".repeat(32)).expect("digest"),
        execution_fingerprint: Digest::of_hex(&"33".repeat(32)).expect("digest"),
        glossary_fingerprint: glossary.clone(),
        context: TranslationContext {
            mode: ContextMode::SentenceWindow,
            segment_ids: Vec::new(),
            source_revisions: Vec::new(),
            context_hash: Digest::of_hex(&"44".repeat(32)).expect("digest"),
            prompt_template_version: label("1"),
        },
        provenance: TranslationProvenance {
            model_label: label("model"),
            model_sha256: None,
            runtime_version: None,
            model_files: Vec::new(),
            template_hash: None,
            requested_execution_fingerprint: Digest::of_hex(&"33".repeat(32)).expect("digest"),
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
            provider_kind: ProvenanceKind::Local,
            source_text_hash: Digest::of_hex(&"55".repeat(32)).expect("digest"),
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

fn stale_reasons(db: &Database, document_id: &Id, segment_id: &Id) -> Vec<StaleReason> {
    let revision = db.get_document_entity(document_id).expect("document").revision;
    db.list_segments(document_id, None, 50, Some(revision))
        .expect("segments")
        .items
        .into_iter()
        .find(|item| &item.id == segment_id)
        .expect("segment")
        .stale_reasons
}
