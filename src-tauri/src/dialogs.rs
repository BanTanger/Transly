//! Native source picker for the launcher modes.
//!
//! The WebView cannot turn a `<input type=file>` into an absolute path, so the
//! six-mode launcher asks Rust for one file at a time. The picker is the only
//! producer of these paths; the create commands re-validate type and size
//! before an Asset row exists, so a tampered path is still refused.

use serde::Serialize;
use tauri_plugin_dialog::DialogExt;

use transly_core::{Id, OutputFormat};

use crate::file_grants::NativeFileGrants;
use crate::ui_dispatch::UiHost;

/// What the native save step did. The absolute path never crosses back into the
/// WebView; the dialog itself already showed the user where the file went.
#[derive(Debug, Serialize)]
pub struct SaveExportResult {
    /// `saved`, `cancelled` or `missing` (the export has not been produced yet).
    pub status: &'static str,
    pub file_name: Option<String>,
}

/// File filters per launcher mode. Unknown modes get no filter and no picker.
fn filters(kind: &str) -> Option<(&'static str, &'static [&'static str])> {
    match kind {
        "subtitle" => Some(("字幕文件", &["srt"])),
        "video" => Some(("视频文件", &["mp4", "mkv", "mov", "webm", "avi", "m4v"])),
        "audio" => Some(("音频文件", &["mp3", "m4a", "wav", "flac", "aac", "ogg", "opus"])),
        "image" => Some((
            "图片文件",
            &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "heic", "heif"],
        )),
        "pdf" => Some(("PDF 文件", &["pdf"])),
        _ => None,
    }
}

/// Open the native picker and return the chosen path, or `null` on cancel.
///
/// Runs on a blocking worker because the platform dialog is synchronous and
/// must not block the async command runtime.
#[tauri::command]
pub async fn desktop_pick_source(app: tauri::AppHandle, kind: String) -> Option<String> {
    let (label, extensions) = filters(&kind)?;
    tauri::async_runtime::spawn_blocking(move || {
        let extensions: Vec<&str> = extensions.to_vec();
        app.dialog()
            .file()
            .add_filter(label, &extensions)
            .blocking_pick_file()
            .and_then(|path| path.into_path().ok())
            .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// Parse the only formats a document export can write today.
fn export_format(value: &str) -> Option<OutputFormat> {
    match value {
        "json" => Some(OutputFormat::Json),
        "srt" => Some(OutputFormat::Srt),
        "ass" => Some(OutputFormat::Ass),
        "vtt" => Some(OutputFormat::Vtt),
        _ => None,
    }
}

/// Save one already-produced document export through the native save dialog.
///
/// The WebView calls `export_document` first and this command once the Job is
/// terminal. The bytes come from the canonical export Asset of the document's
/// current revision, so the caller cannot name a path or a different file.
#[tauri::command]
pub async fn desktop_save_export(
    app: tauri::AppHandle,
    ui: tauri::State<'_, UiHost>,
    document_id: String,
    output_format: String,
) -> Result<SaveExportResult, String> {
    let format = export_format(&output_format).ok_or_else(|| "INVALID_ARGUMENT".to_owned())?;
    let document = Id::try_from(document_id.clone()).map_err(|_| "INVALID_ARGUMENT".to_owned())?;
    let Some((suggested, bytes)) = ui.export_file(&document, format) else {
        return Ok(SaveExportResult {
            status: "missing",
            file_name: None,
        });
    };
    let result = tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_file_name(&suggested)
            .blocking_save_file();
        let Some(picked) = picked else {
            return Ok::<SaveExportResult, String>(SaveExportResult {
                status: "cancelled",
                file_name: None,
            });
        };
        let path = picked
            .into_path()
            .map_err(|_| "INVALID_ARGUMENT".to_owned())?;
        let parent = path
            .parent()
            .ok_or_else(|| "INVALID_ARGUMENT".to_owned())?;
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| "INVALID_ARGUMENT".to_owned())?
            .to_owned();
        let grants = NativeFileGrants::new();
        let scope = document.clone();
        let grant = grants
            .grant_export_directory(&scope, parent)
            .map_err(|error| format!("export grant: {error:?}"))?;
        let written = grants
            .write_export(&scope, &grant, &name, &bytes)
            .map_err(|error| format!("export write: {error:?}"));
        grants.revoke_job(&scope);
        let file = written?;
        Ok(SaveExportResult {
            status: "saved",
            file_name: Some(file.file_name),
        })
    })
    .await
    .map_err(|_| "INTERNAL_ERROR".to_owned())??;
    Ok(result)
}
