//! The stable translation prompt.
//!
//! The model is asked for one JSON object keyed by the canonical segment ids.
//! The template is versioned and hashed so a stored provenance line can tell a
//! prompt change from a model change. Only data (languages, glossary, context,
//! segment text) varies; the instruction skeleton never does.

use sha2::{Digest as _, Sha256};
use transly_core::{ContextMode, Digest, Quality};

use crate::llm::request::{GlossaryEntry, TranslationRequest};

/// Bumped whenever the instruction text or the answer shape changes.
pub const TEMPLATE_VERSION: &str = "transly.translate.v1";

const SYSTEM_PROMPT: &str = "\
You are a professional translation engine.
Translate every source segment fully and return one JSON object, and nothing else:
{\"translations\":[{\"id\":\"<the id you were given>\",\"text\":\"<translation>\"}]}
Rules:
- one entry for every given segment id, no extra entries, no missing entries, never repeat an id
- copy each id byte for byte; never renumber, shorten or invent an id
- put only the translated text in \"text\"; no notes, alternatives, quotes around it or explanations
- translate the whole segment; keep numbers, markup and proper nouns unless a glossary entry says otherwise
- apply every glossary entry whose source term appears in the segment
- return no prose before or after the JSON object and no Markdown fences";

/// Describes the order and labels of the dynamic blocks below. The hash covers
/// this skeleton, so the rendered prompt shape is versioned even though the
/// values change per request.
const USER_SKELETON: &str = "\
from <source-language> to <target-language>
quality: <quality-rule>
glossary:
- <source> => <target> (<match-mode>, <case-rule>)[ note: <note>]
segments:
=== <segment-id> ===
context:
- <neighbouring-source-text>
source:
<source-text>
Return only the JSON object described above.";

pub(crate) struct Prompt {
    pub system: String,
    pub user: String,
}

pub(crate) fn build(request: &TranslationRequest) -> Prompt {
    render(request, true)
}

pub(crate) fn build_local(request: &TranslationRequest, model_alias: &str) -> Prompt {
    // Qwen3 can translate the neighbouring sentence under the current source id.
    let omit_neighbours = request.context_mode == ContextMode::SentenceWindow
        && model_alias.starts_with("qwen3-");
    render(request, !omit_neighbours)
}

fn render(request: &TranslationRequest, include_context: bool) -> Prompt {
    Prompt {
        system: SYSTEM_PROMPT.to_owned(),
        user: render_user(request, include_context),
    }
}

/// SHA-256 of the instruction skeleton, as a core digest.
pub fn template_sha256() -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(SYSTEM_PROMPT.as_bytes());
    hasher.update(b"\n");
    hasher.update(USER_SKELETON.as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    Digest::of_hex(&hex).expect("sha256 hex is a valid digest")
}

fn quality_rule(quality: Quality) -> &'static str {
    match quality {
        Quality::Fast => "fast: keep the meaning; brevity over polish",
        Quality::Standard => "standard: natural, accurate and readable",
        Quality::Refined => "refined: polished, publication quality; consistent terminology",
    }
}

fn render_user(request: &TranslationRequest, include_context: bool) -> String {
    let mut out = String::new();
    out.push_str("from ");
    out.push_str(request.source_lang.as_str());
    out.push_str(" to ");
    out.push_str(request.target_lang.as_str());
    out.push('\n');
    out.push_str("quality: ");
    out.push_str(quality_rule(request.quality));
    out.push('\n');

    out.push_str("glossary:\n");
    if request.glossary.is_empty() {
        out.push_str("(none)\n");
    } else {
        for entry in &request.glossary {
            render_glossary(&mut out, entry);
        }
    }

    out.push_str("segments:\n");
    for segment in &request.segments {
        out.push_str("=== ");
        out.push_str(segment.segment_id.as_str());
        out.push_str(" ===\n");
        if include_context && !segment.context.is_empty() {
            out.push_str("context:\n");
            for context in &segment.context {
                out.push_str("- ");
                push_clean(&mut out, &context.source_text);
                out.push('\n');
            }
        }
        out.push_str("source:\n");
        push_clean(&mut out, &segment.source_text);
        out.push('\n');
    }
    out.push_str("Return only the JSON object described above.");
    out
}

fn render_glossary(out: &mut String, entry: &GlossaryEntry) {
    out.push_str("- ");
    push_clean(out, &entry.source);
    out.push_str(" => ");
    push_clean(out, &entry.target);
    out.push_str(" (");
    out.push_str(match entry.match_mode {
        transly_core::MatchMode::Exact => "exact",
        transly_core::MatchMode::Word => "word",
        transly_core::MatchMode::Substring => "substring",
    });
    out.push_str(if entry.case_sensitive {
        ", case-sensitive"
    } else {
        ", case-insensitive"
    });
    out.push(')');
    if !entry.note.trim().is_empty() {
        out.push_str(" note: ");
        push_clean(out, &entry.note);
    }
    out.push('\n');
}

/// Normalise line endings and drop control characters so the same logical
/// input always renders the same prompt.
fn push_clean(out: &mut String, text: &str) {
    let mut previous_was_carriage_return = false;
    for character in text.chars() {
        match character {
            '\r' => {
                out.push('\n');
                previous_was_carriage_return = true;
            }
            '\n' => {
                if !previous_was_carriage_return {
                    out.push('\n');
                }
                previous_was_carriage_return = false;
            }
            other if other.is_control() && other != '\t' => {
                previous_was_carriage_return = false;
            }
            other => {
                out.push(other);
                previous_was_carriage_return = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_hash_is_stable_and_well_formed() {
        let first = template_sha256();
        let second = template_sha256();
        assert_eq!(first, second);
        assert!(first.to_string().starts_with("sha256:"));
    }

    #[test]
    fn quality_words_do_not_change_the_skeleton() {
        assert_ne!(quality_rule(Quality::Fast), quality_rule(Quality::Refined));
        assert!(SYSTEM_PROMPT.contains("translations"));
    }
}
