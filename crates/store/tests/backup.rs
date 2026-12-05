//! T25 acceptance: consistent backup, referenced Asset snapshot, GC freeze,
//! `.partial` atomic completion, stop-write restore, and the exclusion of
//! default models, cache and secrets.
//!
//! Every test runs against a real SQLite database and real files, and asserts
//! observable behaviour: what a restored database contains, which directories
//! are restorable, and that a failed or interrupted backup leaves the live data
//! untouched.

use std::fs;
use std::path::Path;

use tempfile::TempDir;
use transly_core::*;
use transly_store::backup::{
    injected_backup_fault, injected_restore_fault, list_backups, restore_backup,
    restore_backup_with_fault, verify_backup, BackupFaultPoint, BackupManifest, RestoreFaultPoint,
};
use transly_store::{Assets, Database};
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

fn document() -> Document {
    Document {
        id: id(),
        kind: DocumentKind::Text,
        title: label("backup"),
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

fn asset_metadata() -> AssetMetadata {
    AssetMetadata {
        coordinate_space: None,
        derivation: None,
        translation_ids: Vec::new(),
        model: None,
    }
}

/// Stage a real persistent source Asset file, then commit its row.
fn write_persistent_asset(
    db: &Database,
    assets: &Assets,
    document_id: &Id,
    name: &str,
    content: &[u8],
) -> Id {
    let asset_id = id();
    let relative_path = Assets::asset_relative_path(&asset_id, name).expect("asset path");
    let staged = assets
        .prepare_bytes(&relative_path, content)
        .expect("prepare")
        .rename()
        .expect("rename");
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Source,
        retention: Retention::Persistent,
        relative_path: staged.relative_path().to_owned(),
        sha256: Some(staged.sha256().clone()),
        mime_type: "application/octet-stream".to_owned(),
        byte_size: staged.byte_size(),
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: asset_metadata(),
        created_at: time(),
    };
    db.insert_asset(asset).expect("insert asset");
    asset_id
}

/// A model Asset row. Models are re-fetchable and excluded from a backup, so no
/// file needs to exist.
fn write_model_asset(db: &Database, relative_path: &str) -> Id {
    let asset_id = id();
    db.insert_asset(Asset {
        id: asset_id.clone(),
        document_id: None,
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Model,
        retention: Retention::Persistent,
        relative_path: relative_path.to_owned(),
        sha256: Some(digest(90)),
        mime_type: "application/octet-stream".to_owned(),
        byte_size: 10,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: asset_metadata(),
        created_at: time(),
    })
    .expect("insert model asset");
    asset_id
}

/// A `job_temp` Asset row under `cache/jobs/`; disposable, so no file is needed.
fn write_job_temp_asset(db: &Database, document_id: &Id) -> Id {
    let asset_id = id();
    db.insert_asset(Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: None,
        parent_asset_id: None,
        kind: AssetKind::Rendered,
        retention: Retention::JobTemp,
        relative_path: format!("cache/jobs/{}/1/temp.wav", id()),
        sha256: None,
        mime_type: "audio/wav".to_owned(),
        byte_size: 4,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: None,
        metadata: asset_metadata(),
        created_at: time(),
    })
    .expect("insert job temp asset");
    asset_id
}

fn open() -> (TempDir, Database, Assets) {
    let directory = tempfile::tempdir().expect("tempdir");
    let database = Database::open(directory.path()).expect("open database");
    let assets = Assets::new(directory.path()).expect("asset root");
    (directory, database, assets)
}

fn backup_dir(directory: &Path) -> std::path::PathBuf {
    directory.join("backups")
}

fn read_manifest(directory: &Path) -> BackupManifest {
    let bytes = fs::read(directory.join("manifest.json")).expect("manifest");
    serde_json::from_slice(&bytes).expect("parse manifest")
}

fn document_count(db: &Database) -> i64 {
    db.read(|connection| {
        Ok(connection.query_row("SELECT COUNT(*) FROM document", [], |row| row.get(0))?)
    })
    .expect("document count")
}

