use transly_core::*;
use uuid::Uuid;

fn id() -> Id { Id::try_from(Uuid::now_v7().to_string()).unwrap() }
fn lang(s: &str) -> Lang { Lang::try_from(s).unwrap() }
fn label(s: &str) -> Label { Label::try_from(s).unwrap() }
fn digest() -> Digest { Digest::of_hex(&"01".repeat(32)).unwrap() }
fn time() -> Time { Time::try_from("2026-12-04T00:00:00.000Z").unwrap() }

pub fn document(target: &str) -> Document {
    Document {
        id: id(), kind: DocumentKind::Web, title: label("verification"),
        source_lang: lang("ja"), target_lang: lang(target),
        source_ref: SourceRef::Web(WebSourceRef {
            kind: SourceWebTag::Web, canonical_url: "https://example.com/verification".into(),
        }),
        source_fingerprint: digest(), revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false, blocked_count: 0, keyword_rules_version: label("1"),
        },
        metadata: DocumentMetadata {
            author: None, published_at: None, site_name: None, description: None,
            page_count: None, reading_direction: ReadingDirection::Ltr,
            extractor_version: label("verification"), pipeline_schema_version: 1,
        },
        created_at: time(), updated_at: time(),
    }
}

pub fn segment(document: &Document) -> Segment {
    Segment {
        id: id(), document_id: document.id.clone(), ordinal: 0,
        kind: SegmentKind::Sentence, source_text: "source".into(), source_lang: lang("ja"),
        source_revision: 1, origin_key: label("verification"), translatable: true,
        flags: SegmentFlags {
            keyword_blocked: false, matched_rule_ids: vec![],
            keyword_rules_version: label("1"), needs_review: false,
        },
        created_at: time(), updated_at: time(),
    }
}

pub fn translation(segment: &Segment, target: &str, version: u32, selected: bool) -> Translation {
    Translation {
        id: id(), segment_id: segment.id.clone(), target_lang: lang(target), version,
        text: "translation".into(), origin: TranslationOrigin::User, quality: Quality::Standard,
        provider_profile_id: None, provider_profile_revision: None, job_id: None,
        source_revision: 1, input_fingerprint: digest(), execution_fingerprint: digest(),
        glossary_fingerprint: digest(),
        context: TranslationContext {
            mode: ContextMode::SentenceWindow, segment_ids: vec![], source_revisions: vec![],
            context_hash: digest(), prompt_template_version: label("1"),
        },
        provenance: TranslationProvenance {
            model_label: label("manual"), model_sha256: None, runtime_version: None,
            model_files: vec![], template_hash: None, requested_execution_fingerprint: digest(),
            parameters: TranslationParameters {
                temperature: 0.2, top_p: None, top_k: None, thinking: false, effort: EffortLevel::None,
            },
            usage: TranslationUsage { input_tokens: None, output_tokens: None },
            provider_kind: ProvenanceKind::User, source_text_hash: digest(),
        },
        qa: TranslationQa { back_translation: None, flags: vec![], reviewed: false },
        is_selected: selected, created_at: time(),
    }
}
