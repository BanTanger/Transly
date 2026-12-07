use std::fs;

use transly_core::*;
use transly_store::assets::{
    injected_fault, Assets, FaultPoint, FileGrants, GrantError, InputAssetSpec,
};
use transly_store::{
    AssetContent, CommitOutcome, Database, StoreError, UnitAsset, UnitCommit,
};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "file-grants",
        description: "authorized picker grants, persistent input copy, three atomic commit crash seams",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    execute(arguments).map_err(|error| error.to_string())
}

fn execute(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let faults = parse_faults(arguments).map_err(|error| std::io::Error::other(error))?;
    let data = tempfile::tempdir()?;
    let pick_directory = tempfile::tempdir()?;
    let pick = fs::canonicalize(pick_directory.path())?;
    let database = Database::open(data.path())?;
    let assets = Assets::new(data.path())?;
    let grants = FileGrants::new();

    let document = document();
    database.insert_document(document.clone())?;
    let segment = segment(&document.id, 0, "今日は晴れです。");
    database.insert_segment(segment.clone())?;
    let document = database.get_document_entity(&document.id)?;
    let job = job(&document.id);
    database.insert_job(job.clone())?;

    persist_input(&database, &assets, &grants, &pick, &document)?;
    grant_rejections(&database, &assets, &grants, &pick, &job)?;
    boundary_rejections(&database, &assets, &grants, &pick, &document, &segment, &job)?;

    let mut committed = 0usize;
    for (index, target) in faults.iter().copied().enumerate() {
        fault_round(
            &database,
            &assets,
            &document,
            &segment,
            &job,
            index,
            target,
        )?;
        committed += 1;
    }

    let baseline = normal_commit(&database, &assets, &document, &segment, &job, 90)?;
    committed += 1;
    require(
        baseline == CommitOutcome::Committed,
        "baseline commit did not commit",
    )?;

    cancelled_and_stale(&database, &assets, &document, &segment, &job)?;
    assert_no_dangling_files(&database, &assets)?;
    let cleanup = database.cleanup_orphans(&assets)?;

    println!(
        "transly-driver file-grants: ok crashes={committed} translations={} cues={} parts_cleaned={} asset_dirs_cleaned={} job_dirs_cleaned={}",
        count(&database, "SELECT COUNT(*) FROM translation", None)?,
        count(&database, "SELECT COUNT(*) FROM subtitle_cue", None)?,
        cleanup.part_files_removed,
        cleanup.asset_dirs_removed,
        cleanup.job_dirs_removed,
    );
    Ok(())
}

