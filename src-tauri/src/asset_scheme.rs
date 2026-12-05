//! `transly://asset/<asset_id>/<variant>` custom scheme.
//!
//! `docs/design/21-frontend-architecture.md` §5: the WebView only ever sees
//! this URL, never an absolute path or base64 payload. The scheme resolves the
//! URL against the committed Asset row, so a forged id or a traversal segment
//! answers 404 instead of reaching the filesystem.

use std::borrow::Cow;

use tauri::http::{Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext};

use transly_core::Id;

use crate::ui_dispatch::UiHost;

/// Serve one asset request. Unknown ids, variants and missing files are 404.
pub fn handle<R: Runtime>(
    context: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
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
    fn rejects_traversal_and_unknown_variants() {
        assert!(parse("/019ba100-0000-7000-8000-000000000001/../etc/passwd").is_none());
        assert!(parse("/not-a-uuid/original").is_none());
        assert!(parse("/019ba100-0000-7000-8000-000000000001/page-0").is_none());
        assert!(!valid_variant("page-000001"));
        assert!(!valid_variant("../../secret"));
    }
}
