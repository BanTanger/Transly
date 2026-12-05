//! T06 acceptance: authorized picker grants, persistent input copies, the three
//! crash seams around rename, and atomic per-unit commit against a real SQLite
//! database and real files.

use std::fs;

use tempfile::TempDir;
use transly_core::*;
use transly_store::assets::{
    injected_fault, AssetError, Assets, FaultPoint, FileGrants, GrantError, InputAssetSpec,
};
use transly_store::{
    AssetContent, CommitOutcome, Database, StoreError, UnitAsset, UnitCommit,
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

fn document() -> Document {
    Document {
        id: id(),
        kind: DocumentKind::Web,
        title: label("acceptance"),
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

fn job(document_id: &Id) -> Job {
    job_generation(document_id, 1)
}

fn job_generation(document_id: &Id, generation: u32) -> Job {
    Job {
        id: id(),
        document_id: Some(document_id.clone()),
        pipeline: Pipeline::Subtitle,
        state: JobState::Running,
        stage: Stage::Translate,
        attempt: generation,
        generation,
        client_request_id: id(),
        idempotency_key: digest(20 + generation as u8),
        input_fingerprint: digest(8),
        options_fingerprint: digest(9),
        provider_profile_id: None,
        provider_profile_revision: None,
        execution_fingerprint: digest(10),
        execution: JobExecution {
            requested_fingerprint: digest(10),
            attempts: vec![JobAttempt {
                attempt: generation,
                generation,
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
            stage: Stage::Translate,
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

fn translation(segment: &Segment, job_id: &Id, version: u32) -> Translation {
    Translation {
        id: id(),
        segment_id: segment.id.clone(),
        target_lang: lang("zh-Hans"),
        version,
        text: "今天天气晴朗。".to_owned(),
        origin: TranslationOrigin::Model,
        quality: Quality::Standard,
        provider_profile_id: None,
        provider_profile_revision: None,
        job_id: Some(job_id.clone()),
        source_revision: 1,
        input_fingerprint: digest(2),
        execution_fingerprint: digest(3),
        glossary_fingerprint: digest(4),
        context: TranslationContext {
            mode: ContextMode::SentenceWindow,
            segment_ids: Vec::new(),
            source_revisions: Vec::new(),
            context_hash: digest(4),
            prompt_template_version: label("1"),
        },
        provenance: TranslationProvenance {
            model_label: label("test"),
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
            provider_kind: ProvenanceKind::Local,
            source_text_hash: digest(5),
        },
        qa: TranslationQa {
            back_translation: None,
            flags: Vec::new(),
            reviewed: false,
        },
        is_selected: false,
        created_at: time(),
    }
}

fn cue(document_id: &Id, ordinal: u32) -> SubtitleCue {
    SubtitleCue {
        id: id(),
        document_id: document_id.clone(),
        track_key: label("target-zh"),
        role: SubtitleRole::Target,
        source: Some(SubtitleSource::Automatic),
        ordinal,
        start_ms: 0,
        end_ms: 1_000,
        lines: vec!["今天天气晴朗。".to_owned()],
        speaker: None,
        alignment: SubtitleAlignment::Proportional,
        fingerprint: digest(6),
        settings: SubtitleCueSettings {
            language: lang("zh-Hans"),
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

struct UnitParts {
    unit: UnitCommit,
    asset_id: Id,
}

fn unit(
    job: &Job,
    document: &Document,
    segment: &Segment,
    version: u32,
    ordinal: u32,
    bytes: &[u8],
) -> UnitParts {
    let asset_id = id();
    let relative_path = Assets::asset_relative_path(&asset_id, "result.txt").expect("asset path");
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document.id.clone()),
        job_id: Some(job.id.clone()),
        parent_asset_id: None,
        kind: AssetKind::Rendered,
        retention: Retention::Persistent,
        relative_path,
        sha256: None,
        mime_type: "text/plain".to_owned(),
        byte_size: 0,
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
        created_at: time(),
    };
    let translation = translation(segment, &job.id, version);
    let cue = cue(&document.id, ordinal);
    let mapping = SubtitleCueSegment {
        cue_id: cue.id.clone(),
        segment_id: segment.id.clone(),
        ordinal: 0,
        translation_id: Some(translation.id.clone()),
        source_start: 0,
        source_end: segment.source_text.chars().count() as u32,
        target_start: Some(0),
        target_end: Some(translation.text.chars().count() as u32),
    };
    let unit = UnitCommit {
        job_id: job.id.clone(),
        generation: job.generation,
        stage: Stage::Translate,
        unit_key: digest(30 + version as u8),
        effective_fingerprint: digest(40 + version as u8),
        input_fingerprint: job.input_fingerprint.clone(),
        options_fingerprint: job.options_fingerprint.clone(),
        output_hash: digest(50 + version as u8),
        document_id: Some(document.id.clone()),
        document_revision: Some(document.revision),
        assets: vec![UnitAsset {
            asset,
            content: AssetContent::Bytes(bytes.to_vec()),
        }],
        translations: vec![translation],
        cues: vec![cue],
        cue_segments: vec![mapping],
        committed_at: later(),
    };
    UnitParts { unit, asset_id }
}

fn open() -> (TempDir, Database, Assets, FileGrants) {
    let directory = tempfile::tempdir().expect("tempdir");
    let database = Database::open(directory.path()).expect("open database");
    let assets = Assets::new(directory.path()).expect("asset root");
    let grants = FileGrants::new();
    (directory, database, assets, grants)
}

fn total(database: &Database, table: &'static str) -> i64 {
    database
        .read(|connection| {
            Ok(connection.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })?)
        })
        .expect("total")
}

fn committed_keys(database: &Database, job_id: &Id) -> Vec<String> {
    database
        .read(|connection| {
            let raw: String = connection.query_row(
                "SELECT checkpoint_json FROM job WHERE id = ?1",
                [job_id.as_str()],
                |row| row.get(0),
            )?;
            let checkpoint: JobCheckpoint = serde_json::from_str(&raw)?;
            Ok(checkpoint
                .committed_units
                .into_iter()
                .map(|unit| unit.key.as_str().to_owned())
                .collect())
        })
        .expect("checkpoint")
}

fn job_event_seq(database: &Database, job_id: &Id) -> i64 {
    database
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT event_seq FROM job WHERE id = ?1",
                [job_id.as_str()],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .expect("event seq")
}

fn checkpoint_document_revision(database: &Database, job_id: &Id) -> Option<u32> {
    database
        .read(|connection| {
            let raw: String = connection.query_row(
                "SELECT checkpoint_json FROM job WHERE id = ?1",
                [job_id.as_str()],
                |row| row.get(0),
            )?;
            let checkpoint: JobCheckpoint = serde_json::from_str(&raw)?;
            Ok(checkpoint.document_revision)
        })
        .expect("checkpoint revision")
}

fn assert_no_dangling_files(database: &Database, assets: &Assets) {
    let rows: Vec<(String, String, i64)> = database
        .read(|connection| {
            let mut statement =
                connection.prepare("SELECT id, relative_path, byte_size FROM asset")?;
            let mapped = statement.query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            let mut rows = Vec::new();
            for item in mapped {
                rows.push(item?);
            }
            Ok(rows)
        })
        .expect("asset rows");
    for (id, relative_path, byte_size) in rows {
        assert!(
            !relative_path.ends_with(".part"),
            "row {id} references a partial file"
        );
        let path = assets.absolute(&relative_path).expect("absolute path");
        let metadata = fs::metadata(&path)
            .unwrap_or_else(|error| panic!("row {id} has no file: {error}"));
        assert!(metadata.is_file(), "row {id} does not reference a file");
        assert_eq!(
            metadata.len(),
            u64::try_from(byte_size).expect("byte size"),
            "row {id} size disagrees with the file"
        );
    }
}

#[test]
fn crash_points_never_reference_half_files() {
    for (index, target) in FaultPoint::ALL.into_iter().enumerate() {
        let (_directory, database, assets, _grants) = open();
        let document = document();
        database.insert_document(document.clone()).expect("document");
        let segment = segment(&document.id, 0, "今日は晴れです。");
        database.insert_segment(segment.clone()).expect("segment");
        let document = database.get_document_entity(&document.id).expect("current document");
        let job = job(&document.id);
        database.insert_job(job.clone()).expect("job");

        let parts = unit(
            &job,
            &document,
            &segment,
            u32::try_from(index + 1).expect("version"),
            u32::try_from(index).expect("ordinal"),
            b"first result",
        );
        let relative_path = parts.unit.assets[0].asset.relative_path.clone();
        let final_path = assets.absolute(&relative_path).expect("final path");

        let mut hook = |point: FaultPoint| {
            if point == target {
                Err(injected_fault(point))
            } else {
                Ok(())
            }
        };
        let error = database
            .commit_unit(&assets, parts.unit.clone(), Some(&mut hook))
            .expect_err("injected crash");
        assert!(!error.to_string().is_empty());

        match target {
            FaultPoint::BeforeRename => {
                assert!(!final_path.exists(), "rename must not have run");
                assert_eq!(total(&database, "translation"), 0);
                assert_eq!(total(&database, "subtitle_cue"), 0);
                assert!(committed_keys(&database, &job.id).is_empty());
                let report = database.cleanup_orphans(&assets).expect("cleanup");
                assert!(report.part_files_removed >= 1);
                assert_eq!(report.asset_dirs_removed, 1);
            }
            FaultPoint::AfterRenameBeforeTxn => {
                assert!(final_path.is_file(), "rename ran before the crash");
                assert_eq!(total(&database, "translation"), 0);
                assert_eq!(total(&database, "subtitle_cue"), 0);
                assert!(committed_keys(&database, &job.id).is_empty());
                let report = database.cleanup_orphans(&assets).expect("cleanup");
                assert_eq!(report.asset_dirs_removed, 1);
                assert!(!final_path.exists(), "unreferenced file cleaned up");
            }
            FaultPoint::AfterTxn => {
                assert_eq!(total(&database, "translation"), 1);
                assert_eq!(total(&database, "subtitle_cue"), 1);
                assert_eq!(committed_keys(&database, &job.id).len(), 1);
                assert_no_dangling_files(&database, &assets);
            }
        }

        let outcome = database
            .commit_unit(&assets, parts.unit.clone(), None)
            .expect("retry");
        match target {
            FaultPoint::AfterTxn => assert_eq!(outcome, CommitOutcome::AlreadyCommitted),
            _ => assert_eq!(outcome, CommitOutcome::Committed),
        }
        assert_eq!(total(&database, "translation"), 1);
        assert_eq!(total(&database, "subtitle_cue"), 1);
        assert_eq!(committed_keys(&database, &job.id).len(), 1);
        assert_no_dangling_files(&database, &assets);
        assert_eq!(job_event_seq(&database, &job.id), 1);
        assert_eq!(checkpoint_document_revision(&database, &job.id), Some(document.revision));
        assert_eq!(
            fs::read(&final_path).expect("committed file"),
            b"first result".as_slice()
        );

        let again = database
            .commit_unit(&assets, parts.unit.clone(), None)
            .expect("idempotent retry");
        assert_eq!(again, CommitOutcome::AlreadyCommitted);
        assert_eq!(total(&database, "translation"), 1);
        assert_eq!(total(&database, "subtitle_cue"), 1);
    }
}

#[test]
fn cancelled_and_superseded_generations_do_not_commit() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let mut cancelled = job.clone();
    cancelled.state = JobState::Cancelling;
    cancelled.cancel_requested = true;
    cancelled.updated_at = later();
    database
        .update_job(cancelled, 1)
        .expect("cancel requested");

    let parts = unit(&job, &document, &segment, 1, 0, b"late result");
    let asset_directory = assets
        .absolute(&parts.unit.assets[0].asset.relative_path)
        .expect("asset path")
        .parent()
        .expect("parent")
        .to_path_buf();
    let error = database
        .commit_unit(&assets, parts.unit.clone(), None)
        .expect_err("cancelled job");
    assert!(matches!(error, StoreError::RevisionConflict));
    assert_eq!(total(&database, "translation"), 0);
    assert_eq!(total(&database, "subtitle_cue"), 0);
    assert!(
        !asset_directory.exists(),
        "a cancelled result must not stage files"
    );

    let superseded = job_generation(&document.id, 2);
    database
        .insert_job(superseded.clone())
        .expect("second generation");
    let mut stale = unit(&superseded, &document, &segment, 2, 1, b"stale result");
    stale.unit.generation = 1;
    let error = database
        .commit_unit(&assets, stale.unit, None)
        .expect_err("stale generation");
    assert!(matches!(error, StoreError::RevisionConflict));
    assert_eq!(total(&database, "translation"), 0);

    let mut mismatched = unit(&superseded, &document, &segment, 3, 2, b"mismatch");
    mismatched.unit.input_fingerprint = digest(99);
    let error = database
        .commit_unit(&assets, mismatched.unit, None)
        .expect_err("fingerprint mismatch");
    assert!(matches!(error, StoreError::RevisionConflict));
    assert_eq!(total(&database, "translation"), 0);
}

#[test]
fn engine_scratch_files_are_adopted_atomically() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let job_directory = assets.job_directory(&job.id, 1).expect("job directory");
    fs::create_dir_all(&job_directory).expect("job dir");
    let scratch = job_directory.join("draft.srt");
    fs::write(&scratch, b"1\n00:00:00,000 --> 00:00:01,000\nhello\n").expect("scratch write");

    let mut parts = unit(&job, &document, &segment, 1, 0, b"");
    let asset = &mut parts.unit.assets[0];
    asset.asset.relative_path =
        Assets::asset_relative_path(&asset.asset.id, "final.srt").expect("path");
    asset.content = AssetContent::JobScratch {
        file_name: "draft.srt".to_owned(),
    };

    let temporary_id = id();
    parts.unit.assets.push(UnitAsset {
        asset: Asset {
            id: temporary_id.clone(),
            document_id: Some(document.id.clone()),
            job_id: Some(job.id.clone()),
            parent_asset_id: None,
            kind: AssetKind::Audio,
            retention: Retention::JobTemp,
            relative_path: Assets::job_relative_path(&job.id, 1, "temp.wav")
                .expect("job temp path"),
            sha256: None,
            mime_type: "audio/wav".to_owned(),
            byte_size: 0,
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
            created_at: time(),
        },
        content: AssetContent::Bytes(b"wav".to_vec()),
    });

    let outcome = database
        .commit_unit(&assets, parts.unit, None)
        .expect("commit adopted scratch");
    assert_eq!(outcome, CommitOutcome::Committed);
    assert!(!scratch.exists(), "scratch is moved, not duplicated");

    let file = assets
        .absolute(&format!(
            "assets/{}/final.srt",
            parts.asset_id.as_str()
        ))
        .expect("final path");
    assert_eq!(
        fs::read(&file).expect("adopted file"),
        b"1\n00:00:00,000 --> 00:00:01,000\nhello\n".as_slice()
    );
    assert_no_dangling_files(&database, &assets);
    assert_eq!(committed_keys(&database, &job.id).len(), 1);

    let temporary_rows: i64 = database
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT COUNT(*) FROM asset WHERE id = ?1",
                [temporary_id.as_str()],
                |row| row.get(0),
            )?)
        })
        .expect("temporary asset row");
    assert_eq!(temporary_rows, 1);
    let temporary_file = assets
        .absolute(
            &Assets::job_relative_path(&job.id, 1, "temp.wav").expect("job temp path"),
        )
        .expect("job temp file");
    assert_eq!(fs::read(&temporary_file).expect("job temp bytes"), b"wav".as_slice());
}

#[test]
fn unit_commit_records_the_current_document_revision() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let revision = database
        .bump_document_revision(&document.id, document.revision, later())
        .expect("bump revision");
    assert_eq!(revision, document.revision + 1);

    let stale = unit(&job, &document, &segment, 1, 0, b"stale");
    let error = database
        .commit_unit(&assets, stale.unit, None)
        .expect_err("stale document revision");
    assert!(matches!(error, StoreError::RevisionConflict));
    assert_eq!(total(&database, "translation"), 0);

    let mut current = unit(&job, &document, &segment, 2, 1, b"current");
    current.unit.document_revision = None;
    let outcome = database
        .commit_unit(&assets, current.unit, None)
        .expect("commit against current revision");
    assert_eq!(outcome, CommitOutcome::Committed);
    assert_eq!(checkpoint_document_revision(&database, &job.id), Some(revision));
    assert_eq!(job_event_seq(&database, &job.id), 1);
    assert_eq!(total(&database, "translation"), 1);
    assert_eq!(total(&database, "subtitle_cue"), 1);
}

