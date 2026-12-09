//! Stage a dragged image as a temp file under the app cache.
//!
//! A browser starts an image drag as a promise: macOS publishes `public.png`
//! on the drag pasteboard, Windows publishes `CFSTR_FILECONTENTS`. Neither is a
//! file path, so the platform reader copies the bytes here and the launcher runs
//! the ordinary image Job on the staged path. The Job copies the file into the
//! Asset store when it is created, so a staging file only has to outlive the
//! create call.
//!
//! The file is deleted two minutes later, and the next stage sweeps whatever a
//! quit left behind.

#![cfg(any(target_os = "macos", windows))]

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use tauri::{AppHandle, Manager};

use crate::jobs::text::MAX_IMAGE_BYTES;

/// How long a staged drop survives after the Job copied it.
const STAGED_TTL: Duration = Duration::from_secs(120);
/// Anything older than this is a leftover from a run that quit mid-drop.
const STALE_AFTER: Duration = Duration::from_secs(600);
/// The image extensions the image Job accepts, in the order a drag may name
/// them. A staged drop keeps the named extension so the Job's own check agrees;
/// the default is PNG, the format a browser encodes a dragged picture as.
const IMAGE_EXTENSIONS: [&str; 9] = ["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "heic"];

/// A filename-safe stem, never a path. Empty when the name has no usable text.
pub(crate) fn safe_stem(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next()?.trim();
    let stem = base.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(base);
    let cleaned: String = stem
        .chars()
        .filter(|character| character.is_alphanumeric() || matches!(character, '-' | '_' | ' '))
        .take(80)
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

/// A name the image Job accepts, as the extension it ends with.
///
/// The name is untrusted: a source app can put a path, a separator or an
/// arbitrary extension in it. Only an extension the image Job accepts counts,
/// so a staged file can never become a non-image the Job would then mis-read.
pub(crate) fn image_extension(name: &str) -> Option<&'static str> {
    let extension = name.rsplit_once('.')?.1.trim().to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .into_iter()
        .find(|candidate| *candidate == extension.as_str())
}

/// The extension to stage under. A promise the source left unnamed is a picture
/// a browser encoded as PNG, so it keeps the PNG extension.
pub(crate) fn stage_extension(name: Option<&str>) -> &'static str {
    name.and_then(image_extension).unwrap_or("png")
}

/// Write one dropped image into the app's drop directory.
///
/// `None` when the bytes are too large for the image Job, when the cache
/// directory is unavailable, or when the file cannot be written. The caller
/// answers the drop as unreadable in that case.
pub(crate) fn stage<R: tauri::Runtime>(
    app: &AppHandle<R>,
    stem: Option<String>,
    extension: &'static str,
    bytes: &[u8],
) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join("drops");
    stage_at(&dir, stem, extension, bytes, MAX_IMAGE_BYTES)
}

/// Write one dropped image into `dir` and return its staged path.
pub(crate) fn stage_at(
    dir: &std::path::Path,
    stem: Option<String>,
    extension: &'static str,
    bytes: &[u8],
    max_bytes: u64,
) -> Option<PathBuf> {
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    sweep(dir);
    let stem = stem.unwrap_or_else(|| format!("drop-{}", uuid::Uuid::now_v7()));
    let path = dir.join(format!("{stem}.{extension}"));
    let mut file = std::fs::File::create(&path).ok()?;
    if file.write_all(bytes).is_err() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    drop(file);
    let cleanup = path.clone();
    std::thread::spawn(move || {
        std::thread::sleep(STAGED_TTL);
        let _ = std::fs::remove_file(cleanup);
    });
    Some(path)
}

/// Remove anything a previous run staged and never got to delete.
fn sweep(dir: &std::path::Path) {
    let stale_before = SystemTime::now()
        .checked_sub(STALE_AFTER)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map(|modified| modified < stale_before)
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{image_extension, safe_stem, stage_extension};

    #[test]
    fn keeps_a_readable_stem_and_never_a_path() {
        assert_eq!(safe_stem("transly-page.png").as_deref(), Some("transly-page"));
        assert_eq!(safe_stem("/tmp/漫画 第1话.jpg").as_deref(), Some("漫画 第1话"));
        assert_eq!(safe_stem("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(safe_stem("   ").as_deref(), None);
    }

    #[test]
    fn stages_only_an_extension_the_image_job_accepts() {
        assert_eq!(stage_extension(Some("photo.JPG")), "jpg");
        assert_eq!(stage_extension(Some("漫画.png")), "png");
        assert_eq!(stage_extension(Some("payload.exe")), "png");
        assert_eq!(stage_extension(Some("../evil")), "png");
        assert_eq!(stage_extension(None), "png");
    }

    #[test]
    fn a_named_drag_is_a_picture_only_when_the_job_accepts_the_type() {
        assert_eq!(image_extension("photo.PNG"), Some("png"));
        assert_eq!(image_extension("page.jpeg"), Some("jpeg"));
        assert_eq!(image_extension("attach.pdf"), None);
        assert_eq!(image_extension("no-extension"), None);
    }
}