fn parse_faults(arguments: &[String]) -> Result<Vec<FaultPoint>, String> {
    let mut points: Vec<FaultPoint> = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--faults" => {
                let value = arguments
                    .get(index + 1)
                    .ok_or_else(|| "--faults needs a value".to_owned())?;
                let selected = match value.as_str() {
                    "all" => FaultPoint::ALL.to_vec(),
                    "none" => Vec::new(),
                    list => list
                        .split(',')
                        .map(|name| {
                            FaultPoint::parse(name)
                                .ok_or_else(|| format!("unknown fault point: {name}"))
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                };
                for point in selected {
                    if !points.contains(&point) {
                        points.push(point);
                    }
                }
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(points)
}

fn persist_input(
    database: &Database,
    assets: &Assets,
    grants: &FileGrants,
    pick: &std::path::Path,
    document: &Document,
) -> Result<(), Box<dyn std::error::Error>> {
    let source = pick.join("input.txt");
    fs::write(&source, b"transly source bytes\n")?;
    let job_id = id();
    let grant = grants.issue_file(&job_id, &source)?;
    let mut handle = grants.open_file(&job_id, &grant).map_err(io_error)?;
    let asset = assets.persist_input(
        database,
        &mut handle,
        InputAssetSpec {
            id: id(),
            kind: AssetKind::Source,
            document_id: Some(document.id.clone()),
            job_id: None,
            parent_asset_id: None,
            mime_type: "text/plain".to_owned(),
            file_name: "input.txt".to_owned(),
            metadata: AssetMetadata {
                coordinate_space: None,
                derivation: None,
                translation_ids: Vec::new(),
                model: None,
            },
            created_at: time(),
        },
    )?;
    require(
        asset.byte_size == handle.byte_size() && asset.sha256.is_some(),
        "input copy does not match the granted size and digest",
    )?;
    require(
        fs::read(assets.absolute(&asset.relative_path)?)? == b"transly source bytes\n".as_slice(),
        "persistent input bytes differ from the source",
    )?;
    Ok(())
}

fn grant_rejections(
    database: &Database,
    assets: &Assets,
    grants: &FileGrants,
    pick: &std::path::Path,
    job: &Job,
) -> Result<(), Box<dyn std::error::Error>> {
    let _ = (database, assets);
    let source = pick.join("probe.txt");
    fs::write(&source, b"probe bytes")?;

    require(
        matches!(
            grants.issue_file(&job.id, std::path::Path::new("relative.txt")),
            Err(GrantError::NotAbsolute)
        ),
        "relative path was accepted",
    )?;
    require(
        matches!(
            grants.issue_file(&job.id, pick.join("..").join("probe.txt")),
            Err(GrantError::Traversal)
        ),
        "traversal path was accepted",
    )?;

    let nested = pick.join("nested");
    fs::create_dir_all(&nested)?;
    require(
        matches!(
            grants.issue_file_in_root(&job.id, Some(nested.as_path()), &source),
            Err(GrantError::OutsideRoot)
        ),
        "file outside the granted root was accepted",
    )?;

    let grant = grants.issue_file(&job.id, &source)?;
    require(
        matches!(
            grants.open_file(&id(), &grant),
            Err(GrantError::NotAuthorized)
        ),
        "foreign Job used another Job's grant",
    )?;

    fs::write(&source, b"changed probe bytes")?;
    require(
        matches!(
            grants.open_file(&job.id, &grant),
            Err(GrantError::SourceChanged)
        ),
        "replaced source passed as the granted file",
    )?;
    Ok(())
}

fn boundary_rejections(
    database: &Database,
    assets: &Assets,
    grants: &FileGrants,
    pick: &std::path::Path,
    document: &Document,
    segment: &Segment,
    job: &Job,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(unix))]
    let _ = (assets, document, segment);

    // Export writes go through the authorized directory handle.
    let export_directory = pick.join("exports");
    fs::create_dir_all(&export_directory)?;
    let export_grant = grants.issue_directory(&job.id, &export_directory)?;
    let exported =
        grants.write_export(&job.id, &export_grant, "result.srt", b"1\n00:00:00,000\n")?;
    require(
        exported.byte_size == b"1\n00:00:00,000\n".len() as u64,
        "export byte size",
    )?;
    require(
        fs::read(export_directory.join("result.srt"))? == b"1\n00:00:00,000\n".as_slice(),
        "export bytes differ",
    )?;

    #[cfg(unix)]
    {
        // Replacing the granted directory with a symlink must not redirect the write.
        let moved = pick.join("moved-exports");
        fs::rename(&export_directory, &moved)?;
        let outside_directory = tempfile::tempdir()?;
        std::os::unix::fs::symlink(outside_directory.path(), &export_directory)?;
        let error = grants
            .write_export(&job.id, &export_grant, "escaped.srt", b"must not escape")
            .expect_err("a replaced export directory accepted the write");
        require(
            matches!(error, GrantError::LinkEscape | GrantError::RootChanged),
            "replaced export directory returned the wrong error",
        )?;
        require(
            !outside_directory.path().join("escaped.srt").exists(),
            "export escaped the authorized directory",
        )?;
        require(
            !moved.join("escaped.srt").exists(),
            "export was written after the replacement",
        )?;

        // A symlinked ancestor must not be treated as an authorized path.
        let outside_file = outside_directory.path().join("secret.txt");
        fs::write(&outside_file, b"secret")?;
        let link_directory = pick.join("linkdir");
        std::os::unix::fs::symlink(outside_directory.path(), &link_directory)?;
        require(
            matches!(
                grants.issue_file(&job.id, link_directory.join("secret.txt")),
                Err(GrantError::LinkEscape)
            ),
            "symlinked ancestor was granted",
        )?;

        // A pre-existing symlink at an asset path is rejected, never followed.
        let parts = unit(job, document, segment, 201, 201, b"matching bytes");
        let relative_path = parts.unit.assets[0].asset.relative_path.clone();
        let final_path = assets.absolute(&relative_path)?;
        fs::create_dir_all(final_path.parent().ok_or("asset parent")?)?;
        let outside_asset = outside_directory.path().join("outside-asset.txt");
        fs::write(&outside_asset, b"matching bytes")?;
        std::os::unix::fs::symlink(&outside_asset, &final_path)?;
        let error = database
            .commit_unit(assets, parts.unit, None)
            .expect_err("a symlink asset target was committed");
        require(
            error.code() == transly_core::ErrorCode::InvalidArgument,
            "symlink asset target returned the wrong error",
        )?;
        require(
            fs::read(&outside_asset)? == b"matching bytes".as_slice(),
            "symlink asset target was written",
        )?;
        require(
            fs::symlink_metadata(&final_path)?
                .file_type()
                .is_symlink(),
            "symlink asset target was replaced",
        )?;
    }

    // `AssetContent::None` only commits an existing file.
    let mut missing = unit(job, document, segment, 202, 202, b"");
    missing.unit.assets[0].content = AssetContent::None;
    let error = database
        .commit_unit(assets, missing.unit, None)
        .expect_err("a missing AssetContent::None file was committed");
    require(
        error.code() == transly_core::ErrorCode::InvalidArgument,
        "missing AssetContent::None file returned the wrong error",
    )?;
    Ok(())
}