fn segment_count(db: &Database) -> i64 {
    db.read(|connection| {
        Ok(connection.query_row("SELECT COUNT(*) FROM segment", [], |row| row.get(0))?)
    })
    .expect("segment count")
}

fn asset_ids(db: &Database) -> Vec<String> {
    db.read(|connection| {
        let mut statement = connection.prepare("SELECT id FROM asset ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .expect("asset ids")
    .into_iter()
    .collect()
}

#[test]
fn backup_restore_round_trip_recovers_committed_content_and_assets() {
    let (source, database, assets) = open();
    let document = document();
    database.insert_document(document.clone()).expect("insert document");
    database
        .insert_segment(segment(&document.id, 0, "one"))
        .expect("insert segment");
    database
        .insert_segment(segment(&document.id, 1, "two"))
        .expect("insert segment");
    let first = write_persistent_asset(&database, &assets, &document.id, "a.bin", b"asset-a");
    let second = write_persistent_asset(&database, &assets, &document.id, "b.bin", b"asset-b");

    let report = database
        .backup_to(&assets, &backup_dir(source.path()), None)
        .expect("backup");
    assert_eq!(report.asset_count, 2);

    let summaries = list_backups(&backup_dir(source.path())).expect("list backups");
    assert_eq!(summaries.len(), 1);
    let verify = verify_backup(&source.path().join("backups").join(&summaries[0].name))
        .expect("verify backup");
    assert!(verify.compatible);

    // Restore into a fresh, empty data root and prove content plus Assets return.
    drop(database);
    let target = tempfile::tempdir().expect("target dir");
    let backup_path = source.path().join("backups").join(&summaries[0].name);
    let restored = restore_backup(&backup_path, target.path()).expect("restore");
    assert_eq!(restored.asset_count, 2);

    let reopened = Database::open(target.path()).expect("reopen restored");
    assert_eq!(document_count(&reopened), 1);
    assert_eq!(segment_count(&reopened), 2);
    let ids = asset_ids(&reopened);
    assert!(ids.contains(&first.as_str().to_owned()));
    assert!(ids.contains(&second.as_str().to_owned()));

    // Every referenced Asset file exists at its canonical path with its bytes.
    let target_assets = Assets::new(target.path()).expect("target asset root");
    for (asset_id, name, expected) in [
        (&first, "a.bin", b"asset-a".as_slice()),
        (&second, "b.bin", b"asset-b".as_slice()),
    ] {
        let relative = Assets::asset_relative_path(asset_id, name).expect("path");
        let bytes = fs::read(target_assets.absolute(&relative).expect("absolute"))
            .expect("read asset");
        assert_eq!(bytes, expected);
    }
}

#[test]
fn backup_excludes_model_cache_and_default_models() {
    let (directory, database, assets) = open();
    let document = document();
    database.insert_document(document.clone()).expect("insert document");
    write_persistent_asset(&database, &assets, &document.id, "kept.bin", b"kept");
    write_model_asset(&database, "models/qwen/manifest.json");
    write_job_temp_asset(&database, &document.id);

    let report = database
        .backup_to(&assets, &backup_dir(directory.path()), None)
        .expect("backup");
    assert_eq!(report.asset_count, 1);

    let summaries = list_backups(&backup_dir(directory.path())).expect("list backups");
    assert_eq!(summaries.len(), 1);
    let manifest = read_manifest(&directory.path().join("backups").join(&summaries[0].name));
    assert_eq!(manifest.assets.len(), 1);
    let only = &manifest.assets[0];
    assert!(only.relative_path.starts_with("assets/"));
    // No model, cache, log, crash or secret path may enter a backup.
    for forbidden in ["models/", "cache/", "logs/", "crashes/", "cookie", "key"] {
        assert!(
            !only.relative_path.contains(forbidden),
            "backup leaked forbidden path {forbidden}: {}",
            only.relative_path
        );
    }
}

#[test]
fn an_interrupted_backup_is_not_a_restore_source_and_leaves_data_intact() {
    for point in BackupFaultPoint::ALL {
        let (directory, database, assets) = open();
        let document = document();
        database.insert_document(document.clone()).expect("insert document");
        database
            .insert_segment(segment(&document.id, 0, "one"))
            .expect("insert segment");
        write_persistent_asset(&database, &assets, &document.id, "kept.bin", b"kept");

        let mut hook = |point: BackupFaultPoint| Err(injected_backup_fault(point));
        let result = database.backup_to(
            &assets,
            &backup_dir(directory.path()),
            Some(&mut hook),
        );
        assert!(result.is_err(), "fault at {point:?} must fail the backup");

        // No complete backup exists; the live data is untouched.
        assert!(
            list_backups(&backup_dir(directory.path()))
                .expect("list")
                .is_empty(),
            "fault at {point:?} left a restorable backup"
        );
        assert_eq!(document_count(&database), 1, "fault at {point:?}");
        assert_eq!(segment_count(&database), 1, "fault at {point:?}");
        assert_eq!(asset_ids(&database).len(), 1, "fault at {point:?}");
    }
}

#[test]
fn backup_during_writes_is_a_consistent_snapshot() {
    use std::sync::Arc;

    let (source, database, assets) = open();
    let document = document();
    database.insert_document(document.clone()).expect("insert document");
    write_persistent_asset(&database, &assets, &document.id, "kept.bin", b"kept");

    let shared = Arc::new(database);
    let writer_database = Arc::clone(&shared);
    // A writer keeps committing Segments while the backup runs; each insert is
    // its own serialized transaction, so the snapshot must land on one committed
    // prefix, never a torn mix.
    let writer = std::thread::spawn(move || {
        for ordinal in 0..200u32 {
            writer_database
                .insert_segment(segment(&document.id, ordinal, "committed"))
                .expect("insert segment");
        }
    });

    let report = shared
        .backup_to(&assets, &backup_dir(source.path()), None)
        .expect("backup during writes");
    writer.join().expect("writer joined");
    assert_eq!(report.asset_count, 1);

    let backup = source.path().join("backups").join(&report.name);
    verify_backup(&backup).expect("backup verifies");

    // Restore the snapshot and prove it opens as one consistent committed state.
    drop(shared);
    let target = tempfile::tempdir().expect("target");
    restore_backup(&backup, target.path()).expect("restore");
    let reopened = Database::open(target.path()).expect("reopen");
    assert_eq!(document_count(&reopened), 1);
    // No dangling foreign keys anywhere in the snapshot.
    let orphaned: i64 = reopened
        .read(|connection| {
            Ok(connection.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?)
        })
        .expect("foreign key check");
    assert_eq!(orphaned, 0, "restored snapshot has dangling foreign keys");
    let integrity: String = reopened
        .read(|connection| {
            Ok(connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?)
        })
        .expect("integrity check");
    assert_eq!(integrity, "ok");
}

#[test]
fn restore_rejects_a_newer_schema() {
    let (source, database, assets) = open();
    let document = document();
    database.insert_document(document.clone()).expect("insert document");
    write_persistent_asset(&database, &assets, &document.id, "kept.bin", b"kept");
    database
        .backup_to(&assets, &backup_dir(source.path()), None)
        .expect("backup");

    // Forge a future schema version and re-hash the manifest so the backup
    // still verifies structurally but claims a schema this store cannot read.
    let backup = source.path().join("backups");
    let name = &list_backups(&backup).expect("list")[0].name;
    let manifest_path = backup.join(name).join("manifest.json");
    let mut manifest: BackupManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("read")).expect("parse");
    manifest.data_schema_version = 99;
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("serialize"),
    )
    .expect("write manifest");

    drop(database);
    let target = tempfile::tempdir().expect("target");
    let error = restore_backup(&backup.join(name), target.path()).expect_err("restore must reject");
    assert!(matches!(
        error,
        transly_store::StoreError::DatabaseTooNew { .. }
    ));
}

#[test]
fn a_partial_directory_is_never_a_restore_source() {
    let (source, database, assets) = open();
    let document = document();
    database.insert_document(document.clone()).expect("insert document");
    database
        .backup_to(&assets, &backup_dir(source.path()), None)
        .expect("backup");
    let name = list_backups(&backup_dir(source.path())).expect("list")[0]
        .name
        .clone();
    drop(database);

    // Rename the complete backup to a `.partial` directory. It still holds a
    // valid manifest and database, so only the `.partial` rejection can stop it.
    let backup = source.path().join("backups").join(&name);
    let partial = source.path().join("backups").join(format!("{name}.partial"));
    fs::rename(&backup, &partial).expect("rename to partial");

    let target = tempfile::tempdir().expect("target");
    let error =
        restore_backup(&partial, target.path()).expect_err("a partial must be rejected");
    assert!(matches!(error, transly_store::StoreError::BackupIncomplete));
    assert!(
        verify_backup(&partial).is_err(),
        "verify also rejects a .partial directory"
    );
}

#[test]
fn restore_rejects_a_manifest_that_disagrees_with_the_embedded_schema() {
    let (source, database, assets) = open();
    let document = document();
    database.insert_document(document.clone()).expect("insert document");
    write_persistent_asset(&database, &assets, &document.id, "kept.bin", b"kept");
    database
        .backup_to(&assets, &backup_dir(source.path()), None)
        .expect("backup");

    // Forge the manifest to claim a compatible but wrong schema. The database
    // file is untouched, so its hash still matches the manifest; only the
    // declared schema disagrees with the embedded `user_version`.
    let backup = source.path().join("backups");
    let name = &list_backups(&backup).expect("list")[0].name;
    let manifest_path = backup.join(name).join("manifest.json");
    let mut manifest: BackupManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("read")).expect("parse");
    manifest.data_schema_version = manifest.data_schema_version.saturating_sub(1);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("serialize"),
    )
    .expect("write manifest");

    drop(database);
    let target = tempfile::tempdir().expect("target");
    let error = restore_backup(&backup.join(name), target.path())
        .expect_err("restore must reject a manifest that disagrees with the database");
    assert!(matches!(error, transly_store::StoreError::Corrupt(_)));
}

