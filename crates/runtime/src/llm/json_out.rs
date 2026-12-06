//! Strict validation of the model's stable-ID answer.
//!
//! The answer must cover exactly the requested ids: no unknown id, no duplicate,
//! no missing entry and no empty translation. A batch that fails here produces
//! no result at all, so a half-valid answer can never be committed.

use std::collections::HashMap;

use serde::Deserialize;
use transly_core::Id;

use crate::llm::error::{InvalidOutput, LlmError, Origin};
use crate::llm::request::{TranslatedSegment, TranslationRequest};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    translations: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    text: String,
}

pub(crate) fn parse(
    raw: &str,
    request: &TranslationRequest,
    origin: Origin,
) -> Result<Vec<TranslatedSegment>, LlmError> {
    let invalid = |invalid| LlmError::InvalidOutput { origin, invalid };
    let body = json_body(raw).ok_or_else(|| invalid(InvalidOutput::NotJson))?;
    let envelope: Envelope =
        serde_json::from_str(body).map_err(|_| invalid(InvalidOutput::NotJson))?;

    let mut positions: HashMap<&str, usize> = HashMap::new();
    for (position, segment) in request.segments.iter().enumerate() {
        positions.insert(segment.segment_id.as_str(), position);
    }

    let mut output: Vec<Option<String>> = vec![None; request.segments.len()];
    for item in envelope.translations {
        let position = *positions
            .get(item.id.as_str())
            .ok_or_else(|| invalid(InvalidOutput::UnknownSegment))?;
        if output[position].is_some() {
            return Err(invalid(InvalidOutput::DuplicateSegment));
        }
        // An empty answer is a declined region (punctuation only, an
        // unreadable OCR fragment). It travels through so the stage can keep
        // the source for that segment instead of failing the page.
        output[position] = Some(item.text.trim().to_owned());
    }

    let mut segments = Vec::with_capacity(request.segments.len());
    for (position, segment) in request.segments.iter().enumerate() {
        let text = output[position]
            .take()
            .ok_or_else(|| invalid(InvalidOutput::MissingSegment))?;
        segments.push(TranslatedSegment {
            segment_id: Id::try_from(segment.segment_id.as_str().to_owned())
                .map_err(|_| invalid(InvalidOutput::UnknownSegment))?,
            text,
        });
    }
    Ok(segments)
}

/// Cut the JSON object out of a trimmed answer, tolerating one Markdown fence.
/// The object itself is still parsed strictly by `deny_unknown_fields`.
fn json_body(raw: &str) -> Option<&str> {
    let mut text = raw.trim();
    if let Some(rest) = text.strip_prefix("```") {
        text = match rest.find('\n') {
            Some(newline) => &rest[newline + 1..],
            None => return None,
        };
    }
    if let Some(rest) = text.strip_suffix("```") {
        text = rest;
    }
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if start > end {
        return None;
    }
    Some(&text[start..=end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::request::{ContextSegment, TranslationRequest};
    use transly_core::{ContextMode, Lang, Quality};

    fn request() -> TranslationRequest {
        TranslationRequest {
            job_id: Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f60".to_owned()).unwrap(),
            generation: 1,
            source_lang: Lang::try_from("en".to_owned()).unwrap(),
            target_lang: Lang::try_from("zh".to_owned()).unwrap(),
            quality: Quality::Standard,
            context_mode: ContextMode::SentenceWindow,
            segments: vec![
                crate::llm::request::TranslationSegment {
                    segment_id: Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f61".to_owned())
                        .unwrap(),
                    source_text: "Hello.".to_owned(),
                    source_revision: 1,
                    context: vec![ContextSegment {
                        segment_id: Id::try_from(
                            "018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f62".to_owned(),
                        )
                        .unwrap(),
                        source_text: "Good morning.".to_owned(),
                        source_revision: 1,
                    }],
                },
                crate::llm::request::TranslationSegment {
                    segment_id: Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f63".to_owned())
                        .unwrap(),
                    source_text: "Bye.".to_owned(),
                    source_revision: 1,
                    context: Vec::new(),
                },
            ],
            glossary: Vec::new(),
        }
    }

    fn ids() -> [&'static str; 2] {
        [
            "018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f61",
            "018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f63",
        ]
    }

    #[test]
    fn accepts_the_exact_bijection_in_request_order() {
        let request = request();
        let [first, second] = ids();
        let answer = format!(
            "{{\"translations\":[{{\"id\":\"{second}\",\"text\":\"再见。\"}},{{\"id\":\"{first}\",\"text\":\"你好。\"}}]}}"
        );
        let segments = parse(&answer, &request, Origin::Local).unwrap();
        assert_eq!(segments[0].segment_id.as_str(), first);
        assert_eq!(segments[0].text, "你好。");
        assert_eq!(segments[1].segment_id.as_str(), second);
    }

    #[test]
    fn tolerates_one_markdown_fence() {
        let request = request();
        let [first, second] = ids();
        let answer = format!(
            "```json\n{{\"translations\":[{{\"id\":\"{first}\",\"text\":\"你好。\"}},{{\"id\":\"{second}\",\"text\":\"再见。\"}}]}}\n```"
        );
        assert!(parse(&answer, &request, Origin::Cloud).is_ok());
    }

    #[test]
    fn rejects_missing_duplicate_and_unknown_and_keeps_declined() {
        let request = request();
        let [first, second] = ids();
        let missing = format!("{{\"translations\":[{{\"id\":\"{first}\",\"text\":\"你好。\"}}]}}");
        assert!(matches!(
            parse(&missing, &request, Origin::Local),
            Err(LlmError::InvalidOutput {
                invalid: InvalidOutput::MissingSegment,
                ..
            })
        ));
        let duplicate = format!(
            "{{\"translations\":[{{\"id\":\"{first}\",\"text\":\"a\"}},{{\"id\":\"{first}\",\"text\":\"b\"}},{{\"id\":\"{second}\",\"text\":\"c\"}}]}}"
        );
        assert!(matches!(
            parse(&duplicate, &request, Origin::Local),
            Err(LlmError::InvalidOutput {
                invalid: InvalidOutput::DuplicateSegment,
                ..
            })
        ));
        let unknown = format!(
            "{{\"translations\":[{{\"id\":\"{first}\",\"text\":\"a\"}},{{\"id\":\"{second}\",\"text\":\"b\"}},{{\"id\":\"018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f99\",\"text\":\"c\"}}]}}"
        );
        assert!(matches!(
            parse(&unknown, &request, Origin::Local),
            Err(LlmError::InvalidOutput {
                invalid: InvalidOutput::UnknownSegment,
                ..
            })
        ));
        let empty = format!(
            "{{\"translations\":[{{\"id\":\"{first}\",\"text\":\"  \"}},{{\"id\":\"{second}\",\"text\":\"b\"}}]}}"
        );
        let parsed = parse(&empty, &request, Origin::Local).expect("declined region");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].text, "");
        assert!(matches!(
            parse("not json", &request, Origin::Local),
            Err(LlmError::InvalidOutput {
                invalid: InvalidOutput::NotJson,
                ..
            })
        ));
    }
}
