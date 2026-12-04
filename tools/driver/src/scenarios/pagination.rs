use std::collections::HashSet;

use transly_core::*;
use transly_store::{Database, StoreError, MAX_PAGE_ITEMS, PAGE_UTF8_BUDGET};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const SEGMENT_COUNT: u32 = 100_000;
const BATCH: u32 = 1_000;
const PAGE_LIMIT: u32 = 100;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "pagination",
        description: "canonical Segments (default 100000, --segments N): cursor pages, 768KiB budget, TextRef ranges, stale cursor",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    let segments = parse_segments(arguments)?;
    execute(segments).map_err(|error| error.to_string())
}

/// Accept only `--segments <count>`; anything else is a driver bug, not an
/// invitation to silently run the default workload.
fn parse_segments(arguments: &[String]) -> Result<u32, String> {
    let mut segments: Option<u32> = None;
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        if argument == "--segments" {
            let value = arguments
                .get(index + 1)
                .ok_or("--segments requires a segment count")?;
            let parsed: u32 = value
                .parse()
                .map_err(|_| format!("invalid --segments value: {value}"))?;
            if parsed < 2 {
                return Err("--segments must be at least 2 to exercise cursors".to_owned());
            }
            if segments.replace(parsed).is_some() {
                return Err("--segments was given twice".to_owned());
            }
            index += 2;
        } else {
            return Err(format!("unknown argument: {argument}"));
        }
    }
    Ok(segments.unwrap_or(SEGMENT_COUNT))
}