#[test]
fn grants_reject_traversal_links_replacement_and_foreign_jobs() {
    let (_directory, database, assets, grants) = open();
    let pick_directory = tempfile::tempdir().expect("pick directory");
    let pick = fs::canonicalize(pick_directory.path()).expect("canonical pick directory");
    let source = pick.join("notes.txt");
    fs::write(&source, b"authorized bytes").expect("source");
    let job_id = id();
    let other_job = id();

    assert!(matches!(
        grants.issue_file(&job_id, std::path::Path::new("relative.txt")),
        Err(GrantError::NotAbsolute)
    ));
    assert!(matches!(
        grants.issue_file(&job_id, pick.join("..").join("notes.txt")),
        Err(GrantError::Traversal)
    ));

    let subdirectory = pick.join("nested");
    fs::create_dir_all(&subdirectory).expect("nested");
    assert!(matches!(
        grants.issue_file_in_root(&job_id, Some(subdirectory.as_path()), &source),
        Err(GrantError::OutsideRoot)
    ));

    let grant = grants.issue_file(&job_id, &source).expect("grant");
    assert!(matches!(
        grants.open_file(&other_job, &grant),
        Err(GrantError::NotAuthorized)
    ));
    let mut handle = grants.open_file(&job_id, &grant).expect("authorized handle");
    let asset = assets
        .persist_input(
            &database,
            &mut handle,
            InputAssetSpec {
                id: id(),
                kind: AssetKind::Source,
                document_id: None,
                job_id: None,
                parent_asset_id: None,
                mime_type: "text/plain".to_owned(),
                file_name: "notes.txt".to_owned(),
                metadata: AssetMetadata {
                    coordinate_space: None,
                    derivation: None,
                    translation_ids: Vec::new(),
                    model: None,
                },
                created_at: time(),
            },
        )
        .expect("persisted input");
    assert_eq!(asset.byte_size, b"authorized bytes".len() as u64);
    let stored = assets
        .absolute(&asset.relative_path)
        .expect("stored path");
    assert_eq!(fs::read(&stored).expect("stored bytes"), b"authorized bytes".as_slice());
    let report = database.cleanup_orphans(&assets).expect("cleanup");
    assert_eq!(report.asset_dirs_removed, 0, "referenced input is kept");

    grants.revoke_job(&job_id);
    assert!(matches!(
        grants.open_file(&job_id, &grant),
        Err(GrantError::NotAuthorized)
    ));

    let replaced = pick.join("replaced.txt");
    fs::write(&replaced, b"original-bytes").expect("write");
    let replaced_grant = grants.issue_file(&job_id, &replaced).expect("grant");
    fs::write(&replaced, b"a-much-longer-replacement").expect("replace");
    assert!(matches!(
        grants.open_file(&job_id, &replaced_grant),
        Err(GrantError::SourceChanged)
    ));

    let renamed = pick.join("renamed.txt");
    fs::write(&renamed, b"original-bytes").expect("write");
    let renamed_grant = grants.issue_file(&job_id, &renamed).expect("grant");
    let replacement = pick.join("replacement.tmp");
    fs::write(&replacement, b"tampered-bytes").expect("replacement");
    fs::rename(&replacement, &renamed).expect("swap source");
    assert!(matches!(
        grants.open_file(&job_id, &renamed_grant),
        Err(GrantError::SourceChanged)
    ));

    let rewritten = pick.join("rewritten.txt");
    fs::write(&rewritten, b"original-bytes").expect("write");
    let rewritten_grant = grants.issue_file(&job_id, &rewritten).expect("grant");
    fs::write(&rewritten, b"tampered-bytes").expect("rewrite");
    let mut rewritten_handle = grants
        .open_file(&job_id, &rewritten_grant)
        .expect("same identity and size");
    let error = assets
        .persist_input(
            &database,
            &mut rewritten_handle,
            InputAssetSpec {
                id: id(),
                kind: AssetKind::Source,
                document_id: None,
                job_id: None,
                parent_asset_id: None,
                mime_type: "text/plain".to_owned(),
                file_name: "rewritten.txt".to_owned(),
                metadata: AssetMetadata {
                    coordinate_space: None,
                    derivation: None,
                    translation_ids: Vec::new(),
                    model: None,
                },
                created_at: time(),
            },
        )
        .expect_err("digest mismatch");
    assert!(matches!(
        &error,
        AssetError::Grant(GrantError::SourceChanged)
    ));
    assert_eq!(error.code(), ErrorCode::SourceUnavailable);

    let export_directory = pick.join("exports");
    fs::create_dir_all(&export_directory).expect("export dir");
    let export_grant = grants
        .issue_directory(&job_id, &export_directory)
        .expect("directory grant");
    let exported = grants
        .write_export(&job_id, &export_grant, "result.srt", b"1\n00:00:00,000\n")
        .expect("export");
    assert_eq!(exported.file_name, "result.srt");
    assert_eq!(
        fs::read(export_directory.join("result.srt")).expect("export file"),
        b"1\n00:00:00,000\n".as_slice()
    );
    assert!(matches!(
        grants.write_export(&job_id, &export_grant, "../escape.srt", b"x"),
        Err(GrantError::InvalidName)
    ));
    assert!(matches!(
        grants.write_export(&job_id, &rewritten_grant, "result.srt", b"x"),
        Err(GrantError::NotDirectory)
    ));

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().expect("outside");
        let outside_file = outside.path().join("secret.txt");
        fs::write(&outside_file, b"secret").expect("outside file");
        let link = pick.join("link.txt");
        std::os::unix::fs::symlink(&outside_file, &link).expect("symlink");
        assert!(matches!(
            grants.issue_file(&job_id, &link),
            Err(GrantError::LinkEscape)
        ));
    }

}

