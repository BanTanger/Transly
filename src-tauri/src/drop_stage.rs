//! Stage a dragged or pasted image as a temp file under the app cache.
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

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use tauri::{AppHandle, Manager};

use crate::jobs::text::{sniff_image_extension, MAX_IMAGE_BYTES};

#[cfg(target_os = "macos")]
pub(crate) use crate::jobs::text::IMAGE_EXTENSIONS;
#[cfg(not(target_os = "macos"))]
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "avif",
];

/// How long a staged drop survives after the Job copied it.
const STAGED_TTL: Duration = Duration::from_secs(120);
/// Anything older than this is a leftover from a run that quit mid-drop.
const STALE_AFTER: Duration = Duration::from_secs(600);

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

pub(crate) fn named_image_extension(name: &str) -> Option<&'static str> {
    let extension = name.rsplit_once('.')?.1.trim().to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .copied()
        .find(|candidate| *candidate == extension.as_str())
}

/// Write one dropped image into the app's drop directory.
///
/// The staged extension is sniffed from the bytes, never the drag's name: a
/// browser promises a dragged picture as `.png` even when the bytes are AVIF.
/// `None` when the bytes are too large for the image Job, when the bytes are
/// not a decodable image, when the cache directory is unavailable, or when the
/// file cannot be written. The caller answers the drop as unreadable in that
/// case.
pub(crate) fn stage<R: tauri::Runtime>(
    app: &AppHandle<R>,
    stem: Option<String>,
    bytes: &[u8],
) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?.join("drops");
    stage_at(&dir, stem, bytes, MAX_IMAGE_BYTES)
}

/// Write one dropped image into `dir` and return its staged path.
pub(crate) fn stage_at(
    dir: &std::path::Path,
    stem: Option<String>,
    bytes: &[u8],
    max_bytes: u64,
) -> Option<PathBuf> {
    let extension = sniff_image_extension(bytes)?;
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
    use super::{named_image_extension, safe_stem, stage_at};

    #[test]
    fn keeps_a_readable_stem_and_never_a_path() {
        assert_eq!(safe_stem("transly-page.png").as_deref(), Some("transly-page"));
        assert_eq!(safe_stem("/tmp/漫画 第1话.jpg").as_deref(), Some("漫画 第1话"));
        assert_eq!(safe_stem("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(safe_stem("   ").as_deref(), None);
    }

    #[test]
    fn stages_avif_bytes_under_avif_and_refuses_unknown_bytes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let avif = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1";
        let path = stage_at(dir.path(), Some("page".to_owned()), avif, 1024).expect("staged avif");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("page.avif")
        );
        assert_eq!(std::fs::read(&path).expect("staged bytes"), avif);
        assert!(
            stage_at(dir.path(), Some("html".to_owned()), b"<html>not an image</html>", 1024)
                .is_none()
        );
    }

    #[test]
    fn pasted_images_keep_their_bytes_in_distinct_unnamed_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let png = include_bytes!("../icons/icon.png");
        let paste = || stage_at(dir.path(), None, png, png.len() as u64).expect("stage paste");
        let first = paste();
        let second = paste();
        assert_ne!(first, second);
        assert_eq!(first.extension().unwrap(), "png");
        assert_eq!(std::fs::read(first).unwrap(), png.as_slice());
        assert!(stage_at(dir.path(), None, b"not an image", 1024).is_none());
    }

    #[test]
    fn a_drop_over_the_limit_is_not_staged() {
        let dir = tempfile::tempdir().expect("temp dir");
        let png = b"\x89PNG\r\n\x1a\n" as &[u8];
        assert!(stage_at(dir.path(), None, png, png.len() as u64 - 1).is_none());
    }

    #[test]
    fn a_drag_name_hints_the_image_extension_only() {
        assert_eq!(named_image_extension("photo.PNG"), Some("png"));
        assert_eq!(named_image_extension("page.avif"), Some("avif"));
        assert_eq!(named_image_extension("photo.HEIC").is_some(), cfg!(target_os = "macos"));
        assert_eq!(named_image_extension("photo.heif").is_some(), cfg!(target_os = "macos"));
        assert_eq!(named_image_extension("attach.pdf"), None);
        assert_eq!(named_image_extension("no-extension"), None);
    }
}
