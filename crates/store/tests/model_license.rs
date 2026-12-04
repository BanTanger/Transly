//! Model license acceptance persistence (`docs/design/16-model-manager.md` §4).
//!
//! The stored acceptance is bound to the exact license text digest. A changed
//! text makes the old record unusable, and re-accepting under a new digest
//! deletes the previous row so a later revert cannot resurrect it.

use tempfile::TempDir;
use transly_core::{Digest, Time};
use transly_store::{
    builtin_migrations, Database, LicenseDeclaration, ModelLicenseAcceptance, StoreError,
    CURRENT_SCHEMA_VERSION,
};

fn digest(seed: u8) -> Digest {
    Digest::of_hex(&format!("{seed:02x}").repeat(32)).expect("digest")
}

fn time(value: &str) -> Time {
    Time::try_from(value).expect("time")
}

fn acceptance(seed: u8, declaration: LicenseDeclaration, accepted_at: &str) -> ModelLicenseAcceptance {
    ModelLicenseAcceptance {
        catalog_id: "qwen3-8b-q4_k_m".to_owned(),
        license_text_sha256: digest(seed),
        declaration,
        accepted_at: time(accepted_at),
    }
}

fn open() -> (TempDir, Database) {
    let directory = TempDir::new().expect("tempdir");
    let database = Database::open(directory.path()).expect("open");
    (directory, database)
}

#[test]
fn an_acceptance_round_trips_with_its_text_digest_and_time() {
    let (_directory, database) = open();
    let record = acceptance(7, LicenseDeclaration::RegionApplicable, "2026-12-05T00:00:00.000Z");
    database
        .record_license_acceptance(record.clone())
        .expect("record");

    let stored = database
        .license_acceptance(&record.catalog_id, &record.license_text_sha256)
        .expect("read")
        .expect("stored acceptance");
    assert_eq!(stored, record);
}

#[test]
fn a_changed_text_digest_invalidates_the_previous_acceptance() {
    let (_directory, database) = open();
    let old = acceptance(1, LicenseDeclaration::RegionApplicable, "2026-12-05T00:00:00.000Z");
    database
        .record_license_acceptance(old.clone())
        .expect("old");

    // The license text changed; the UI shows the new digest.
    let new = acceptance(2, LicenseDeclaration::PrivateUse, "2026-12-05T00:01:00.000Z");
    database
        .record_license_acceptance(new.clone())
        .expect("new");

    assert!(database
        .license_acceptance(&old.catalog_id, &old.license_text_sha256)
        .expect("read old")
        .is_none());
    assert_eq!(
        database
            .license_acceptance(&new.catalog_id, &new.license_text_sha256)
            .expect("read new"),
        Some(new)
    );
}

#[test]
fn reverting_to_an_older_text_does_not_resurrect_the_old_acceptance() {
    let (_directory, database) = open();
    let first = acceptance(1, LicenseDeclaration::RegionApplicable, "2026-12-05T00:00:00.000Z");
    let second = acceptance(2, LicenseDeclaration::RegionApplicable, "2026-12-05T00:01:00.000Z");
    database.record_license_acceptance(first.clone()).expect("first");
    database.record_license_acceptance(second).expect("second");
    // Third-party catalog update returns to the original text.
    database.record_license_acceptance(first.clone()).expect("third");

    let stored = database
        .license_acceptance(&first.catalog_id, &first.license_text_sha256)
        .expect("read")
        .expect("re-accepted");
    assert_eq!(stored.accepted_at, first.accepted_at);
    assert_eq!(stored.declaration, LicenseDeclaration::RegionApplicable);
}

#[test]
fn declarations_are_stored_verbatim() {
    let (_directory, database) = open();
    for (seed, declaration) in [
        (1, LicenseDeclaration::RegionApplicable),
        (2, LicenseDeclaration::RegionRestricted),
        (3, LicenseDeclaration::PrivateUse),
    ] {
        let record = acceptance(seed, declaration, "2026-12-05T00:00:00.000Z");
        database.record_license_acceptance(record.clone()).expect("record");
        let stored = database
            .license_acceptance(&record.catalog_id, &record.license_text_sha256)
            .expect("read")
            .expect("stored");
        assert_eq!(stored.declaration, declaration);
    }
}

#[test]
fn an_invalid_catalog_id_is_rejected_instead_of_written() {
    let (_directory, database) = open();
    let mut record = acceptance(1, LicenseDeclaration::PrivateUse, "2026-12-05T00:00:00.000Z");
    record.catalog_id = "bad id with spaces".to_owned();
    match database.record_license_acceptance(record) {
        Err(StoreError::InvalidArgument("INVALID_ARGUMENT")) => {}
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

#[test]
fn a_version_one_database_migrates_and_keeps_acceptances() {
    let directory = TempDir::new().expect("tempdir");
    let path = directory.path().join("transly.sqlite3");
    {
        // Open at the pre-T08 schema, as an existing user install would.
        let legacy = Database::open_with_migrations(&path, &builtin_migrations()[..1])
            .expect("legacy open");
        assert_eq!(legacy.schema_version().expect("version"), 1);
    }
    let database = Database::open_file(&path).expect("migrated open");
    assert_eq!(
        database.schema_version().expect("version"),
        CURRENT_SCHEMA_VERSION
    );
    assert_eq!(database.open_report().previous_version, 1);

    let record = acceptance(9, LicenseDeclaration::PrivateUse, "2026-12-05T00:00:00.000Z");
    database.record_license_acceptance(record.clone()).expect("record");
    assert_eq!(
        database
            .license_acceptance(&record.catalog_id, &record.license_text_sha256)
            .expect("read"),
        Some(record)
    );
}