#[test]
fn cleanup_only_touches_app_owned_roots() {
    let (directory, database, assets, _grants) = open();
    let user_file = directory.path().join("user-notes.txt");
    fs::write(&user_file, b"keep me").expect("user file");

    let unknown_asset = id();
    let asset_directory = directory
        .path()
        .join("assets")
        .join(unknown_asset.as_str());
    fs::create_dir_all(&asset_directory).expect("stray asset dir");
    fs::write(asset_directory.join("orphan.bin"), b"orphan").expect("orphan");
    fs::write(asset_directory.join("half.part"), b"partial").expect("part");

    let unknown_job = id();
    let job_directory = directory
        .path()
        .join("cache")
        .join("jobs")
        .join(unknown_job.as_str())
        .join("1");
    fs::create_dir_all(&job_directory).expect("stray job dir");
    fs::write(job_directory.join("temp.wav"), b"audio").expect("temp");

    let report = database.cleanup_orphans(&assets).expect("cleanup");
    assert_eq!(report.asset_dirs_removed, 1);
    assert_eq!(report.job_dirs_removed, 1);
    assert!(report.part_files_removed >= 1);
    assert!(!asset_directory.exists());
    assert!(!job_directory.exists());
    assert_eq!(fs::read(&user_file).expect("user file kept"), b"keep me".as_slice());
}