fn fault_round(
    database: &Database,
    assets: &Assets,
    document: &Document,
    segment: &Segment,
    job: &Job,
    index: usize,
    target: FaultPoint,
) -> Result<(), Box<dyn std::error::Error>> {
    let version = u32::try_from(index + 1)?;
    let ordinal = u32::try_from(index)?;
    let bytes = format!("round-{index}-result").into_bytes();
    let parts = unit(job, document, segment, version, ordinal, &bytes);
    let relative_path = parts.unit.assets[0].asset.relative_path.clone();
    let final_path = assets.absolute(&relative_path)?;

    let mut hook = |point: FaultPoint| {
        if point == target {
            Err(injected_fault(point))
        } else {
            Ok(())
        }
    };
    database
        .commit_unit(assets, parts.unit.clone(), Some(&mut hook))
        .expect_err("fault seam did not abort");

    match target {
        FaultPoint::BeforeRename => {
            require(!final_path.exists(), "rename ran before its seam")?;
            require(
                count(database, "SELECT COUNT(*) FROM translation WHERE id = ?1", Some(parts.translation_id.as_str()))? == 0,
                "translation committed before rename",
            )?;
            let report = database.cleanup_orphans(assets)?;
            require(report.part_files_removed >= 1, "part file not detected")?;
            require(report.asset_dirs_removed >= 1, "unreferenced asset dir kept")?;
        }
        FaultPoint::AfterRenameBeforeTxn => {
            require(final_path.is_file(), "file not renamed before transaction")?;
            require(
                count(database, "SELECT COUNT(*) FROM translation WHERE id = ?1", Some(parts.translation_id.as_str()))? == 0,
                "transaction committed despite the crash",
            )?;
            let report = database.cleanup_orphans(assets)?;
            require(report.asset_dirs_removed >= 1, "orphan file kept")?;
        }
        FaultPoint::AfterTxn => {
            require(
                count(database, "SELECT COUNT(*) FROM translation WHERE id = ?1", Some(parts.translation_id.as_str()))? == 1,
                "transaction did not commit",
            )?;
        }
    }

    let outcome = database.commit_unit(assets, parts.unit.clone(), None)?;
    match target {
        FaultPoint::AfterTxn => require(
            outcome == CommitOutcome::AlreadyCommitted,
            "retry after commit was not idempotent",
        )?,
        _ => require(outcome == CommitOutcome::Committed, "retry did not commit")?,
    }
    let again = database.commit_unit(assets, parts.unit, None)?;
    require(
        again == CommitOutcome::AlreadyCommitted,
        "third commit was not idempotent",
    )?;
    require(
        count(database, "SELECT COUNT(*) FROM translation WHERE id = ?1", Some(parts.translation_id.as_str()))? == 1,
        "translation duplicated",
    )?;
    require(
        count(database, "SELECT COUNT(*) FROM subtitle_cue WHERE id = ?1", Some(parts.cue_id.as_str()))? == 1,
        "cue duplicated",
    )?;
    require(
        fs::read(&final_path)? == bytes,
        "committed file bytes differ",
    )?;
    assert_no_dangling_files(database, assets)?;
    Ok(())
}

