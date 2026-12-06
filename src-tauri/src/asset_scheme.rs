//! `transly://asset/<asset_id>/<variant>` custom scheme.
//!
//! `docs/design/21-frontend-architecture.md` §5: the WebView only ever sees
//! this URL, never an absolute path or base64 payload. The scheme resolves the
//! URL against the committed Asset row, so a forged id or a traversal segment
//! answers 404 instead of reaching the filesystem.

use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom};

use tauri::http::{Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext};

use transly_core::Id;

use crate::ui_dispatch::UiHost;

/// Serve one asset request. Unknown ids, variants and missing files are 404.
pub fn handle<R: Runtime>(
    context: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    if request.uri().host() == Some("drop") {
        return stage_drop(context, request.uri().path());
    }
    if is_media_request(request.uri().host(), request.uri().path()) {
        return serve_media(context, request);
    }
    let Some((asset_id, variant)) = parse(request.uri().path()) else {
        return not_found();
    };
    let Some(ui) = context.app_handle().try_state::<UiHost>() else {
        return not_found();
    };
    match ui.asset_file(&asset_id, &variant) {
        Some((bytes, content_type)) => Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", content_type)
            .header("Cache-Control", "immutable")
            .body(Cow::Owned(bytes))
            .unwrap_or_else(|_| not_found()),
        None => not_found(),
    }
}

/// One megabyte per response, matching Tauri's asset protocol. WebKit's media
/// loader asks for the rest with subsequent ranges, so a large video never sits
/// whole in memory.
const MEDIA_CHUNK: u64 = 1024 * 1024;
/// A no-range GET smaller than this can be answered in one piece; a larger
/// picture still answers with the first range so the handler never allocates
/// the whole file.
const MEDIA_FULL_LIMIT: u64 = 16 * 1024 * 1024;

/// `transly://media/<document_id>/original` on macOS, and
/// `http://transly.localhost/media/<document_id>/original` on Windows.
fn is_media_request(host: Option<&str>, path: &str) -> bool {
    if host == Some("media") {
        return true;
    }
    let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    segments.len() >= 3 && segments[segments.len() - 3] == "media"
}

/// Serve one picture with HTTP range support, resolved by document id.
///
/// The path never reaches the WebView: `UiHost::media_file` maps the id to a
/// committed `video/*` asset or a local video grant, and refuses every other
/// document kind and missing file.
fn serve_media<R: Runtime>(
    context: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let Some((document_id, variant)) = parse_media(request.uri().path()) else {
        return not_found();
    };
    if variant != "original" {
        return not_found();
    }
    let Some(ui) = context.app_handle().try_state::<UiHost>() else {
        return not_found();
    };
    let Some((path, mime)) = ui.media_file(&document_id) else {
        return not_found();
    };
    let Ok(mut file) = std::fs::File::open(&path) else {
        return not_found();
    };
    let Ok(len) = file.metadata().map(|metadata| metadata.len()) else {
        return not_found();
    };
    let head = request.method() == tauri::http::Method::HEAD;
    let range = request
        .headers()
        .get("range")
        .and_then(|value| value.to_str().ok());

    if head {
        return media_response(
            StatusCode::OK,
            &mime,
            len,
            None,
            Cow::Borrowed(&[][..]),
        );
    }

    let (start, end) = match range {
        Some(header) => match parse_range(header, len) {
            Some((start, end)) => (start, end),
            None => return range_not_satisfiable(len),
        },
        None if len <= MEDIA_FULL_LIMIT => (0, len.saturating_sub(1)),
        None => (0, len.saturating_sub(1)),
    };
    let end = end.min(len.saturating_sub(1));
    let end = start.saturating_add((end - start).min(MEDIA_CHUNK - 1));
    let mut buf = vec![0_u8; usize::try_from(end.saturating_sub(start) + 1).unwrap_or(0)];
    if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut buf).is_err() {
        return not_found();
    }
    let partial = range.is_some() || len > MEDIA_FULL_LIMIT || end + 1 < len;
    let status = if partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    media_response(
        status,
        &mime,
        len,
        if partial { Some((start, end)) } else { None },
        Cow::Owned(buf),
    )
}

/// Last two path segments: `<document_id>/original`. macOS serves
/// `transly://media/<id>/original`; Windows uses a `/media/` path prefix.
fn parse_media(path: &str) -> Option<(Id, String)> {
    let mut segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    let variant = segments.pop()?.to_owned();
    let document_id = segments.pop()?;
    let document_id = Id::try_from(document_id.to_owned()).ok()?;
    Some((document_id, variant))
}

/// Inclusive `(start, end)` for a single `bytes=` range, or `None` when the
/// header is unsatisfiable. Multipart ranges are refused; a media loader asks
/// for one contiguous span at a time.
fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    if start.is_empty() {
        let suffix: u64 = end.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some((len.saturating_sub(suffix), len - 1));
    }
    let start: u64 = start.parse().ok()?;
    if start >= len {
        return None;
    }
    let end = if end.is_empty() {
        len - 1
    } else {
        end.parse::<u64>().ok()?.min(len - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn media_response(
    status: StatusCode,
    mime: &str,
    len: u64,
    range: Option<(u64, u64)>,
    body: Cow<'static, [u8]>,
) -> Response<Cow<'static, [u8]>> {
    let mut builder = Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Accept-Ranges", "bytes")
        .header("Cache-Control", "no-store")
        .header("Access-Control-Allow-Origin", "*")
        .header(
            "Access-Control-Expose-Headers",
            "Content-Range, Accept-Ranges, Content-Length",
        );
    match range {
        Some((start, end)) => {
            builder = builder
                .header("Content-Range", format!("bytes {start}-{end}/{len}"))
                .header("Content-Length", end + 1 - start);
        }
        None => {
            builder = builder.header("Content-Length", len);
        }
    }
    builder
        .body(body)
        .unwrap_or_else(|_| not_found())
}

fn range_not_satisfiable(len: u64) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(StatusCode::RANGE_NOT_SATISFIABLE)
        .header("Content-Range", format!("bytes */{len}"))
        .header("Accept-Ranges", "bytes")
        .body(Cow::Borrowed(&[][..]))
        .unwrap_or_else(|_| not_found())
}