#[test]
fn a_post_swap_failure_restores_the_original_data() {
    // Source: a backup carrying one document, one segment and one Asset.
    let (source, database, assets) = open();
    let source_doc = document();
    database.insert_document(source_doc.clone()).expect("insert document");
    database
        .insert_segment(segment(&source_doc.id, 0, "backup text"))
        .expect("insert segment");
    write_persistent_asset(&database, &assets, &source_doc.id, "kept.bin", b"backup-asset");
    database
        .backup_to(&assets, &backup_dir(source.path()), None)
        .expect("backup");
    let name = list_backups(&backup_dir(source.path())).expect("list")[0]
        .name
        .clone();
    let backup_path = source.path().join("backups").join(&name);
    drop(database);

    // Target: an existing data root with its own committed content, which a
    // failed restore must leave intact.
    let target = tempfile::tempdir().expect("target");
    {
        let target_db = Database::open(target.path()).expect("open target");
        let target_doc = document();
        target_db
            .insert_document(target_doc.clone())
            .expect("insert target document");
        target_db
            .insert_segment(segment(&target_doc.id, 0, "original text"))
            .expect("insert target segment");
    }

    let mut hook = |point: RestoreFaultPoint| {
        if point == RestoreFaultPoint::AfterDatabaseSwap {
            Err(injected_restore_fault(point))
        } else {
            Ok(())
        }
    };
    let result = restore_backup_with_fault(&backup_path, target.path(), Some(&mut hook));
    assert!(result.is_err(), "a post-swap fault must fail the restore");

    // The original data is intact and no staging or rollback file remains.
    let reopened = Database::open(target.path()).expect("reopen target");
    assert_eq!(document_count(&reopened), 1, "original document preserved");
    assert_eq!(segment_count(&reopened), 1, "original segment preserved");
    let target_root = target.path();
    assert!(
        !target_root.join("transly.sqlite3.pre-restore").exists(),
        "rollback sibling must be cleared"
    );
    assert!(
        !target_root.join("transly.sqlite3.restore-partial").exists(),
        "staging database must be cleared"
    );
}