fn normal_commit(
    database: &Database,
    assets: &Assets,
    document: &Document,
    segment: &Segment,
    job: &Job,
    version: u32,
) -> Result<CommitOutcome, Box<dyn std::error::Error>> {
    let parts = unit(job, document, segment, version, version, b"baseline");
    let outcome = database.commit_unit(assets, parts.unit, None)?;
    Ok(outcome)
}

fn cancelled_and_stale(
    database: &Database,
    assets: &Assets,
    document: &Document,
    segment: &Segment,
    job: &Job,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut cancelled = database.get_job_entity(&job.id)?;
    cancelled.event_seq = cancelled.event_seq.checked_add(1).ok_or("event sequence overflow")?;
    cancelled.state = JobState::Cancelling;
    cancelled.cancel_requested = true;
    cancelled.updated_at = later();
    database.update_job(cancelled, 1)?;

    let late = unit(job, document, segment, 95, 95, b"late");
    let error = database
        .commit_unit(assets, late.unit, None)
        .expect_err("cancelled Job accepted a unit");
    require(
        matches!(error, StoreError::RevisionConflict),
        "cancelled Job returned the wrong error",
    )?;

    let superseded = job_generation(&document.id, 2);
    database.insert_job(superseded.clone())?;
    let mut stale = unit(&superseded, document, segment, 96, 96, b"stale");
    stale.unit.generation = 1;
    let error = database
        .commit_unit(assets, stale.unit, None)
        .expect_err("old generation accepted a unit");
    require(
        matches!(error, StoreError::RevisionConflict),
        "old generation returned the wrong error",
    )?;
    Ok(())
}

fn assert_no_dangling_files(
    database: &Database,
    assets: &Assets,
) -> Result<(), Box<dyn std::error::Error>> {
    let rows: Vec<(String, String, i64)> = database.read(|connection| {
        let mut statement = connection.prepare("SELECT id, relative_path, byte_size FROM asset")?;
        let mapped = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let mut rows = Vec::new();
        for item in mapped {
            rows.push(item?);
        }
        Ok(rows)
    })?;
    for (id, relative_path, byte_size) in rows {
        require(!relative_path.ends_with(".part"), "row references a part file")?;
        let path = assets.absolute(&relative_path)?;
        let metadata = fs::metadata(&path)
            .map_err(|_| std::io::Error::other(format!("row {id} has no file")))?;
        require(metadata.is_file(), "row does not reference a file")?;
        require(
            metadata.len() == u64::try_from(byte_size)?,
            "row byte size disagrees with the file",
        )?;
    }
    Ok(())
}

fn require(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(std::io::Error::other(message.to_owned()).into())
    }
}

fn io_error(error: GrantError) -> std::io::Error {
    std::io::Error::other(error.to_string())
}

fn count(
    database: &Database,
    sql: &'static str,
    parameter: Option<&str>,
) -> Result<i64, Box<dyn std::error::Error>> {
    let value: i64 = database.read(|connection| {
        Ok(match parameter {
            Some(parameter) => {
                connection.query_row(sql, [parameter], |row| row.get::<_, i64>(0))?
            }
            None => connection.query_row(sql, [], |row| row.get::<_, i64>(0))?,
        })
    })?;
    Ok(value)
}

struct UnitParts {
    unit: UnitCommit,
    translation_id: Id,
    cue_id: Id,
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
        id: asset_id,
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
    UnitParts {
        translation_id: translation.id.clone(),
        cue_id: cue.id.clone(),
        unit: UnitCommit {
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
        },
    }
}

fn document() -> Document {
    Document {
        id: id(),
        kind: DocumentKind::Web,
        title: label("driver"),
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
            extractor_version: label("driver"),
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
            model_label: label("driver"),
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