/// `transly://drop/stage`: read what a pathless macOS drag carries. A browser
/// image is staged as a temp PNG (`path`); a dragged link answers its `url`; a
/// dragged text selection answers `text`. The launcher then runs the same
/// creators it uses for a picked file, a pasted link or a typed sentence.
///
/// The URL is only reachable from the app's own WebView; the scheme handler has
/// no remote navigation. A drop with none of the three, or a non-macOS build, is
/// a 404 and the launcher keeps its explicit rejection message.
#[cfg(target_os = "macos")]
fn stage_drop<R: Runtime>(
    context: UriSchemeContext<'_, R>,
    path: &str,
) -> Response<Cow<'static, [u8]>> {
    if path != "/stage" {
        return not_found();
    }
    let body = if let Some(staged) = crate::pasteboard::stage_drag_png(context.app_handle()) {
        serde_json::json!({ "path": staged.to_string_lossy() })
    } else if let Some(url) = crate::pasteboard::drag_url() {
        serde_json::json!({ "url": url })
    } else if let Some(text) = crate::pasteboard::drag_text() {
        serde_json::json!({ "text": text })
    } else {
        return not_found();
    };
    let body = body.to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .header("Access-Control-Allow-Origin", "*")
        .body(Cow::Owned(body.into_bytes()))
        .unwrap_or_else(|_| not_found())
}

#[cfg(not(target_os = "macos"))]
fn stage_drop<R: Runtime>(
    _context: UriSchemeContext<'_, R>,
    _path: &str,
) -> Response<Cow<'static, [u8]>> {
    not_found()
}

/// Last two path segments: `<asset_id>/<variant>`. macOS serves
/// `transly://asset/<id>/<variant>`; Windows/iOS use
/// `http://transly.localhost/asset/<id>/<variant>`, so a fixed prefix is not
/// assumed.
fn parse(path: &str) -> Option<(Id, String)> {
    let mut segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    let variant = segments.pop()?.to_owned();
    let asset_id = segments.pop()?;
    if !valid_variant(&variant) {
        return None;
    }
    let asset_id = Id::try_from(asset_id.to_owned()).ok()?;
    Some((asset_id, variant))
}

/// `original | preview | thumb | page-<1..=5 digits, no leading zero>`, the
/// same closed set as `frontend/src/ipc/asset-url.ts`.
fn valid_variant(variant: &str) -> bool {
    if matches!(variant, "original" | "preview" | "thumb") {
        return true;
    }
    let Some(rest) = variant.strip_prefix("page-") else {
        return false;
    };
    !rest.is_empty()
        && rest.len() <= 5
        && !rest.starts_with('0')
        && rest.bytes().all(|byte| byte.is_ascii_digit())
}

fn not_found() -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("Content-Type", "text/plain; charset=utf-8")
        .body(Cow::Borrowed(b"asset not found" as &[u8]))
        .expect("static 404 response")
}

#[cfg(test)]
mod tests {
    use super::{parse, valid_variant};

    #[test]
    fn parses_both_platform_path_shapes() {
        assert!(parse("/019ba100-0000-7000-8000-000000000001/original").is_some());
        assert!(
            parse("/asset/019ba100-0000-7000-8000-000000000001/page-3").is_some()
        );
    }

    #[test]
    fn parses_and_clamps_one_byte_range() {
        assert_eq!(super::parse_range("bytes=0-", 5000), Some((0, 4999)));
        assert_eq!(super::parse_range("bytes=100-199", 5000), Some((100, 199)));
        assert_eq!(super::parse_range("bytes=4000-", 5000), Some((4000, 4999)));
        assert_eq!(super::parse_range("bytes=-100", 5000), Some((4900, 4999)));
        assert_eq!(super::parse_range("bytes=0-1,2-3", 5000), None);
        assert_eq!(super::parse_range("bytes=6000-", 5000), None);
    }

    #[test]
    fn parses_a_media_path_by_document_id() {
        assert!(super::parse_media("/019ba100-0000-7000-8000-000000000001/original").is_some());
        assert!(super::parse_media("/media/019ba100-0000-7000-8000-000000000001/original").is_some());
        assert!(super::parse_media("/media/not-an-id/original").is_none());
    }

    #[test]
    fn rejects_traversal_and_unknown_variants() {
        assert!(parse("/019ba100-0000-7000-8000-000000000001/../etc/passwd").is_none());
        assert!(parse("/not-a-uuid/original").is_none());
        assert!(parse("/019ba100-0000-7000-8000-000000000001/page-0").is_none());
        assert!(!valid_variant("page-000001"));
        assert!(!valid_variant("../../secret"));
    }
}