#[test]
fn cleanup_keeps_generation_files_that_rows_still_reference() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let relative_path =
        Assets::job_relative_path(&job.id, 1, "temp.wav").expect("job temp path");
    let job_directory = assets.job_directory(&job.id, 1).expect("job directory");
    fs::create_dir_all(&job_directory).expect("job directory");
    fs::write(assets.absolute(&relative_path).expect("temp path"), b"audio").expect("temp file");
    database
        .insert_asset(Asset {
            id: id(),
            document_id: Some(document.id.clone()),
            job_id: Some(job.id.clone()),
            parent_asset_id: None,
            kind: AssetKind::Audio,
            retention: Retention::JobTemp,
            relative_path: relative_path.clone(),
            sha256: Some(digest(11)),
            mime_type: "audio/wav".to_owned(),
            byte_size: 5,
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
            created_at: time(),
        })
        .expect("job temp asset");

    let mut finished = job.clone();
    finished.state = JobState::Succeeded;
    finished.stage = Stage::Cleanup;
    finished.terminal_outcome = Some(TerminalOutcome::Succeeded);
    finished.updated_at = later();
    finished.finished_at = Some(later());
    database.update_job(finished, 1).expect("finish job");

    let report = database.cleanup_orphans(&assets).expect("cleanup");
    assert_eq!(report.job_dirs_removed, 0);
    assert!(assets.absolute(&relative_path).expect("temp path").is_file());
}

