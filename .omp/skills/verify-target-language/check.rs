#[path = "verify_target_language_fixtures.rs"]
mod fixtures;

use fixtures::{document, segment, translation};
use transly_core::{Segment, Translation, Validate};
use transly_store::{Database, StoreError};

const LANGUAGES: [&str; 7] = ["en", "ja", "zh-Hans", "zh-Hant", "pt-BR", "EN", "en-US"];

fn rejected(result: Result<(), StoreError>, context: &str) {
    assert!(matches!(result, Err(StoreError::InvalidEntity {
        entity: "translation", code: "INVALID_ARGUMENT"
    })), "LANGUAGE_REJECTION: {context}: expected InvalidEntity/translation/INVALID_ARGUMENT, got {result:?}");
}

fn total(db: &Database) -> i64 {
    db.read(|connection| Ok(connection.query_row("SELECT count(*) FROM translation", [], |row| row.get(0))?)).unwrap()
}

fn matching_rows_only(db: &Database, context: &str) {
    let bad: i64 = db.read(|connection| Ok(connection.query_row(
        "SELECT count(*) FROM translation t JOIN segment s ON s.id=t.segment_id \
         JOIN document d ON d.id=s.document_id WHERE t.target_lang <> d.target_lang",
        [], |row| row.get(0),
    )?)).unwrap();
    assert_eq!(bad, 0, "LANGUAGE_PERSISTENCE: {context}");
}

fn setup(targets: &[&str]) -> (tempfile::TempDir, Database, Vec<Segment>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let mut segments = vec![];
    for target in targets {
        let doc = document(target);
        doc.validate().unwrap();
        let item = segment(&doc);
        item.validate().unwrap();
        db.insert_document(doc).unwrap();
        db.insert_segment(item.clone()).unwrap();
        segments.push(item);
    }
    (dir, db, segments)
}

#[test]
fn all_language_pairs_and_insert_entrypoints() {
    let mut cases = 0;
    for doc_lang in LANGUAGES {
        for target in LANGUAGES {
            for selected in [false, true] {
                for batch_api in [false, true] {
                    let (_dir, db, segments) = setup(&[doc_lang]);
                    let candidate = translation(&segments[0], target, 1, selected);
                    candidate.validate().unwrap();
                    let expected = candidate.clone();
                    let context = format!("document={doc_lang} translation={target} selected={selected} batch_api={batch_api}");
                    let result = if batch_api {
                        db.write(move |tx| tx.insert_translation(&candidate))
                    } else {
                        db.insert_translation(candidate)
                    };
                    if doc_lang == target {
                        result.unwrap_or_else(|error| panic!("MATCHING_WRITE: {context}: {error}"));
                        assert_eq!(db.get_translation(&expected.id).unwrap(), expected, "MATCHING_WRITE: {context}");
                        assert_eq!(total(&db), 1, "MATCHING_WRITE: {context}");
                    } else {
                        rejected(result, &context);
                        assert!(matches!(db.get_translation(&expected.id), Err(StoreError::NotFound("translation"))), "LANGUAGE_PERSISTENCE: {context}");
                        assert_eq!(total(&db), 0, "LANGUAGE_PERSISTENCE: {context}");
                    }
                    matching_rows_only(&db, &context);
                    cases += 1;
                }
            }
        }
    }
    println!("COVERAGE language_matrix={cases} tags={LANGUAGES:?}");
}

// Enumerate every word of lengths 1..=3 over the four operations:
// insert matching/mismatching language into either of two different documents.
#[test]
fn every_short_write_sequence_and_atomic_batch() {
    let mut traces = 0;
    for length in 1..=3u32 {
        for word in 0..4u32.pow(length) {
            let operations: Vec<_> = (0..length).map(|step| (word / 4u32.pow(step)) % 4).collect();
            for atomic in [false, true] {
                let (_dir, db, segments) = setup(&["en", "ja"]);
                let sentinel = translation(&segments[0], "en", 1, false);
                db.insert_translation(sentinel.clone()).unwrap();
                let candidates: Vec<Translation> = operations.iter().enumerate().map(|(index, op)| {
                    let segment = &segments[(op / 2) as usize];
                    let target = match op { 0 | 3 => "en", 1 | 2 => "ja", _ => unreachable!() };
                    translation(segment, target, index as u32 + 2, false)
                }).collect();
                for candidate in &candidates { candidate.validate().unwrap(); }
                let context = format!("operations={operations:?} atomic={atomic}");
                let mut accepted = 0;
                if atomic {
                    let batch = candidates.clone();
                    let result = db.write(move |tx| {
                        for candidate in &batch { tx.insert_translation(candidate)?; }
                        Ok(())
                    });
                    if operations.iter().any(|op| op % 2 == 1) {
                        rejected(result, &context);
                    } else {
                        result.unwrap();
                        accepted = length as i64;
                    }
                } else {
                    for (op, candidate) in operations.iter().zip(&candidates) {
                        let result = db.insert_translation(candidate.clone());
                        if op % 2 == 1 { rejected(result, &context); }
                        else { result.unwrap(); accepted += 1; }
                        matching_rows_only(&db, &context);
                        assert_eq!(total(&db), 1 + accepted, "ATOMIC_ROLLBACK: {context}");
                    }
                }
                assert_eq!(total(&db), 1 + accepted, "ATOMIC_ROLLBACK: {context}");
                assert_eq!(db.get_translation(&sentinel.id).unwrap(), sentinel, "ATOMIC_ROLLBACK: {context}");
                for (op, candidate) in operations.iter().zip(&candidates) {
                    let should_exist = if atomic { accepted > 0 } else { op % 2 == 0 };
                    if should_exist { assert_eq!(db.get_translation(&candidate.id).unwrap(), *candidate); }
                    else { assert!(matches!(db.get_translation(&candidate.id), Err(StoreError::NotFound("translation"))), "ATOMIC_ROLLBACK: {context}"); }
                }
                matching_rows_only(&db, &context);
                traces += 1;
            }
        }
    }
    println!("COVERAGE operation_traces={traces} alphabet=4 max_length=3 transaction_modes=2");
}
