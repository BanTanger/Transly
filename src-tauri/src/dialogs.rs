//! Native source picker for the launcher modes.
//!
//! The WebView cannot turn a `<input type=file>` into an absolute path, so the
//! six-mode launcher asks Rust for one file at a time. The picker is the only
//! producer of these paths; the create commands re-validate type and size
//! before an Asset row exists, so a tampered path is still refused.

use tauri_plugin_dialog::DialogExt;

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