#[test]
fn a_conflicting_unit_cannot_overwrite_committed_asset_bytes() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "original source");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");
    let first = unit(&job, &document, &segment, 1, 0, b"immutable first bytes");
    let original = first.unit.assets[0].asset.clone();
    database.commit_unit(&assets, first.unit, None).expect("first commit");
    let mut conflicting = unit(&job, &document, &segment, 2, 1, b"different replacement");
    conflicting.unit.assets[0].asset.id = original.id;
    conflicting.unit.assets[0].asset.relative_path = original.relative_path.clone();
    assert!(database.commit_unit(&assets, conflicting.unit, None).is_err());
    assert_eq!(fs::read(assets.absolute(&original.relative_path).expect("path")).expect("committed bytes"),
        b"immutable first bytes");
    assert_eq!(total(&database, "translation"), 1);
}

#[cfg(unix)]
#[test]
fn pre_existing_symlink_at_asset_path_is_rejected() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let parts = unit(&job, &document, &segment, 1, 0, b"matching bytes");
    let relative_path = parts.unit.assets[0].asset.relative_path.clone();
    let final_path = assets.absolute(&relative_path).expect("final path");
    fs::create_dir_all(final_path.parent().expect("parent")).expect("asset dir");
    let outside = tempfile::tempdir().expect("outside");
    let outside_file = outside.path().join("outside.txt");
    fs::write(&outside_file, b"matching bytes").expect("outside bytes");
    std::os::unix::fs::symlink(&outside_file, &final_path).expect("symlink target");

    let error = database
        .commit_unit(&assets, parts.unit, None)
        .expect_err("a symlink target must be rejected, not followed");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(total(&database, "asset"), 0);
    assert_eq!(
        fs::read(&outside_file).expect("outside bytes"),
        b"matching bytes".as_slice(),
        "the target outside the data root must not be written"
    );
    assert!(fs::symlink_metadata(&final_path)
        .expect("link still present")
        .file_type()
        .is_symlink());
}