fn execute(segment_count: u32) -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let database = Database::open(directory.path())?;

    let document_id = id();
    database.insert_document(document(&document_id))?;

    let mut ordinal = 0u32;
    while ordinal < segment_count {
        let mut batch = Vec::with_capacity(BATCH as usize);
        for offset in 0..BATCH {
            let ordinal = ordinal + offset;
            if ordinal >= segment_count {
                break;
            }
            let text = if ordinal % 997 == 0 {
                "x".repeat(6_000)
            } else {
                format!("segment {ordinal}")
            };
            batch.push(segment(&document_id, ordinal, &text));
        }
        database.write(move |tx| -> Result<(), StoreError> {
            for item in &batch {
                tx.insert_segment(item)?;
            }
            Ok(())
        })?;
        ordinal += BATCH;
    }

    let revision = database.get_document_entity(&document_id)?.revision;
    let mut first_cursor: Option<String> = None;
    let mut first_id: Option<Id> = None;
    let mut expected_ordinal = 0u32;
    let mut seen = HashSet::with_capacity(segment_count as usize);
    let mut pages = 0usize;
    let mut max_page_bytes = 0usize;
    let mut text_refs = 0usize;
    let mut range_chunks = 0usize;
    let mut next: Option<String> = None;
    loop {
        let page = database.list_segments(&document_id, next, PAGE_LIMIT, Some(revision))?;
        pages += 1;
        let encoded = serde_json::to_vec(&page)?.len();
        max_page_bytes = max_page_bytes.max(encoded);
        if encoded > PAGE_UTF8_BUDGET {
            return Err(format!("page {pages} encoded to {encoded} bytes").into());
        }
        if page.items.len() > MAX_PAGE_ITEMS {
            return Err(format!("page {pages} returned {} items", page.items.len()).into());
        }
        if first_cursor.is_none() {
            first_cursor = page.next_cursor.clone();
        }
        for item in &page.items {
            if item.ordinal != expected_ordinal {
                return Err(format!(
                    "ordinal {} out of order, expected {expected_ordinal}",
                    item.ordinal
                )
                .into());
            }
            expected_ordinal += 1;
            if !seen.insert(item.id.as_str().to_owned()) {
                return Err("duplicate Segment id".into());
            }
            if first_id.is_none() {
                first_id = Some(item.id.clone());
            }
            if let Some(reference) = &item.source_text_ref {
                text_refs += 1;
                if item.source_text.is_some() {
                    return Err("text_ref and inline text were both present".into());
                }
                if reference.total_scalars != 6_000 {
                    return Err("TextRef scalar count mismatch".into());
                }
                let mut offset = 0u32;
                let mut rebuilt = String::new();
                loop {
                    let range = database.read_text_range(
                        TextEntityKind::Segment,
                        &item.id,
                        "source_text",
                        item.source_revision,
                        offset,
                        4_096,
                    )?;
                    range_chunks += 1;
                    rebuilt.push_str(&range.text);
                    match range.next_offset {
                        Some(value) => offset = value,
                        None => break,
                    }
                }
                if rebuilt != "x".repeat(6_000) {
                    return Err("TextRef reconstruction mismatch".into());
                }
            }
        }
        match page.next_cursor {
            Some(value) => next = Some(value),
            None => break,
        }
    }
    if expected_ordinal != segment_count {
        return Err(format!(
            "paged {expected_ordinal} of {segment_count} segments"
        )
        .into());
    }
    if text_refs == 0 {
        return Err("no large Segment used a text_ref".into());
    }

    let single = database.list_segments(&document_id, None, 1, Some(revision))?;
    if single.items.len() != 1 || (segment_count > 1 && single.next_cursor.is_none()) {
        return Err("limit=1 did not produce a single-item page".into());
    }
    for invalid in [0u32, 101] {
        match database.list_segments(&document_id, None, invalid, Some(revision)) {
            Err(StoreError::InvalidArgument(_)) => {}
            other => {
                return Err(format!("limit {invalid} was not rejected: {other:?}").into())
            }
        }
    }

    let first_id = first_id.ok_or("missing first segment")?;
    // A short workload packs into one page, so derive a real cursor with
    // limit=1 instead of assuming the first full page had a successor.
    let first_cursor = match first_cursor {
        Some(cursor) => Some(cursor),
        None => database
            .list_segments(&document_id, None, 1, Some(revision))?
            .next_cursor,
    };
    let first_cursor = first_cursor.ok_or("missing first cursor")?;
    let updated = Time::try_from("2026-12-04T00:00:02.000Z")
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let replaced = database.replace_segment_source(
        &document_id,
        &first_id,
        revision,
        1,
        "replacement".to_owned(),
        updated,
    )?;
    match database.list_segments(
        &document_id,
        Some(first_cursor),
        PAGE_LIMIT,
        Some(replaced.document_revision),
    ) {
        Err(StoreError::CursorStale) => {}
        other => return Err(format!("stale cursor was accepted: {other:?}").into()),
    }

    println!(
        "pagination: {segment_count} segments, document revision {revision} -> {}, {pages} pages, \
         max page {max_page_bytes} bytes, {text_refs} text refs, {range_chunks} range chunks, \
         stale cursor rejected",
        replaced.document_revision
    );
    Ok(())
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

fn document(document_id: &Id) -> Document {
    Document {
        id: document_id.clone(),
        kind: DocumentKind::Text,
        title: label("pagination driver"),
        source_lang: lang("ja"),
        target_lang: lang("zh-Hans"),
        source_ref: SourceRef::Web(WebSourceRef {
            kind: SourceWebTag::Web,
            canonical_url: "https://example.com/driver".to_owned(),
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
        origin_key: label(&format!("driver-locator-{ordinal}")),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_segment_override_or_falls_back_to_the_default() {
        assert_eq!(parse_segments(&[]).expect("default"), SEGMENT_COUNT);
        assert_eq!(
            parse_segments(&["--segments".to_owned(), "250".to_owned()]).expect("override"),
            250
        );
    }

    #[test]
    fn rejects_unknown_missing_zero_and_duplicate_arguments() {
        let unknown = ["--limit".to_owned(), "5".to_owned()];
        assert!(parse_segments(&unknown).is_err());

        let missing = ["--segments".to_owned()];
        assert!(parse_segments(&missing).is_err());

        let zero = ["--segments".to_owned(), "0".to_owned()];
        assert!(parse_segments(&zero).is_err());

        let duplicate = [
            "--segments".to_owned(),
            "2".to_owned(),
            "--segments".to_owned(),
            "3".to_owned(),
        ];
        assert!(parse_segments(&duplicate).is_err());
    }
}
