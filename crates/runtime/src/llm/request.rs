//! The typed translation contract between the canonical Job and any LLM
//! provider.
//!
//! A request names every source segment by its stable canonical id and returns
//! exactly those ids, once each, in request order. Nothing here is a second
//! business configuration: quality, languages and glossary come from
//! `transly-core`, and the returned provenance records what actually ran.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use transly_core::{
    ContextMode, Digest, GlossaryTerm, Id, Lang, MatchMode, Protocol, ProvenanceKind, Quality,
    TranslationParameters, TranslationUsage,
};

use crate::llm::error::LlmError;

/// One neighbouring segment handed to the model as context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextSegment {
    pub segment_id: Id,
    pub source_text: String,
    pub source_revision: u32,
}

/// One segment to translate, with the context window the Job planned for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationSegment {
    pub segment_id: Id,
    pub source_text: String,
    pub source_revision: u32,
    /// Ordered neighbours, oldest first. Each one carries its own stable id so
    /// a resumed Job recomputes the same prompt.
    pub context: Vec<ContextSegment>,
}

/// A glossary entry reduced to the fields the prompt needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlossaryEntry {
    pub source: String,
    pub target: String,
    pub match_mode: MatchMode,
    pub case_sensitive: bool,
    pub note: String,
}

impl GlossaryEntry {
    pub fn from_term(term: &GlossaryTerm) -> Self {
        Self {
            source: term.source.clone(),
            target: term.target.clone(),
            match_mode: term.match_mode,
            case_sensitive: term.case_sensitive,
            note: term.note.clone(),
        }
    }
}

/// A bounded batch of segments translated in one turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationRequest {
    pub job_id: Id,
    pub generation: u32,
    pub source_lang: Lang,
    pub target_lang: Lang,
    pub quality: Quality,
    pub context_mode: ContextMode,
    pub segments: Vec<TranslationSegment>,
    pub glossary: Vec<GlossaryEntry>,
}

/// The largest batch one request may carry. The scheduler's queue unit is a
/// stage, not a Segment, but a single prompt still has to stay inside the ctx
/// budget from `16-model-manager.md` §6.
pub const MAX_SEGMENTS: usize = 256;
/// Upper bound for the source text of one segment.
pub const MAX_SEGMENT_BYTES: usize = 16 * 1024;
/// Upper bound for the concatenated source text of a batch.
pub const MAX_SOURCE_BYTES: usize = 256 * 1024;
/// Upper bound for context neighbours of one segment.
pub const MAX_CONTEXT_SEGMENTS: usize = 8;

impl TranslationRequest {
    /// Reject an unusable batch before any model call. Stable ids are checked
    /// here, not in the adapters, so both backends share one rule.
    pub fn check(&self) -> Result<(), LlmError> {
        if self.generation == 0 {
            return Err(LlmError::InvalidRequest("generation must be at least 1"));
        }
        if self.target_lang.is_unknown() {
            return Err(LlmError::InvalidRequest("target language is unknown"));
        }
        if self.segments.is_empty() {
            return Err(LlmError::InvalidRequest("no segments to translate"));
        }
        if self.segments.len() > MAX_SEGMENTS {
            return Err(LlmError::InvalidRequest("too many segments in one batch"));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut total = 0usize;
        for segment in &self.segments {
            if !seen.insert(segment.segment_id.as_str()) {
                return Err(LlmError::InvalidRequest("duplicate segment id"));
            }
            if segment.source_revision == 0 {
                return Err(LlmError::InvalidRequest("segment revision must be at least 1"));
            }
            if segment.source_text.trim().is_empty() {
                return Err(LlmError::InvalidRequest("segment source text is empty"));
            }
            if segment.source_text.len() > MAX_SEGMENT_BYTES {
                return Err(LlmError::InvalidRequest("segment source text is too long"));
            }
            total += segment.source_text.len();
            if segment.context.len() > MAX_CONTEXT_SEGMENTS {
                return Err(LlmError::InvalidRequest("too many context segments"));
            }
            let mut context_ids = std::collections::BTreeSet::new();
            for context in &segment.context {
                if !context_ids.insert(context.segment_id.as_str()) {
                    return Err(LlmError::InvalidRequest("duplicate context segment id"));
                }
                if context.source_revision == 0 || context.source_text.trim().is_empty() {
                    return Err(LlmError::InvalidRequest("invalid context segment"));
                }
            }
        }
        if total > MAX_SOURCE_BYTES {
            return Err(LlmError::InvalidRequest("batch source text is too long"));
        }
        for entry in &self.glossary {
            if entry.source.trim().is_empty() || entry.target.trim().is_empty() {
                return Err(LlmError::InvalidRequest("glossary entry is empty"));
            }
        }
        Ok(())
    }
}

/// One validated translation, keyed by the id the caller supplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslatedSegment {
    pub segment_id: Id,
    pub text: String,
}

/// Where a translation actually ran. Never carries a key or a URL path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    UnixSocket(PathBuf),
    Loopback(u16),
    /// Host only, no path or query.
    Remote(String),
}

/// What actually ran, not what was requested. The Job persists this into
/// `Translation.provenance`; a lowered model or a different endpoint cannot be
/// hidden behind the requested profile.
#[derive(Clone, Debug, PartialEq)]
pub struct ActualProvenance {
    pub provider_profile_id: Id,
    pub provider_profile_revision: u32,
    pub provider_kind: ProvenanceKind,
    pub protocol: Protocol,
    pub model_label: String,
    pub model_asset_id: Option<Id>,
    /// Local runtime build string reported by `/props`.
    pub runtime_version: Option<String>,
    pub endpoint: Endpoint,
    pub parameters: TranslationParameters,
    pub usage: TranslationUsage,
    pub prompt_template_version: String,
    pub prompt_template_sha256: Digest,
}

/// The validated answer: exactly the requested ids, in request order.
#[derive(Clone, Debug, PartialEq)]
pub struct TranslationBatch {
    pub segments: Vec<TranslatedSegment>,
    pub provenance: ActualProvenance,
}

impl TranslationBatch {
    /// The text of one requested segment, if the batch covers it.
    pub fn text_for(&self, segment_id: &Id) -> Option<&str> {
        self.segments
            .iter()
            .find(|segment| &segment.segment_id == segment_id)
            .map(|segment| segment.text.as_str())
    }
}

/// Cooperative cancellation for one request.
///
/// The cloud adapter abandons the stream as soon as the flag flips; the local
/// adapter drops the response and the caller's scheduler then stops the child.
/// A cancelled request returns [`LlmError::Cancelled`] and yields no partial
/// translations, so nothing half-written can be committed.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Receives streamed text while a translation is still running.
///
/// Deltas are advisory UI progress only. They are never a result: a request
/// either returns a validated [`TranslationBatch`] or an error, so an
/// interrupted stream cannot leave a committed partial.
pub trait TranslationObserver {
    fn delta(&mut self, _text: &str) {}
}

/// An observer that ignores progress, for callers that only want the result.
pub struct NoObserver;

impl TranslationObserver for NoObserver {}
