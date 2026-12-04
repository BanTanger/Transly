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

/// The reviewed template bytes for `id`, `None` when the id is unknown.
pub fn bytes(id: &str) -> Option<&'static [u8]> {
    BUNDLED
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, bytes)| *bytes)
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
