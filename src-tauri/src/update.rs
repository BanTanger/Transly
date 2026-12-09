//! Release check and one-click install behind the "new version" notice.
//!
//! The repository is private, so the release feed needs a user-supplied
//! fine-grained token (`Contents: read`). The token lives in the OS secret
//! store next to the BYOK keys and never crosses the WebView boundary. The
//! check only reports; `update_install` downloads the asset for this platform,
//! verifies it against the release manifest, takes a full local backup and
//! hands the replacement to a detached helper that runs after the app exits.
//! Tauri's updater plugin stays unregistered because the package audit rejects
//! updater artifacts; a single installed app is replaced in place, so a second
//! version never sits next to the first.

use std::io;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{Manager, State};

use transly_core::{ApiError, ErrorCode};
use transly_runtime::secrets::{SecretRef, SecretStore};

use crate::ui_dispatch::UiHost;

mod install;

/// The page a notice sends the user to. Opening it is a fixed URL, never one
/// the WebView supplies.
pub const RELEASES_PAGE: &str = "https://github.com/BanTanger/Transly/releases/latest";
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/BanTanger/Transly/releases/latest";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const TIMEOUT_SECONDS: u64 = 10;
const NOTES_LIMIT: usize = 1200;

/// One asset attached to a published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    /// The API URL (`.../releases/assets/<id>`); downloading it with the same
    /// token avoids depending on a public `browser_download_url`.
    pub api_url: String,
    pub size: u64,
}

/// One published release, projected from the feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestRelease {
    pub tag: String,
    pub url: String,
    pub published_at: Option<String>,
    pub notes: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

/// Why a check could not produce a release. Each maps to one user-facing remedy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedError {
    /// The token is missing permission for this repository (401/403).
    TokenInvalid,
    /// The repository answers, but no release is published yet (404).
    NoRelease,
    /// Transport failure, timeout or a malformed reply.
    Network,
}

/// The release feed seam. Tests drive the mapping below with a fake feed; the
/// product uses GitHub.
pub trait ReleaseFeed {
    fn latest(&self, token: &str) -> Result<LatestRelease, FeedError>;
}

pub struct GithubFeed {
    url: String,
}

impl Default for GithubFeed {
    fn default() -> Self {
        Self {
            url: LATEST_RELEASE_API.to_owned(),
        }
    }
}

impl ReleaseFeed for GithubFeed {
    fn latest(&self, token: &str) -> Result<LatestRelease, FeedError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(TIMEOUT_SECONDS))
            .user_agent(format!("Transly/{CURRENT_VERSION}"))
            .build()
            .map_err(|_| FeedError::Network)?;
        let response = client
            .get(&self.url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .bearer_auth(token)
            .send()
            .map_err(|_| FeedError::Network)?;
        match response.status().as_u16() {
            200 => {}
            401 | 403 => return Err(FeedError::TokenInvalid),
            404 => return Err(FeedError::NoRelease),
            _ => return Err(FeedError::Network),
        }
        let body = response.text().map_err(|_| FeedError::Network)?;
        parse_release(&body).ok_or(FeedError::Network)
    }
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    url: String,
    #[serde(default)]
    size: u64,
}

fn parse_release(body: &str) -> Option<LatestRelease> {
    let release: ReleaseJson = serde_json::from_str(body).ok()?;
    if release.draft || release.tag_name.trim().is_empty() || release.html_url.trim().is_empty() {
        return None;
    }
    Some(LatestRelease {
        tag: release.tag_name.trim().to_owned(),
        url: release.html_url.trim().to_owned(),
        published_at: release.published_at,
        notes: release
            .body
            .filter(|text| !text.trim().is_empty())
            .map(|text| truncate(&text, NOTES_LIMIT)),
        assets: release
            .assets
            .into_iter()
            .filter(|asset| !asset.name.trim().is_empty() && !asset.url.trim().is_empty())
            .map(|asset| ReleaseAsset {
                name: asset.name.trim().to_owned(),
                api_url: asset.url.trim().to_owned(),
                size: asset.size,
            })
            .collect(),
    })
}

fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// `MAJOR.MINOR.PATCH` from a tag or a version, ignoring a leading `v` and any
/// pre-release or build suffix. `None` for anything else, so a stray tag never
/// claims an update.
fn version_tuple(value: &str) -> Option<(u64, u64, u64)> {
    let core = value
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// True only when `latest` is a strictly higher release than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (version_tuple(latest), version_tuple(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// The check result the WebView renders. `install_block` says why this running
/// copy cannot replace itself; the surfaces offer the manual replacement
/// instead of a button that would fail after a full download.
pub fn evaluate(
    current: &str,
    release: &LatestRelease,
    install_block: Option<&'static str>,
) -> Value {
    json!({
        "current_version": current,
        "latest_version": release.tag.trim_start_matches('v'),
        "update_available": is_newer(&release.tag, current),
        "installable": install_block.is_none(),
        "install_block": install_block,
        "release_url": release.url,
        "published_at": release.published_at,
        "notes": release.notes,
    })
}

pub(crate) fn envelope(data: Value) -> Value {
    json!({ "schema_version": 1, "ok": true, "data": data })
}

pub(crate) fn failure(code: ErrorCode, message_key: &'static str, retryable: bool) -> Value {
    json!({
        "schema_version": 1,
        "ok": false,
        "error": {
            "code": code,
            "message_key": message_key,
            "retryable": retryable,
        },
    })
}

fn token_missing() -> Value {
    failure(ErrorCode::InputRequired, "update.token_missing", false)
}

fn secret_unavailable() -> Value {
    failure(ErrorCode::InternalError, "update.token_store", true)
}

/// Read the token from the OS store and ask the feed. Never logs the token and
/// never returns it. `install_block` is carried so the one reply tells the
/// WebView whether this copy can replace itself at all.
fn check(
    store: &dyn SecretStore,
    feed: &dyn ReleaseFeed,
    install_block: Option<&'static str>,
) -> Value {
    let reference = SecretRef::update_token();
    let token = match store.get(&reference) {
        Ok(Some(token)) if !token.trim().is_empty() => token,
        Ok(_) => return token_missing(),
        Err(_) => return secret_unavailable(),
    };
    check_with(feed, &token, install_block)
}

/// The mapping seam: one place where a feed answer becomes a WebView reply.
pub fn check_with(feed: &dyn ReleaseFeed, token: &str, install_block: Option<&'static str>) -> Value {
    match feed.latest(token) {
        Ok(release) => envelope(evaluate(CURRENT_VERSION, &release, install_block)),
        Err(FeedError::TokenInvalid) => {
            failure(ErrorCode::PermissionDenied, "update.token_invalid", false)
        }
        Err(FeedError::NoRelease) => failure(ErrorCode::NotFound, "update.no_release", true),
        Err(FeedError::Network) => {
            failure(ErrorCode::SourceUnavailable, "update.network", true)
        }
    }
}

#[tauri::command]
pub fn update_token_status(state: State<'_, UiHost>) -> Value {
    let store = match state.secret_store() {
        Some(store) => store,
        None => {
            return failure(
                ErrorCode::InternalError,
                "error.host_unavailable",
                true,
            )
        }
    };
    let has_token = matches!(
        store.get(&SecretRef::update_token()),
        Ok(Some(token)) if !token.trim().is_empty()
    );
    envelope(json!({
        "current_version": CURRENT_VERSION,
        "has_token": has_token,
    }))
}

#[tauri::command]
pub fn update_set_token(state: State<'_, UiHost>, token: String) -> Value {
    let token = token.trim();
    if token.is_empty() {
        return failure(ErrorCode::InvalidArgument, "update.token_empty", false);
    }
    let Some(store) = state.secret_store() else {
        return failure(ErrorCode::InternalError, "error.host_unavailable", true);
    };
    if store.set(&SecretRef::update_token(), token).is_err() {
        return secret_unavailable();
    }
    envelope(json!({ "has_token": true }))
}

#[tauri::command]
pub fn update_clear_token(state: State<'_, UiHost>) -> Value {
    let Some(store) = state.secret_store() else {
        return failure(ErrorCode::InternalError, "error.host_unavailable", true);
    };
    if store.delete(&SecretRef::update_token()).is_err() {
        return secret_unavailable();
    }
    envelope(json!({ "has_token": false }))
}

/// Async because the HTTP call must not run on the WebView's event thread; the
/// blocking client runs on a worker and the reply carries the envelope.
#[tauri::command]
pub async fn update_check(state: State<'_, UiHost>) -> Result<Value, ApiError> {
    // Tauri requires an async command that borrows state to return `Result`;
    // the reply stays the data-shaped envelope, so the caller keeps one path.
    let Some(store) = state.secret_store() else {
        return Ok(failure(ErrorCode::InternalError, "error.host_unavailable", true));
    };
    Ok(
        tauri::async_runtime::spawn_blocking(move || {
            check(
                store.as_ref(),
                &GithubFeed::default(),
                install::install_block(),
            )
        })
        .await
        .unwrap_or_else(|_| failure(ErrorCode::InternalError, "update.check_failed", true)),
    )
}

/// Async because the download and backup must not run on the WebView's event
/// thread. The reply is delivered before the scheduled exit, so the WebView can
/// show "restarting" and then the app replaces itself.
#[tauri::command]
pub async fn update_install(
    app: tauri::AppHandle,
    state: State<'_, UiHost>,
) -> Result<Value, ApiError> {
    let Some(store) = state.secret_store() else {
        return Ok(failure(ErrorCode::InternalError, "error.host_unavailable", true));
    };
    let token = match store.get(&SecretRef::update_token()) {
        Ok(Some(token)) if !token.trim().is_empty() => token,
        Ok(_) => return Ok(token_missing()),
        Err(_) => return Ok(secret_unavailable()),
    };
    Ok(
        tauri::async_runtime::spawn_blocking(move || {
            let host = app.state::<UiHost>();
            install::run(&host, &app, &token)
        })
        .await
        .unwrap_or_else(|_| {
            failure(ErrorCode::InternalError, "update.install_failed", true)
        }),
    )
}

#[tauri::command]
pub fn update_open_release() -> Value {
    match open_external(RELEASES_PAGE) {
        Ok(()) => envelope(Value::Null),
        Err(_) => failure(
            ErrorCode::SourceUnavailable,
            "update.browser_unavailable",
            true,
        ),
    }
}

/// Open a fixed URL in the user's browser. Shared with the model manager's
/// "open download page" command, so both surfaces use one opener.
pub(crate) fn open_external(url: &str) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = url;
        Err(io::Error::new(io::ErrorKind::Unsupported, "no opener"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeFeed {
        reply: Result<LatestRelease, FeedError>,
        tokens: std::cell::RefCell<Vec<String>>,
    }

    impl FakeFeed {
        fn new(reply: Result<LatestRelease, FeedError>) -> Self {
            Self {
                reply,
                tokens: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl ReleaseFeed for FakeFeed {
        fn latest(&self, token: &str) -> Result<LatestRelease, FeedError> {
            self.tokens.borrow_mut().push(token.to_owned());
            self.reply.clone()
        }
    }

    fn release(tag: &str) -> LatestRelease {
        LatestRelease {
            tag: tag.to_owned(),
            url: format!("https://github.com/BanTanger/Transly/releases/tag/{tag}"),
            published_at: Some("2026-12-08T02:00:00Z".to_owned()),
            notes: Some("修复若干问题".to_owned()),
            assets: Vec::new(),
        }
    }

    #[test]
    fn compares_numeric_versions_and_ignores_the_tag_prefix() {
        assert!(is_newer("v0.1.2", "0.1.1"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(!is_newer("not-a-version", "0.1.1"));
        assert!(!is_newer("0.1", "0.1.1"));
    }

    #[test]
    fn evaluates_a_newer_release() {
        let reply = evaluate("0.1.1", &release("v0.1.2"), None);
        assert_eq!(reply["current_version"], "0.1.1");
        assert_eq!(reply["latest_version"], "0.1.2");
        assert_eq!(reply["update_available"], true);
        assert_eq!(reply["notes"], "修复若干问题");
        assert_eq!(
            reply["release_url"],
            "https://github.com/BanTanger/Transly/releases/tag/v0.1.2"
        );
    }

    #[test]
    fn same_version_is_not_an_update() {
        let reply = evaluate("0.1.2", &release("v0.1.2"), None);
        assert_eq!(reply["update_available"], false);
    }

    #[test]
    fn a_copy_that_cannot_replace_itself_reports_why() {
        let reply = evaluate("0.1.1", &release("v0.1.2"), Some("update.translocated"));
        assert_eq!(reply["update_available"], true);
        assert_eq!(reply["installable"], false);
        assert_eq!(reply["install_block"], "update.translocated");

        let installable = evaluate("0.1.1", &release("v0.1.2"), None);
        assert_eq!(installable["installable"], true);
        assert_eq!(installable["install_block"], serde_json::Value::Null);
    }

    #[test]
    fn a_missing_token_never_reaches_the_feed() {
        let store = transly_runtime::secrets::MemorySecretStore::new();
        let feed = FakeFeed::new(Ok(release("v9.9.9")));
        let reply = check(&store, &feed, None);
        assert_eq!(reply["error"]["message_key"], "update.token_missing");
        assert!(feed.tokens.borrow().is_empty());
    }

    #[test]
    fn a_stored_token_reaches_the_feed_once() {
        let store = transly_runtime::secrets::MemorySecretStore::new();
        store
            .set(&SecretRef::update_token(), "ghp_read_only")
            .expect("set");
        let feed = FakeFeed::new(Ok(release("v99.0.0")));
        let reply = check(&store, &feed, None);
        assert_eq!(reply["data"]["update_available"], true);
        assert_eq!(*feed.tokens.borrow(), vec!["ghp_read_only".to_owned()]);
    }

    #[test]
    fn maps_every_feed_failure_to_one_remedy() {
        let invalid = check_with(&FakeFeed::new(Err(FeedError::TokenInvalid)), "t", None);
        assert_eq!(invalid["error"]["code"], "PERMISSION_DENIED");
        assert_eq!(invalid["error"]["message_key"], "update.token_invalid");

        let none = check_with(&FakeFeed::new(Err(FeedError::NoRelease)), "t", None);
        assert_eq!(none["error"]["code"], "NOT_FOUND");
        assert_eq!(none["error"]["message_key"], "update.no_release");

        let network = check_with(&FakeFeed::new(Err(FeedError::Network)), "t", None);
        assert_eq!(network["error"]["code"], "SOURCE_UNAVAILABLE");
        assert_eq!(network["error"]["message_key"], "update.network");
        assert_eq!(network["error"]["retryable"], true);
    }

    #[test]
    fn parses_the_github_release_document() {
        let body = serde_json::json!({
            "tag_name": "v0.1.2",
            "html_url": "https://github.com/BanTanger/Transly/releases/tag/v0.1.2",
            "published_at": "2026-12-08T02:00:00Z",
            "body": "## 修复\n\n- launcher 底部提示",
            "draft": false,
            "assets": [
                {
                    "name": "Transly_0.1.2_aarch64.app.zip",
                    "url": "https://api.github.com/repos/BanTanger/Transly/releases/assets/1",
                    "size": 1234
                },
                {"name": " ", "url": "https://api.github.com/repos/BanTanger/Transly/releases/assets/2"}
            ]
        })
        .to_string();
        let parsed = parse_release(&body).expect("release");
        assert_eq!(parsed.tag, "v0.1.2");
        assert_eq!(parsed.published_at.as_deref(), Some("2026-12-08T02:00:00Z"));
        assert_eq!(parsed.assets.len(), 1);
        assert_eq!(parsed.assets[0].size, 1234);
        assert!(parse_release("{}").is_none());
        assert!(parse_release(
            r#"{"tag_name":"v1.0.0","html_url":"https://example.com","draft":true}"#
        )
        .is_none());
    }

    #[test]
    fn a_blank_secret_counts_as_missing() {
        let store = transly_runtime::secrets::MemorySecretStore::new();
        store
            .set(&SecretRef::update_token(), "   ")
            .expect("set");
        let feed = FakeFeed::new(Ok(release("v0.1.2")));
        assert_eq!(
            check(&store, &feed, None)["error"]["message_key"],
            "update.token_missing"
        );
        assert!(feed.tokens.borrow().is_empty());
    }

    #[test]
    fn a_config_file_token_checks_the_feed_without_an_os_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.env");
        std::fs::write(&path, "TRANSLY_UPDATE_TOKEN=\"ghp_file\"\n").expect("write");
        let store = crate::config_env::ConfigSecretStore::new(
            Box::new(transly_runtime::secrets::UnavailableSecretStore),
            Some(path.clone()),
        );
        let feed = FakeFeed::new(Ok(release("v9.9.9")));
        let reply = check(&store, &feed, None);
        assert_eq!(reply["data"]["update_available"], true, "{reply}");
        assert_eq!(*feed.tokens.borrow(), vec!["ghp_file".to_owned()]);

        // The save path on the same build lands in the file; a restart reads it.
        store
            .set(&SecretRef::update_token(), "ghp_saved")
            .expect("save");
        let restarted = crate::config_env::ConfigSecretStore::new(
            Box::new(transly_runtime::secrets::UnavailableSecretStore),
            Some(path),
        );
        let feed = FakeFeed::new(Ok(release("v9.9.9")));
        let reply = check(&restarted, &feed, None);
        assert_eq!(reply["data"]["update_available"], true, "{reply}");
        assert_eq!(*feed.tokens.borrow(), vec!["ghp_saved".to_owned()]);
    }
}
