// T25 backup/restore acceptance: a consistent backup during the committed
// state, `.partial` rejection at every fault point, ENOSPC safety, and a
// stop-write restore that recovers the last committed content and every
// referenced Asset.

use std::fs;

use tempfile::TempDir;
use transly_core::*;
use transly_store::backup::{
    injected_backup_fault, list_backups, restore_backup, verify_backup, BackupFaultPoint,
};
use transly_store::{Assets, Database};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "backup-restore",
        description: "consistent backup + stop-write restore; partial/ENOSPC never restorable (--faults all|none)",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    let faults = parse_faults(arguments)?;
    execute(faults).map_err(|error| error.to_string())
}

fn execute(faults: bool) -> Result<(), Box<dyn std::error::Error>> {
    let (source, database, assets) = open();
    let document = document();
    database.insert_document(document.clone())?;
    database.insert_segment(segment(&document.id, 0, "first sentence"))?;
    database.insert_segment(segment(&document.id, 1, "second sentence"))?;
    let first = write_asset(&database, &assets, &document.id, "a.bin", b"asset-a")?;
    let second = write_asset(&database, &assets, &document.id, "b.bin", b"asset-b")?;
    let backup_root = source.path().join("backups");

    // A clean backup is a restorable source.
    let report = database.backup_to(&assets, &backup_root, None)?;
    println!("backup: {} ({}, {} assets)", report.name, report.data_schema_version, report.asset_count);
    assert_eq!(list_backups(&backup_root)?.len(), 1, "one complete backup");
    let name = list_backups(&backup_root)?[0].name.clone();
    let verify = verify_backup(&backup_root.join(&name))?;
    assert!(verify.compatible, "backup must be compatible with the running schema");

    if faults {
        for point in BackupFaultPoint::ALL {
            let mut hook = |hit: BackupFaultPoint| {
                if hit == point {
                    Err(injected_backup_fault(hit))
                } else {
                    Ok(())
                }
            };
            let result = database.backup_to(&assets, &backup_root, Some(&mut hook));
            assert!(result.is_err(), "fault {point:?} must fail the backup");
            assert_eq!(
                list_backups(&backup_root)?.len(),
                1,
                "fault {point:?} must not leave a restorable backup"
            );
            assert_eq!(document_count(&database)?, 1, "fault {point:?} lost documents");
            assert_eq!(segment_count(&database)?, 2, "fault {point:?} lost segments");
            println!("fault {:<20} rejected partial, data intact", format!("{point:?}"));
        }
    }

    // Stop-write restore into a fresh root.
    drop(database);
    let target = tempfile::tempdir()?;
    let backup_path = backup_root.join(&name);
    let restored = restore_backup(&backup_path, target.path())?;
    assert_eq!(restored.asset_count, 2, "both assets restored");

    let reopened = Database::open(target.path())?;
    assert_eq!(document_count(&reopened)?, 1, "restored document");
    assert_eq!(segment_count(&reopened)?, 2, "restored segments");

    let target_assets = Assets::new(target.path())?;
    for (asset_id, name, bytes) in [
        (&first, "a.bin", &b"asset-a"[..]),
        (&second, "b.bin", &b"asset-b"[..]),
    ] {
        let relative = Assets::asset_relative_path(asset_id, name)?;
        let restored_bytes = fs::read(target_assets.absolute(&relative)?)?;
        assert_eq!(restored_bytes, bytes, "restored asset {name}");
    }

    println!(
        "backup-restore: committed content and all referenced Assets recovered{}",
        if faults { " under every fault point" } else { "" }
    );
    Ok(())
}

fn parse_faults(arguments: &[String]) -> Result<bool, String> {
    let mut faults = false;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--faults" => {
                let value = arguments.get(index + 1).ok_or("--faults requires all|none")?;
                match value.as_str() {
                    "all" => faults = true,
                    "none" => faults = false,
                    other => return Err(format!("unknown --faults value: {other}")),
                }
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(faults)
}

fn open() -> (TempDir, Database, Assets) {
    let directory = tempfile::tempdir().expect("tempdir");
    let database = Database::open(directory.path()).expect("open database");
    let assets = Assets::new(directory.path()).expect("asset root");
    (directory, database, assets)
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

fn document() -> Document {
    Document {
        id: id(),
        kind: DocumentKind::Text,
        title: label("driver backup"),
        source_lang: lang("ja"),
        target_lang: lang("zh-Hans"),
        source_ref: SourceRef::Web(WebSourceRef {
            kind: SourceWebTag::Web,
            canonical_url: "https://example.com".to_owned(),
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

fn write_asset(
    database: &Database,
    assets: &Assets,
    document_id: &Id,
    name: &str,
    content: &[u8],
) -> Result<Id, Box<dyn std::error::Error>> {
    let asset_id = id();
    let relative_path = Assets::asset_relative_path(&asset_id, name)?;
    let staged = assets.prepare_bytes(&relative_path, content)?.rename()?;
    database.insert_asset(Asset {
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
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: time(),
    })?;
    Ok(asset_id)
}

fn document_count(database: &Database) -> Result<i64, Box<dyn std::error::Error>> {
    Ok(database.read(|connection| {
        Ok(connection.query_row("SELECT COUNT(*) FROM document", [], |row| row.get(0))?)
    })?)
}

fn segment_count(database: &Database) -> Result<i64, Box<dyn std::error::Error>> {
    Ok(database.read(|connection| {
        Ok(connection.query_row("SELECT COUNT(*) FROM segment", [], |row| row.get(0))?)
    })?)
}
