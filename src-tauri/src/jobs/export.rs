//! Export identity and atomic `DocumentExport` file naming.
//!
//! Export Asset identity is deterministic for one `(document, revision, format,
//! rerun_nonce)`. That makes an explicit export idempotent, gives the export
//! resume test a stable path to fault, and keeps the layout from
//! `docs/design/15-data-model.md` §2.4: `assets/{asset_id}/{file_name}`.
//! `rerun_nonce` is the only way to force a second distinct export of the same
//! revision.

use transly_core::{Id, OutputFormat};
use transly_store::Assets;

use crate::jobs::util::deterministic_id;

pub fn export_file_name(output_format: OutputFormat) -> &'static str {
    match output_format {
        OutputFormat::Json => "document.json",
        OutputFormat::None => "document.bin",
        OutputFormat::Srt => "document.srt",
        OutputFormat::Ass => "document.ass",
        OutputFormat::Vtt => "document.vtt",
        OutputFormat::Png => "document.png",
        OutputFormat::Webp => "document.webp",
        OutputFormat::Pdf => "document.pdf",
    }
}

/// Deterministic export Asset id. `OutputFormat::None` still has an id so a
/// resumed export job can key its checkpoint; it creates no file.
pub fn export_asset_id(
    document_id: &Id,
    document_revision: u32,
    output_format: OutputFormat,
    rerun_nonce: Option<&str>,
) -> Id {
    deterministic_id(
        "transly.export.v1",
        &[
            document_id.as_str(),
            &document_revision.to_string(),
            output_format.as_str(),
            rerun_nonce.unwrap_or(""),
        ],
    )
}

/// Data-root relative path for the export file.
pub fn export_relative_path(
    document_id: &Id,
    document_revision: u32,
    output_format: OutputFormat,
    rerun_nonce: Option<&str>,
) -> String {
    let asset_id = export_asset_id(document_id, document_revision, output_format, rerun_nonce);
    Assets::asset_relative_path(&asset_id, export_file_name(output_format))
        .expect("export file name is a single component")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(seed: u8) -> Id {
        Id::try_from(format!(
            "018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f{seed:02x}"
        ))
        .unwrap()
    }

    #[test]
    fn the_same_revision_and_format_are_stable_and_the_nonce_is_not() {
        let document = id(0);
        let first = export_asset_id(&document, 3, OutputFormat::Json, None);
        assert_eq!(first, export_asset_id(&document, 3, OutputFormat::Json, None));
        assert_ne!(
            first,
            export_asset_id(&document, 3, OutputFormat::Json, Some("rerun"))
        );
        assert_ne!(first, export_asset_id(&document, 4, OutputFormat::Json, None));
        assert!(export_relative_path(&document, 3, OutputFormat::Json, None)
            .ends_with("/document.json"));
    }
}
