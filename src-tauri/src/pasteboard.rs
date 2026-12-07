//! Read an image out of the macOS drag pasteboard.
//!
//! A browser starts an image drag as a *file promise*: the drag pasteboard
//! carries `public.png` / `public.tiff` data and a URL, but no file path. Wry
//! only forwards pasteboard file URLs, so its drop event arrives with an empty
//! `paths` list and the launcher used to reject the image as an unsupported
//! type. This module reads the promised image bytes while the drag operation is
//! still live, so the launcher can stage them as a normal image file and reuse
//! the image Job path.
//!
//! The monitor imports `image.pipeline`-style lazy data, so it never forces a
//! decode when no drag is active. Only the launcher calls it, from the webview
//! drag-drop event.

#![cfg(target_os = "macos")]
#![allow(unsafe_code)]

use objc2::AllocAnyThread;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardNameDrag,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardTypeURL,
};
use objc2_foundation::{NSDictionary, NSString};

/// PNG bytes for the image currently being dragged, if the pasteboard has one.
///
/// Safari and Chrome publish `public.png` for an image drag. Some apps publish
/// only TIFF; AppKit converts that to PNG here. A drag that carries only a
/// remote URL and no image data returns `None`; the caller then reads the URL
/// or text through [`drag_url`] / [`drag_text`] instead of rejecting the drop.
pub fn drag_png() -> Option<Vec<u8>> {
    // SAFETY: the two pasteboard constants are documented AppKit statics; the
    // pasteboard lookup and data reads are Objective-C messages on that live
    // pasteboard, performed while the drop callback owns the drag session.
    unsafe {
        let pasteboard = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
        if let Some(data) = pasteboard.dataForType(NSPasteboardTypePNG) {
            return Some(data.to_vec());
        }
        let tiff = pasteboard.dataForType(NSPasteboardTypeTIFF)?;
        let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)?;
        let properties = NSDictionary::new();
        // SAFETY: the file type is a documented AppKit constant and the
        // dictionary is the empty property set AppKit accepts for a lossless
        // PNG encode.
        let png = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)?;
        Some(png.to_vec())
    }
}

/// The URL a drag publishes (`public.url`). Safari and Chrome put a dragged
/// link here, and a dragged page image publishes both this and PNG data (the
/// image is preferred, so this is only read when no image exists).
pub fn drag_url() -> Option<String> {
    // SAFETY: `public.url` is a plain string pasteboard type; the read is an
    // Objective-C message on the live drag pasteboard.
    unsafe {
        let pasteboard = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
        let value = pasteboard.stringForType(NSPasteboardTypeURL)?;
        let url = value.to_string();
        (!url.trim().is_empty()).then_some(url)
    }
}

/// Plain text a drag carries (a selected paragraph or snippet), bounded so one
/// accidental page drag cannot build a huge response body.
pub fn drag_text() -> Option<String> {
    const MAX_DRAG_TEXT_BYTES: usize = 256 * 1024;
    // SAFETY: the plain-string type and the drag pasteboard are the same
    // AppKit reads as above; the string is copied out before the drag ends.
    unsafe {
        let pasteboard = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
        let value = pasteboard.stringForType(NSPasteboardTypeString)?;
        let mut text = value.to_string();
        if text.len() > MAX_DRAG_TEXT_BYTES {
            let mut cut = MAX_DRAG_TEXT_BYTES;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
        }
        (!text.trim().is_empty()).then_some(text)
    }
}

/// The image's published name (`public.url-name`), used for the staged file so
/// the Job title matches the picture instead of a random temp name.
fn drag_name() -> Option<String> {
    // SAFETY: `public.url-name` is a plain string pasteboard type; the read is
    // an Objective-C message on the live drag pasteboard.
    unsafe {
        let pasteboard = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
        let name_type = NSString::from_str("public.url-name");
        let value = pasteboard.stringForType(&name_type)?;
        Some(value.to_string())
    }
}

/// A filename-safe stem, never a path. Empty when the name has no usable text.
fn safe_stem(raw: &str) -> Option<String> {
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

/// Read the promised drag image and stage it as a temp PNG under the app cache.
///
/// The launcher requests this through `transly://drop/stage` while handling a
/// pathless drop; the normal image Job then copies the bytes into the asset
/// store. The file is deleted two minutes later, and a sweep on the next stage
/// removes anything a quit left behind.
pub fn stage_drag_png<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<std::path::PathBuf> {
    use tauri::Manager;

    let bytes = drag_png()?;
    let dir = app.path().app_cache_dir().ok()?.join("drops");
    std::fs::create_dir_all(&dir).ok()?;
    let sweep = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(600))
        .unwrap_or(std::time::UNIX_EPOCH);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let stale = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .map(|modified| modified < sweep)
                .unwrap_or(false);
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let stem = drag_name()
        .and_then(|name| safe_stem(&name))
        .unwrap_or_else(|| format!("drop-{}", uuid::Uuid::now_v7()));
    let path = dir.join(format!("{stem}.png"));
    std::fs::write(&path, bytes).ok()?;
    let cleanup = path.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(120));
        let _ = std::fs::remove_file(cleanup);
    });
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::safe_stem;

    #[test]
    fn keeps_a_readable_stem_and_never_a_path() {
        assert_eq!(safe_stem("transly-page.png").as_deref(), Some("transly-page"));
        assert_eq!(safe_stem("/tmp/漫画 第1话.jpg").as_deref(), Some("漫画 第1话"));
        assert_eq!(safe_stem("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(safe_stem("   ").as_deref(), None);
    }
}