#[test]
fn asset_content_none_requires_a_real_matching_file() {
    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let mut parts = unit(&job, &document, &segment, 1, 0, b"");
    parts.unit.assets[0].content = AssetContent::None;
    let relative_path = parts.unit.assets[0].asset.relative_path.clone();
    let error = database
        .commit_unit(&assets, parts.unit.clone(), None)
        .expect_err("a missing file must not be referenced by a row");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(total(&database, "asset"), 0);

    let final_path = assets.absolute(&relative_path).expect("final path");
    fs::create_dir_all(final_path.parent().expect("parent")).expect("asset dir");
    fs::write(&final_path, b"existing bytes").expect("existing bytes");
    let outcome = database
        .commit_unit(&assets, parts.unit, None)
        .expect("commit against the existing file");
    assert_eq!(outcome, CommitOutcome::Committed);
    let stored = database
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT byte_size, sha256 FROM asset WHERE id = ?1",
                [parts.asset_id.as_str()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )?)
        })
        .expect("asset row");
    assert_eq!(stored.0, b"existing bytes".len() as i64);
    assert_eq!(
        stored.1,
        format!("sha256:{}", {
            let mut hasher = sha2::Sha256::new();
            use sha2::Digest as _;
            hasher.update(b"existing bytes");
            hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        })
    );
}

