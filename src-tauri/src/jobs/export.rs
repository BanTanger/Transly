//! Export identity and atomic `DocumentExport` file naming.
//!
//! Export Asset identity is deterministic for one `(document, revision, format,
//! rerun_nonce)`. That makes an explicit export idempotent, gives the export
//! resume test a stable path to fault, and keeps the layout from
//! `docs/design/15-data-model.md` §2.4: `assets/{asset_id}/{file_name}`.
//! `rerun_nonce` is the only way to force a second distinct export of the same
//! revision.

use transly_core::{DocumentExport, Id, OutputFormat};
use transly_store::Assets;

use crate::jobs::util::deterministic_id;

/// A document that cannot be rendered in the requested format.
///
/// This is a caller-visible refusal, never an empty or mislabeled file: a page
/// document asked for SRT, or a text document asked for PNG, must fail instead
/// of writing a plausible-looking artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportRenderError {
    /// The requested format has no renderer for this document kind.
    UnsupportedFormat,
    /// A subtitle-format export carries an item without a time range or text.
    InvalidItem,
}

impl ExportRenderError {
    pub const fn message_key(self) -> &'static str {
        match self {
            Self::UnsupportedFormat => "export.format_unavailable",
            Self::InvalidItem => "export.invalid_item",
        }
    }
}

/// Render the document export in the requested format.
///
/// JSON is the canonical `DocumentExport` shape. SRT/ASS/VTT are subtitle
/// formats and require every item to carry a time range; untranslated items
/// keep their source line (the document status reports the partial result).
/// Page formats (PNG/WebP/PDF) come from the image capability, not from here.
pub fn render_export(
    export: &DocumentExport,
    output_format: OutputFormat,
) -> Result<Vec<u8>, ExportRenderError> {
    match output_format {
        OutputFormat::Json => {
            serde_json::to_vec_pretty(export).map_err(|_| ExportRenderError::InvalidItem)
        }
        OutputFormat::Srt => render_srt(export),
        OutputFormat::Ass => render_ass(export),
        OutputFormat::Vtt => render_vtt(export),
        OutputFormat::Png | OutputFormat::Webp | OutputFormat::Pdf | OutputFormat::None => {
            Err(ExportRenderError::UnsupportedFormat)
        }
    }
}

struct CueLine {
    start_ms: u64,
    end_ms: u64,
    text: String,
}

/// One subtitle cue per source time range.
///
/// A subtitle cue can split into several sentences; the formats keep one cue,
/// so identical time ranges are joined in ordinal order instead of emitting
/// overlapping entries. Untranslated sentences keep their source text; the
/// document status reports the partial result.
fn cue_lines(export: &DocumentExport) -> Result<Vec<CueLine>, ExportRenderError> {
    let mut cues: Vec<CueLine> = Vec::with_capacity(export.items.len());
    for item in &export.items {
        let (Some(start_ms), Some(end_ms)) = (item.start_ms, item.end_ms) else {
            return Err(ExportRenderError::InvalidItem);
        };
        if start_ms >= end_ms {
            return Err(ExportRenderError::InvalidItem);
        }
        let text = item
            .target_text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(item.source_text.as_str());
        if text.trim().is_empty() {
            return Err(ExportRenderError::InvalidItem);
        }
        match cues.last_mut() {
            Some(last) if last.start_ms == start_ms && last.end_ms == end_ms => {
                last.text.push('\n');
                last.text.push_str(&text.replace("\r\n", "\n"));
            }
            _ => cues.push(CueLine {
                start_ms,
                end_ms,
                text: text.replace("\r\n", "\n"),
            }),
        }
    }
    if cues.is_empty() {
        return Err(ExportRenderError::InvalidItem);
    }
    Ok(cues)
}

fn render_srt(export: &DocumentExport) -> Result<Vec<u8>, ExportRenderError> {
    let cues = cue_lines(export)?;
    let mut out = String::new();
    for (index, cue) in cues.iter().enumerate() {
        out.push_str(&(index + 1).to_string());
        out.push('\n');
        out.push_str(&format!("{} --> {}\n", srt_time(cue.start_ms), srt_time(cue.end_ms)));
        out.push_str(&cue.text.replace("\r\n", "\n"));
        out.push_str("\n\n");
    }
    Ok(out.into_bytes())
}

fn render_vtt(export: &DocumentExport) -> Result<Vec<u8>, ExportRenderError> {
    let cues = cue_lines(export)?;
    let mut out = String::from("WEBVTT\n\n");
    for cue in &cues {
        out.push_str(&format!("{} --> {}\n", vtt_time(cue.start_ms), vtt_time(cue.end_ms)));
        out.push_str(&cue.text.replace("\r\n", "\n"));
        out.push_str("\n\n");
    }
    Ok(out.into_bytes())
}

