//! Reviewed chat templates, compiled into the binary.
//!
//! A translate manifest's `chat_template.sha256` is only evidence when it can
//! be compared with bytes we reviewed. `bundled` ships these bytes to the
//! engine; `embedded_verified` claims the model file carries the same template.
//! Both modes are checked against the bytes below, so editing a manifest hash
//! to 64 zeroes, or naming an unknown template id, fails validation instead of
//! admitting an arbitrary prompt.
//!
//! Adding a template is a code change on purpose: these bytes are the prompt
//! contract, and `catalog/templates/<template_id>.jinja` is the reviewed source.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use sha2::{Digest as _, Sha256};

use super::model::Digest;

const BUNDLED: &[(&str, &[u8])] = &[
    (
        "hunyuan-mt-chatml",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../catalog/templates/hunyuan-mt-chatml.jinja"
        )),
    ),
    (
        "qwen3-chatml",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../catalog/templates/qwen3-chatml.jinja"
        )),
    ),
];

/// The reviewed template bytes for `id` with canonical LF line endings, `None`
/// when the id is unknown.
///
/// `catalog/models.json` pins the digest of the reviewed LF bytes, so a Windows
/// working tree checked out with `core.autocrlf` must not change what is hashed
/// or shipped (release 0.1.8 embedded CRLF bytes, failed its own template
/// digest check on Windows only, and left the whole catalog unloadable).
pub fn bytes(id: &str) -> Option<&'static [u8]> {
    static CANONICAL: OnceLock<BTreeMap<&'static str, Vec<u8>>> = OnceLock::new();
    let table = CANONICAL.get_or_init(|| {
        BUNDLED
            .iter()
            .map(|(id, raw)| (*id, canonical(raw)))
            .collect()
    });
    table.get(id).map(|bytes| bytes.as_slice())
}

/// Replace every `\r\n` with `\n`. The reviewed source is LF; the review
/// digest is taken over that form on every platform.
fn canonical(raw: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut previous = 0u8;
    for &byte in raw {
        if byte == b'\n' && previous == b'\r' {
            bytes.pop();
        }
        bytes.push(byte);
        previous = byte;
    }
    bytes
}

/// `sha256:<hex>` of the reviewed bytes for `id`.
pub fn digest(id: &str) -> Option<Digest> {
    let bytes = bytes(id)?;
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).ok()
}

/// Ids of every reviewed template, for diagnostics and tests.
pub fn ids() -> impl Iterator<Item = &'static str> {
    BUNDLED.iter().map(|(id, _)| *id)
}