#[cfg(unix)]
#[test]
fn export_directory_replacement_cannot_redirect_a_write() {
    let (_directory, _database, _assets, grants) = open();
    let pick_directory = tempfile::tempdir().expect("pick directory");
    let pick = fs::canonicalize(pick_directory.path()).expect("canonical pick");
    let export_directory = pick.join("exports");
    fs::create_dir_all(&export_directory).expect("export dir");
    let job_id = id();
    let grant = grants
        .issue_directory(&job_id, &export_directory)
        .expect("directory grant");

    let moved = pick.join("moved-exports");
    fs::rename(&export_directory, &moved).expect("move authorized directory");
    let outside_directory = tempfile::tempdir().expect("outside");
    std::os::unix::fs::symlink(outside_directory.path(), &export_directory)
        .expect("replace directory with symlink");

    let error = grants
        .write_export(&job_id, &grant, "result.srt", b"must not escape")
        .expect_err("a replaced directory must not receive the export");
    assert!(matches!(
        error,
        GrantError::LinkEscape | GrantError::RootChanged
    ));
    assert!(!outside_directory.path().join("result.srt").exists());
    assert!(!moved.join("result.srt").exists());
}

#[cfg(unix)]
#[test]
fn grants_reject_symlinked_ancestor_directories() {
    let (_directory, _database, _assets, grants) = open();
    let pick_directory = tempfile::tempdir().expect("pick directory");
    let pick = fs::canonicalize(pick_directory.path()).expect("canonical pick");
    let outside = tempfile::tempdir().expect("outside");
    let secret = outside.path().join("secret.txt");
    fs::write(&secret, b"secret").expect("outside file");
    let link_directory = pick.join("linkdir");
    std::os::unix::fs::symlink(outside.path(), &link_directory).expect("symlink dir");

    let job_id = id();
    assert!(matches!(
        grants.issue_file(&job_id, link_directory.join("secret.txt")),
        Err(GrantError::LinkEscape)
    ));
    assert!(matches!(
        grants.issue_directory(&job_id, &link_directory),
        Err(GrantError::LinkEscape)
    ));
}