fn render_ass(export: &DocumentExport) -> Result<Vec<u8>, ExportRenderError> {
    let cues = cue_lines(export)?;
    let mut out = String::from(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\nWrapStyle: 0\n\n\
         [V4+ Styles]\n\
         Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,1,2,48,48,36,1\n\n\
         [Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    for cue in &cues {
        let text = cue
            .text
            .replace("\r\n", "\n")
            .replace('\\', "\\\\")
            .replace('{', "\\{")
            .replace('}', "\\}")
            .replace('\n', "\\N");
        out.push_str(&format!(
            "Dialogue: 0,{},{},Default,,0,0,0,,{}\n",
            ass_time(cue.start_ms),
            ass_time(cue.end_ms),
            text
        ));
    }
    Ok(out.into_bytes())
}

fn srt_time(milliseconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        milliseconds / 3_600_000,
        milliseconds / 60_000 % 60,
        milliseconds / 1_000 % 60,
        milliseconds % 1_000
    )
}

fn vtt_time(milliseconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        milliseconds / 3_600_000,
        milliseconds / 60_000 % 60,
        milliseconds / 1_000 % 60,
        milliseconds % 1_000
    )
}

fn ass_time(milliseconds: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        milliseconds / 3_600_000,
        milliseconds / 60_000 % 60,
        milliseconds / 1_000 % 60,
        milliseconds % 1_000 / 10
    )
}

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

/// Suggested file name for a native save dialog: the document title reduced to
/// one safe path component plus the format's extension.
///
/// Separate from `export_file_name` on purpose: the stored asset keeps a stable
/// neutral name, while the file the user saves carries the document title.
pub fn export_suggested_name(title: &str, output_format: OutputFormat) -> String {
    let mut stem: String = title
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(character, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                character
            }
        })
        .collect();
    stem = stem.trim_matches(['.', ' ']).to_owned();
    if stem.chars().count() > 80 {
        stem = stem.chars().take(80).collect();
        stem = stem.trim_matches(['.', ' ']).to_owned();
    }
    if stem.is_empty() {
        stem = "translated".to_owned();
    }
    let extension = match output_format {
        OutputFormat::Json => "json",
        OutputFormat::Srt => "srt",
        OutputFormat::Ass => "ass",
        OutputFormat::Vtt => "vtt",
        OutputFormat::Png => "png",
        OutputFormat::Webp => "webp",
        OutputFormat::Pdf => "pdf",
        OutputFormat::None => "bin",
    };
    format!("{stem}.{extension}")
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


    fn export_with(items: Vec<transly_core::DocumentExportItem>) -> DocumentExport {
        DocumentExport {
            schema_version: 1,
            kind: transly_core::ExportKindDocument::DocumentExport,
            document_id: id(1),
            source_lang: transly_core::Lang::try_from("ja").unwrap(),
            target_lang: transly_core::Lang::try_from("zh-Hans").unwrap(),
            quality: transly_core::Quality::Standard,
            title: transly_core::Label::try_from("sample").unwrap(),
            reading_direction: transly_core::ReadingDirection::Ltr,
            items,
        }
    }

    fn cue(ordinal: u32, start: u64, end: u64, text: Option<&str>) -> transly_core::DocumentExportItem {
        transly_core::DocumentExportItem {
            ordinal,
            kind: transly_core::DocumentKind::Subtitle,
            source_text: "原文".to_owned(),
            target_text: text.map(str::to_owned),
            start_ms: Some(start),
            end_ms: Some(end),
            source: Some(transly_core::SubtitleSource::Srt),
            keyword_blocked: false,
            stale: false,
            page: None,
            bbox: None,
        }
    }

    #[test]
    fn srt_export_uses_translation_and_cue_times() {
        let export = export_with(vec![cue(0, 1_200, 3_400, Some("译文")), cue(1, 3_400, 5_000, None)]);
        let bytes = render_export(&export, OutputFormat::Srt).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("1\n00:00:01,200 --> 00:00:03,400\n译文\n\n"));
        assert!(text.contains("2\n00:00:03,400 --> 00:00:05,000\n原文"));
    }

    #[test]
    fn vtt_and_ass_keep_the_same_cues() {
        let export = export_with(vec![cue(0, 1_200, 3_400, Some("译文"))]);
        let vtt = String::from_utf8(render_export(&export, OutputFormat::Vtt).unwrap()).unwrap();
        assert!(vtt.starts_with("WEBVTT\n\n00:00:01.200 --> 00:00:03.400\n译文"));
        let ass = String::from_utf8(render_export(&export, OutputFormat::Ass).unwrap()).unwrap();
        assert!(ass.contains("Dialogue: 0,0:00:01.20,0:00:03.40,Default,,0,0,0,,译文"));
    }

    #[test]
    fn a_text_document_cannot_pose_as_a_subtitle_file() {
        let mut item = cue(0, 0, 0, Some("译文"));
        item.start_ms = None;
        item.end_ms = None;
        let export = export_with(vec![item]);
        assert_eq!(
            render_export(&export, OutputFormat::Srt),
            Err(ExportRenderError::InvalidItem)
        );
        assert_eq!(
            render_export(&export, OutputFormat::Png),
            Err(ExportRenderError::UnsupportedFormat)
        );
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
