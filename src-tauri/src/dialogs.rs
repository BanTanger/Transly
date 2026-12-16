//! Native file dialogs and explicit image paste for the launcher.
//!
//! The WebView sends pasted image bytes, not a path. Rust stages them in the
//! same cache as drops. Job creation checks the selected or staged file's
//! contents and size before creating an Asset.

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
        "image" => Some(("图片文件", crate::drop_stage::IMAGE_EXTENSIONS)),
        "pdf" => Some(("PDF 文件", &["pdf"])),
        _ => None,
    }
}

/// Stage image bytes received directly from the launcher's explicit paste event.
#[tauri::command]
pub async fn desktop_stage_pasted_image(
    app: tauri::AppHandle,
    bytes: Vec<u8>,
) -> Result<String, String> {
    crate::drop_stage::stage(&app, None, &bytes)
        .map(|path| path.to_string_lossy().into_owned())
        .ok_or_else(|| "UNSUPPORTED_OR_OVERSIZED_IMAGE".to_owned())
}

#[derive(Serialize)]
pub struct ModelRootGrant {
    scope_id: Id,
    handle: String,
}

#[tauri::command]
pub async fn desktop_pick_model_root(
    app: tauri::AppHandle,
    state: tauri::State<'_, UiHost>,
) -> Result<Option<ModelRootGrant>, String> {
    let selected = tauri::async_runtime::spawn_blocking(move || {
        app.dialog().file().set_title("选择新的模型目录").blocking_pick_folder()
    })
    .await
    .map_err(|_| "无法打开目录选择器".to_owned())?;
    let Some(selected) = selected else { return Ok(None) };
    let path = selected.into_path().map_err(|_| "请选择本地目录".to_owned())?;
    let (scope_id, handle) = state.grant_model_root(&path)
        .ok_or_else(|| "无法访问该模型目录，请选择其他目录".to_owned())?;
    Ok(Some(ModelRootGrant { scope_id, handle }))
}

/// Open the native picker and return the chosen path, or `null` on cancel.
///
/// Runs on a blocking worker because the platform dialog is synchronous and
/// must not block the async command runtime.
#[tauri::command]
pub async fn desktop_pick_source(app: tauri::AppHandle, kind: String) -> Option<String> {
    let (label, extensions) = filters(&kind)?;
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = app.dialog().file();
        // NSOpenPanel merges all filters and treats `*` as a literal extension.
        // Leave it unrestricted so the image loader can sniff extensionless files.
        let dialog = match kind.as_str() {
            "image" if cfg!(target_os = "macos") => dialog,
            "image" => dialog.add_filter(label, extensions).add_filter("所有文件", &["*"]),
            _ => dialog.add_filter(label, extensions),
        };
        dialog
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

#[cfg(test)]
mod tests {
    use super::filters;

    #[test]
    fn image_picker_includes_avif() {
        let (_, extensions) = filters("image").expect("image filter");
        assert!(extensions.contains(&"avif"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn image_picker_does_not_offer_heic_without_a_converter() {
        let (_, extensions) = filters("image").expect("image filter");
        assert!(!extensions.contains(&"heic"));
        assert!(!extensions.contains(&"heif"));
    }

    #[test]
    fn image_picker_covers_formats_supported_by_the_host() {
        let (_, extensions) = filters("image").expect("image filter");
        for extension in crate::jobs::text::IMAGE_EXTENSIONS {
            if !cfg!(target_os = "macos") && matches!(*extension, "heic" | "heif") {
                continue;
            }
            assert!(extensions.contains(extension), "missing {extension}");
        }
    }
}