#[test]
fn cleanup_waits_for_an_active_publish_before_rename() {
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let parts = unit(&job, &document, &segment, 1, 0, b"concurrent bytes");
    let relative_path = parts.unit.assets[0].asset.relative_path.clone();
    let final_path = assets.absolute(&relative_path).expect("final path");

    let database = Arc::new(database);
    let (entered, entered_rx) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let publisher_database = Arc::clone(&database);
    let publisher_assets = assets.clone();
    let publisher = std::thread::spawn(move || {
        let mut hook = |point: FaultPoint| {
            if point == FaultPoint::BeforeRename {
                entered.send(()).expect("entered");
                release_rx.recv().expect("release");
            }
            Ok(())
        };
        publisher_database.commit_unit(&publisher_assets, parts.unit, Some(&mut hook))
    });
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("publisher reached the seam");

    let cleanup_database = Arc::clone(&database);
    let cleanup_assets = assets.clone();
    let cleanup =
        std::thread::spawn(move || cleanup_database.cleanup_orphans(&cleanup_assets));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !cleanup.is_finished(),
        "cleanup must block while a .part is being published"
    );

    release.send(()).expect("release publisher");
    assert_eq!(
        publisher.join().expect("publisher").expect("commit"),
        CommitOutcome::Committed
    );
    let report = cleanup.join().expect("cleanup").expect("sweep");
    assert!(final_path.is_file(), "the live .part was renamed, not removed");
    assert_eq!(total(&database, "asset"), 1);
    assert_eq!(report.asset_dirs_removed, 0);
}

#[test]
fn cleanup_waits_between_rename_and_the_commit_transaction() {
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    let (_directory, database, assets, _grants) = open();
    let document = document();
    database.insert_document(document.clone()).expect("document");
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone()).expect("segment");
    let document = database.get_document_entity(&document.id).expect("current document");
    let job = job(&document.id);
    database.insert_job(job.clone()).expect("job");

    let parts = unit(&job, &document, &segment, 1, 0, b"rename window bytes");
    let relative_path = parts.unit.assets[0].asset.relative_path.clone();
    let final_path = assets.absolute(&relative_path).expect("final path");

    let database = Arc::new(database);
    let (entered, entered_rx) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let publisher_database = Arc::clone(&database);
    let publisher_assets = assets.clone();
    let publisher = std::thread::spawn(move || {
        let mut hook = |point: FaultPoint| {
            if point == FaultPoint::AfterRenameBeforeTxn {
                entered.send(()).expect("entered");
                release_rx.recv().expect("release");
            }
            Ok(())
        };
        publisher_database.commit_unit(&publisher_assets, parts.unit, Some(&mut hook))
    });
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("publisher reached the seam");
    assert!(final_path.is_file());

    let cleanup_database = Arc::clone(&database);
    let cleanup_assets = assets.clone();
    let cleanup =
        std::thread::spawn(move || cleanup_database.cleanup_orphans(&cleanup_assets));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !cleanup.is_finished(),
        "cleanup must block between rename and the commit transaction"
    );

    release.send(()).expect("release publisher");
    assert_eq!(
        publisher.join().expect("publisher").expect("commit"),
        CommitOutcome::Committed
    );
    let report = cleanup.join().expect("cleanup").expect("sweep");
    assert!(final_path.is_file(), "the committed directory must survive cleanup");
    assert_eq!(total(&database, "asset"), 1);
    assert_eq!(report.asset_dirs_removed, 0);
}
