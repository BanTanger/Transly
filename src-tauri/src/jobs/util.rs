//! Small helpers shared by the job layer: ids, timestamps and canonical hashes.
//!
//! `canonical_json` is the convention from `docs/design/15-data-model.md` §2.6:
//! sorted keys, UTF-8, no whitespace, finite numbers. Every object is built as a
//! `BTreeMap` so serialization order is the sorted order by construction.

use std::collections::BTreeMap;

use chrono::Utc;
use sha2::{Digest as _, Sha256};
use transly_core::{Digest, Id, Label, Time};
use uuid::Uuid;

pub(crate) fn now() -> Time {
    Time::try_from(Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .expect("millisecond RFC3339 timestamp")
}

pub(crate) fn new_id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("uuid v7")
}

pub(crate) fn sha256(bytes: &[u8]) -> Digest {
    Digest::of_hex(&format!("{:x}", Sha256::digest(bytes))).expect("sha256 hex")
}

pub(crate) fn sha256_str(value: &str) -> Digest {
    sha256(value.as_bytes())
}

/// A deterministic UUIDv7-shaped id derived from a namespace and parts. Used
/// only for identities that must be stable across a retried command (export
/// asset identity, derived retranslate request id), never for entity creation.
pub(crate) fn deterministic_id(namespace: &str, parts: &[&str]) -> Id {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    for part in parts {
        hasher.update(b"\0");
        hasher.update(part.as_bytes());
    }
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hasher.finalize()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let id = Uuid::from_bytes(bytes);
    Id::try_from(id.hyphenated().to_string()).expect("deterministic uuid v7 shape")
}

pub(crate) fn canonical_digest(value: &BTreeMap<String, serde_json::Value>) -> Digest {
    let bytes = serde_json::to_vec(value).expect("canonical JSON serializes");
    sha256(&bytes)
}

pub(crate) fn label(value: &str) -> Label {
    Label::try_from(value.to_owned()).expect("static label fits")
}

/// Wrap a dynamic locator into a bounded `origin_key`. A locator that would
/// exceed the label budget is replaced by its digest, which is still durable
/// and unique per document because the locator itself is unique.
pub(crate) fn origin_key(extractor_version: &str, locator: &str) -> Label {
    let full = format!("{extractor_version}:{locator}");
    if full.len() <= 1024 {
        return Label::try_from(full).expect("bounded origin key");
    }
    let digest = sha256_str(locator);
    Label::try_from(format!("{extractor_version}:h:{digest}")).expect("hashed origin key")
}

/// One Unicode-scalar offset helper used when comparing segmenter ranges.
pub(crate) fn scalar_len(value: &str) -> usize {
    value.chars().count()
}
