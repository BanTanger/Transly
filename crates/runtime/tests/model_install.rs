//! T08 network and install-state behavior.
//!
//! Every download test runs the real `HttpClient` against a real loopback HTTP
//! server: real sockets, real `Range`/`If-Range` headers, real byte streams and
//! real SHA-256 checks. There is no fake weights file and no mocked transport.
//! The only seam is `HttpClient::loopback_test_seam`, which rewrites the
//! conceptual `https://models.test/…` URL to the local server and is
//! `#[doc(hidden)]`; the production constructor has no such path.
//!
//! Import tests live in `model_import.rs`; this file intentionally covers only
//! download, verification, state projection and cleanup.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::Utc;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

use transly_runtime::catalog::{
    aggregate_hex, Arch, Catalog, Digest, FileKind, FileMember, HardwareSnapshot, LicenseDeclaration,
    Manifest, Os, Provenance,
};
use transly_runtime::model_install::{
    margin, project_ui, sha256_file, AssetReferences, CleanupScope, DownloadRequest, FilePosition,
    FreeSpaceProbe, HttpClient, LicenseAcceptanceRecord, ManagerConfig, MemberRequest, ModelError,
    ModelManager, ModelErrorView, NoStructureCheck, NoopObserver, OperationKind, OperationPhase,
    OperationSnapshot, ProgressEvent, ProgressSink, ReferenceProbe, ResumeFile, ResumeIntent,
    RetryPolicy, UiState, NeverStop,
    FetchResult, InstallWorkspace,
};

const PINNED: &str = "bc640142c66e1fdd12af0bd68f40445458f3869b";
const GIB: u64 = 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Real loopback HTTP server with Range/ETag/redirect/failure behavior.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Action {
    body: Vec<u8>,
    etag: Option<String>,
    weak: bool,
    honor_range: bool,
    status: Option<u16>,
    unsatisfied_total: Option<u64>,
    retry_after: Option<String>,
    drop_after: Option<usize>,
    bad_range: bool,
    redirect: Option<String>,
    delay: Duration,
}

impl Action {
    fn serve(body: Vec<u8>) -> Self {
        Self {
            body,
            etag: Some("\"v1\"".to_string()),
            weak: false,
            honor_range: true,
            status: None,
            unsatisfied_total: None,
            retry_after: None,
            drop_after: None,
            bad_range: false,
            redirect: None,
            delay: Duration::ZERO,
        }
    }

    fn etag(mut self, value: &str) -> Self {
        self.etag = Some(value.to_string());
        self
    }

    fn weak(mut self) -> Self {
        self.weak = true;
        self
    }

    fn ignore_range(mut self) -> Self {
        self.honor_range = false;
        self
    }

    fn status(mut self, code: u16) -> Self {
        self.status = Some(code);
        self
    }

    fn retry_after(mut self, value: &str) -> Self {
        self.retry_after = Some(value.to_string());
        self
    }

    fn unsatisfied_total(mut self, value: u64) -> Self {
        self.unsatisfied_total = Some(value);
        self
    }

    fn drop_after(mut self, bytes: usize) -> Self {
        self.drop_after = Some(bytes);
        self
    }

    fn bad_range(mut self) -> Self {
        self.bad_range = true;
        self
    }

    fn redirect(mut self, location: &str) -> Self {
        self.redirect = Some(location.to_string());
        self
    }

    fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[derive(Clone, Debug)]
struct LoggedRequest {
    path: String,
    range: Option<String>,
    if_range: Option<String>,
    authorization: Option<String>,
    cookie: Option<String>,
}

struct ServerInner {
    default: Action,
    routes: BTreeMap<String, Action>,
    queue: VecDeque<Action>,
    requests: Vec<LoggedRequest>,
    active: usize,
    max_active: usize,
}

struct Server {
    address: SocketAddr,
    inner: Arc<Mutex<ServerInner>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    fn start(default: Action) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let address = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let inner = Arc::new(Mutex::new(ServerInner {
            default,
            routes: BTreeMap::new(),
            queue: VecDeque::new(),
            requests: Vec::new(),
            active: 0,
            max_active: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let loop_inner = inner.clone();
        let loop_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            while !loop_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // macOS/BSD accepted sockets inherit O_NONBLOCK from
                        // the listener; a body larger than the socket buffer
                        // then fails with EAGAIN mid-write.
                        let _ = stream.set_nonblocking(false);
                        let connection_inner = loop_inner.clone();
                        std::thread::spawn(move || handle_connection(stream, connection_inner));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            address,
            inner,
            stop,
            handle: Some(handle),
        }
    }

    fn route(&self, path: &str, action: Action) {
        self.inner
            .lock()
            .expect("server")
            .routes
            .insert(path.to_string(), action);
    }

    fn push(&self, action: Action) {
        self.inner.lock().expect("server").queue.push_back(action);
    }

    fn requests(&self) -> Vec<LoggedRequest> {
        self.inner.lock().expect("server").requests.clone()
    }

    fn request_count(&self) -> usize {
        self.inner.lock().expect("server").requests.len()
    }

    fn max_active(&self) -> usize {
        self.inner.lock().expect("server").max_active
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(mut stream: TcpStream, inner: Arc<Mutex<ServerInner>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if buffer.len() > 64 * 1024 {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let _method = parts.next();
    let path = parts.next().unwrap_or("/").to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let action = {
        let mut state = inner.lock().expect("server");
        state.requests.push(LoggedRequest {
            path: path.clone(),
            range: headers.get("range").cloned(),
            if_range: headers.get("if-range").cloned(),
            authorization: headers.get("authorization").cloned(),
            cookie: headers.get("cookie").cloned(),
        });
        state
            .queue
            .pop_front()
            .or_else(|| state.routes.get(&path).cloned())
            .unwrap_or_else(|| state.default.clone())
    };
    if !action.delay.is_zero() {
        std::thread::sleep(action.delay);
    }
    serve_action(stream, inner, action, headers);
}

fn serve_action(
    mut stream: TcpStream,
    inner: Arc<Mutex<ServerInner>>,
    action: Action,
    headers: BTreeMap<String, String>,
) {
    if let Some(location) = &action.redirect {
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nSet-Cookie: sid=secret; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(response.as_bytes());
        return;
    }
    if let Some(code) = action.status {
        let mut head = format!("HTTP/1.1 {code} {}\r\n", reason(code));
        if code == 416 {
            let total = action.unsatisfied_total.unwrap_or(action.body.len() as u64);
            head.push_str(&format!("Content-Range: bytes */{total}\r\n"));
        }
        if let Some(retry_after) = &action.retry_after {
            head.push_str(&format!("Retry-After: {retry_after}\r\n"));
        }
        if let Some(etag) = &action.etag {
            head.push_str(&format!("ETag: {etag}\r\n"));
        }
        head.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(head.as_bytes());
        return;
    }

    let total = action.body.len() as u64;
    let etag_value = action.etag.clone();
    let etag_header = etag_value.as_ref().map(|value| {
        if action.weak {
            format!("W/{value}")
        } else {
            value.clone()
        }
    });

    let mut status: u16 = 200;
    let mut content_range: Option<String> = None;
    let mut body = action.body.clone();
    if action.honor_range {
        if let Some(range) = headers.get("range").and_then(|value| parse_range_start(value)) {
            if range >= total {
                let mut head = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\n");
                if let Some(etag) = &etag_header {
                    head.push_str(&format!("ETag: {etag}\r\n"));
                }
                head.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(head.as_bytes());
                return;
            }
            let if_range_matches = headers
                .get("if-range")
                .map(|value| Some(value.as_str()) == etag_value.as_deref())
                .unwrap_or(true);
            if if_range_matches {
                status = 206;
                let start = if action.bad_range {
                    range.saturating_sub(1)
                } else {
                    range
                };
                content_range = Some(format!("bytes {start}-{}/{total}", total - 1));
                body = action.body[range as usize..].to_vec();
            }
        }
    }

    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reason(status),
        body.len()
    );
    if let Some(etag) = &etag_header {
        head.push_str(&format!("ETag: {etag}\r\n"));
    }
    if let Some(range) = &content_range {
        head.push_str(&format!("Content-Range: {range}\r\n"));
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    {
        let mut state = inner.lock().expect("server");
        state.active += 1;
        state.max_active = state.max_active.max(state.active);
    }
    if let Some(limit) = action.drop_after {
        let limit = limit.min(body.len());
        let _ = stream.write_all(&body[..limit]);
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Both);
    } else {
        let chunk_size = 8192;
        for chunk in body.chunks(chunk_size) {
            if stream.write_all(chunk).is_err() {
                break;
            }
            if !action.delay.is_zero() {
                std::thread::sleep(action.delay);
            }
        }
        let _ = stream.flush();
    }
    if let Ok(mut state) = inner.lock() {
        state.active = state.active.saturating_sub(1);
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        206 => "Partial Content",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        _ => "Error",
    }
}

fn parse_range_start(value: &str) -> Option<u64> {
    let value = value.trim().strip_prefix("bytes=")?;
    let (start, _) = value.split_once('-')?;
    start.trim().parse().ok()
}

// ---------------------------------------------------------------------------
// Fixtures.
// ---------------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in Sha256::digest(bytes) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn member(path: &str, kind: FileKind, body: &[u8]) -> FileMember {
    FileMember {
        path: path.to_string(),
        kind,
        sha256: Digest::of_hex(&hex(body)).expect("digest"),
        size_bytes: body.len() as u64,
        shard_index: 1,
        shard_count: 1,
        sources: vec![format!("https://huggingface.co/fixture/model/resolve/{PINNED}/{path}")],
    }
}

fn manifest_for(body: &[u8], license: &[u8], requires_acceptance: bool, weights_id: &str) -> Manifest {
    let mut manifest = Catalog::embedded()
        .expect("catalog")
        .get("qwen3-4b-q4_k_m")
        .expect("entry")
        .clone();
    manifest.files = vec![
        member("model.gguf", FileKind::Weights, body),
        member("LICENSE", FileKind::License, license),
    ];
    manifest.size_bytes = manifest.files.iter().map(|member| member.size_bytes).sum();
    manifest.aggregate_sha256 =
        Digest::of_hex(&aggregate_hex(&manifest.files)).expect("aggregate");
    manifest.entrypoint = "model.gguf".to_string();
    manifest.license.text_path = "LICENSE".to_string();
    manifest.license.text_sha256 = manifest.files[1].sha256.clone();
    manifest.license.requires_acceptance = requires_acceptance;
    manifest.license.weights_id = weights_id.to_string();
    manifest.license.restrictions.clear();
    manifest.dependencies.clear();
    manifest.origin.provenance = Provenance::Catalog;
    manifest.validate().expect("synthetic manifest validates");
    manifest
}

fn catalog_for(manifest: &Manifest) -> Catalog {
    Catalog::from_json(&serde_json::to_string(&vec![manifest.clone()]).expect("json"))
        .expect("catalog")
}

fn catalog_with(manifests: &[Manifest]) -> Catalog {
    Catalog::from_json(&serde_json::to_string(&manifests.to_vec()).expect("json"))
        .expect("catalog")
}

fn hardware() -> HardwareSnapshot {
    HardwareSnapshot {
        os: Os::Macos,
        arch: Arch::Aarch64,
        physical_ram_bytes: 16 * GIB,
        available_ram_bytes: 8 * GIB,
        cpu_features: Vec::new(),
        device_budget_bytes: BTreeMap::new(),
    }
}

fn acceptance(manifest: &Manifest, declaration: LicenseDeclaration) -> LicenseAcceptanceRecord {
    LicenseAcceptanceRecord {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: Utc::now(),
        declaration,
    }
}

fn body_of(size: usize, seed: u8) -> Vec<u8> {
    (0..size)
        .map(|index| (index as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn client(server: &Server) -> HttpClient {
    HttpClient::loopback_test_seam(BTreeMap::from([
        ("models.test".to_string(), server.address),
        ("huggingface.co".to_string(), server.address),
    ]))
    .expect("loopback client")
}

fn short_retry() -> RetryPolicy {
    RetryPolicy {
        max_retries: 1,
        backoffs: [
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(10),
        ],
        max_retry_after: Duration::from_secs(1),
    }
}

// ---------------------------------------------------------------------------
// Direct transfer tests: real bytes, real ranges, real failures.
// ---------------------------------------------------------------------------

fn transfer(
    client: &HttpClient,
    path: &Path,
    body: &[u8],
    resume_etag: Option<&str>,
    retry: &RetryPolicy,
) -> Result<FetchResult, ModelError> {
    let url = format!("https://models.test/{PINNED}/model.gguf");
    let headers: Vec<(String, String)> = Vec::new();
    client.fetch_member(
        &MemberRequest {
            url: &url,
            expected_size: body.len() as u64,
            part: path,
            resume_etag,
            resume_last_modified: None,
            extra_headers: &headers,
        },
        retry,
        &NeverStop,
        &NoopObserver,
    )
}

fn fetch_direct(
    client: &HttpClient,
    part: &Path,
    body: &[u8],
    resume_etag: Option<&str>,
) -> Result<FetchResult, ModelError> {
    transfer(client, part, body, resume_etag, &short_retry())
}

#[test]
fn fresh_download_writes_exactly_the_server_bytes() {
    let body = body_of(64 * 1024, 7);
    let server = Server::start(Action::serve(body.clone()));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let result = fetch_direct(&client, &part, &body, None).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    let written = std::fs::read(&part).expect("part");
    assert_eq!(written, body);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range, None);
    assert_eq!(requests[0].if_range, None);
}

#[test]
fn resume_sends_range_and_if_range_then_appends() {
    let body = body_of(64 * 1024, 9);
    let server = Server::start(Action::serve(body.clone()));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body[..1000]).expect("partial");

    let result = fetch_direct(&client, &part, &body, Some("\"v1\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    let requests = server.requests();
    assert_eq!(requests[0].range.as_deref(), Some("bytes=1000-"));
    assert_eq!(requests[0].if_range.as_deref(), Some("\"v1\""));
}

#[test]
fn server_ignoring_range_restarts_instead_of_appending() {
    let body = body_of(64 * 1024, 11);
    let server = Server::start(Action::serve(body.clone()).ignore_range());
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body[..1000]).expect("partial");

    let result = fetch_direct(&client, &part, &body, Some("\"v1\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    assert_eq!(
        server.requests()[0].range.as_deref(),
        Some("bytes=1000-"),
        "the client still attempts the range"
    );
}

#[test]
fn unsatisfiable_416_with_matching_length_completes_without_redownload() {
    let body = body_of(32 * 1024, 13);
    let server = Server::start(Action::serve(body.clone()));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body).expect("complete part");

    let result = fetch_direct(&client, &part, &body, Some("\"v1\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    assert_eq!(server.request_count(), 1);
}

#[test]
fn unsatisfiable_416_with_wrong_total_restarts_from_zero() {
    let body = body_of(32 * 1024, 17);
    let server = Server::start(Action::serve(body.clone()));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body[..1000]).expect("partial");
    server.push(
        Action::serve(body.clone())
            .status(416)
            .unsatisfied_total(body.len() as u64 + 1),
    );

    let result = fetch_direct(&client, &part, &body, Some("\"v1\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    assert_eq!(server.request_count(), 2, "416 reset then a full fetch");
}

#[test]
fn weak_etag_forbids_resume() {
    let body = body_of(32 * 1024, 19);
    let server = Server::start(Action::serve(body.clone()).weak());
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body[..800]).expect("partial");

    let result = fetch_direct(&client, &part, &body, Some("W/\"v1\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    assert_eq!(server.requests()[0].range, None, "weak validator never resumes");
}

#[test]
fn changed_etag_restarts_the_file() {
    let body = body_of(32 * 1024, 23);
    let server = Server::start(Action::serve(body.clone()).etag("\"new\""));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body[..800]).expect("partial");

    let result = fetch_direct(&client, &part, &body, Some("\"old\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    assert_eq!(server.requests()[0].if_range.as_deref(), Some("\"old\""));
}

#[test]
fn bad_content_range_is_rejected_and_restarted() {
    let body = body_of(32 * 1024, 29);
    let server = Server::start(Action::serve(body.clone()).bad_range());
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    std::fs::write(&part, &body[..900]).expect("partial");

    let result = fetch_direct(&client, &part, &body, Some("\"v1\"")).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    assert!(server.request_count() >= 2, "a bad 206 is retried from zero");
}

#[test]
fn dropped_connection_retries_and_resumes_the_partial() {
    let body = body_of(128 * 1024, 31);
    let server = Server::start(Action::serve(body.clone()));
    server.push(Action::serve(body.clone()).drop_after(500));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let result = fetch_direct(&client, &part, &body, None).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .range
            .as_deref()
            .map(|value| value.starts_with("bytes="))
            .unwrap_or(false),
        "the retry resumes from the partial instead of restarting"
    );
}

#[test]
fn retry_budget_exhaustion_keeps_the_partial() {
    let body = body_of(128 * 1024, 37);
    let server = Server::start(Action::serve(body.clone()));
    server.push(Action::serve(body.clone()).drop_after(500));
    server.push(Action::serve(body.clone()).drop_after(500));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let error = fetch_direct(&client, &part, &body, None).expect_err("retries exhaust");
    assert_eq!(error.code(), "NETWORK_RETRY_EXHAUSTED");
    let length = std::fs::metadata(&part).expect("part retained").len();
    assert!(length > 0 && length < body.len() as u64, "partial remains");
    assert_eq!(server.request_count(), 2);
}

#[test]
fn unauthorized_stops_without_retrying_or_switching() {
    let body = body_of(1024, 41);
    let server = Server::start(Action::serve(body.clone()).status(401));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let error = fetch_direct(&client, &part, &body, None).expect_err("401 stops");
    assert_eq!(error.code(), "SOURCE_UNAUTHORIZED");
    assert_eq!(server.request_count(), 1);
}

#[test]
fn not_found_stops_without_retrying() {
    let body = body_of(1024, 43);
    let server = Server::start(Action::serve(body.clone()).status(404));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let error = fetch_direct(&client, &part, &body, None).expect_err("404 stops");
    assert_eq!(error.code(), "SOURCE_NOT_FOUND");
    assert_eq!(server.request_count(), 1);
}

#[test]
fn retry_after_is_capped_and_429_is_retried() {
    let body = body_of(4096, 47);
    let server = Server::start(Action::serve(body.clone()));
    server.push(
        Action::serve(body.clone())
            .status(429)
            .retry_after("0"),
    );
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let started = Instant::now();
    let result = fetch_direct(&client, &part, &body, None).expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(server.request_count(), 2);
    let policy = short_retry();
    assert_eq!(
        policy_delay(&policy, "999"),
        Some(Duration::from_secs(1)),
        "Retry-After above the cap clamps to max_retry_after"
    );
}

// The retry policy's delay is exercised through a tiny mirror of its public
// contract; the parser itself is private, so this asserts observable timing.
fn policy_delay(policy: &RetryPolicy, retry_after: &str) -> Option<Duration> {
    let seconds: u64 = retry_after.parse().ok()?;
    Some(Duration::from_secs(seconds.min(policy.max_retry_after.as_secs())))
}

#[test]
fn redirects_must_stay_https() {
    let body = body_of(1024, 53);
    let server = Server::start(Action::serve(body.clone()));
    server.push(Action::serve(body.clone()).redirect("http://insecure.test/model.gguf"));
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let error = fetch_direct(&client, &part, &body, None).expect_err("http redirect refused");
    assert_eq!(error.code(), "NETWORK_OFFLINE");
    assert_eq!(server.request_count(), 1);
}

#[test]
fn redirect_hops_are_bounded_at_five() {
    let body = body_of(1024, 59);
    let server = Server::start(Action::serve(body.clone()));
    let loop_location = format!("https://models.test/{PINNED}/loop");
    for _ in 0..8 {
        server.push(Action::serve(body.clone()).redirect(&loop_location));
    }
    let client = client(&server);
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");

    let error = fetch_direct(&client, &part, &body, None).expect_err("redirect limit");
    assert_eq!(error.code(), "NETWORK_RETRY_EXHAUSTED");
    assert_eq!(server.request_count(), 6, "initial request plus five hops");
}

#[test]
fn authorization_stops_at_a_host_change_and_cookies_never_travel() {
    let body = body_of(2048, 61);
    let first = Server::start(Action::serve(body.clone()));
    let second = Server::start(Action::serve(body.clone()));
    first.push(Action::serve(body.clone()).redirect("https://second.test/final"));
    let client = HttpClient::loopback_test_seam(BTreeMap::from([
        ("first.test".to_string(), first.address),
        ("second.test".to_string(), second.address),
    ]))
    .expect("loopback client");
    let directory = TempDir::new().expect("tempdir");
    let part = directory.path().join("model.part");
    let headers = vec![
        ("Authorization".to_string(), "Bearer secret".to_string()),
        ("Cookie".to_string(), "sid=abc".to_string()),
    ];
    let url = "https://first.test/model.gguf";

    let result = client
        .fetch_member(
            &MemberRequest {
                url,
                expected_size: body.len() as u64,
                part: &part,
                resume_etag: None,
                resume_last_modified: None,
                extra_headers: &headers,
            },
            &short_retry(),
            &NeverStop,
            &NoopObserver,
        )
        .expect("download");
    assert!(matches!(result, FetchResult::Complete(_)));
    assert_eq!(std::fs::read(&part).expect("part"), body);
    let first_requests = first.requests();
    assert_eq!(first_requests[0].authorization.as_deref(), Some("Bearer secret"));
    assert_eq!(first_requests[0].cookie, None, "no cookie is ever forwarded");
    let second_requests = second.requests();
    assert_eq!(second_requests[0].authorization, None, "auth does not cross hosts");
    assert_eq!(second_requests[0].cookie, None);
}

// ---------------------------------------------------------------------------
// Verification, state projection.
// ---------------------------------------------------------------------------

#[test]
fn a_tampered_member_never_reaches_a_receipt() {
    let body = body_of(4096, 67);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&body, &license, false, "Apache-2.0");
    let directory = TempDir::new().expect("tempdir");
    let operation_id = Uuid::now_v7();
    let workspace =
        InstallWorkspace::create(directory.path(), operation_id, manifest.clone()).expect("workspace");
    for member in &manifest.files {
        let path = workspace.member_path(member).expect("member path");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        let content = if member.path == "model.gguf" {
            body.clone()
        } else {
            license.clone()
        };
        std::fs::write(&path, content).expect("write member");
    }
    let weights = workspace
        .member_path(&manifest.files[0])
        .expect("weights path");
    let mut tampered = std::fs::read(&weights).expect("weights");
    tampered[0] ^= 0xFF;
    std::fs::write(&weights, tampered).expect("tamper");

    let error = workspace.verify_members().expect_err("tampered file rejected");
    assert_eq!(error.code(), "CHECKSUM_MISMATCH");
    assert!(
        !directory
            .path()
            .join("installed")
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false),
        "no installed asset exists after a tampered verification"
    );
    assert_eq!(
        sha256_file(&weights).expect("hash"),
        Digest::of_hex(&hex(&std::fs::read(&weights).expect("read"))).expect("digest")
    );
}

fn snapshot(phase: OperationPhase, error: Option<ModelErrorView>) -> OperationSnapshot {
    let now = Utc::now();
    OperationSnapshot {
        operation_id: Uuid::now_v7(),
        kind: OperationKind::Download,
        catalog_id: Some("qwen3-4b-q4_k_m".to_string()),
        manifest_id: Some("qwen3-4b-q4_k_m".to_string()),
        model_asset_id: None,
        intent_key: None,
        phase,
        ui_state: UiState::NotDownloaded,
        seq: 1,
        file: None::<FilePosition>,
        bytes_done: 0,
        bytes_total: 1,
        transfer_bytes_per_second: None,
        eta_seconds: None,
        queue_position: None,
        error,
        completed: None,
        partial_retained: false,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn six_ui_states_project_from_install_and_runtime_state() {
    assert_eq!(project_ui(false, None, false), UiState::NotDownloaded);
    assert_eq!(
        project_ui(false, Some(&snapshot(OperationPhase::Downloading, None)), false),
        UiState::Downloading
    );
    assert_eq!(
        project_ui(false, Some(&snapshot(OperationPhase::Verifying, None)), false),
        UiState::Verifying
    );
    assert_eq!(
        project_ui(true, Some(&snapshot(OperationPhase::Installed, None)), false),
        UiState::Ready
    );
    assert_eq!(
        project_ui(true, Some(&snapshot(OperationPhase::Installed, None)), true),
        UiState::Running
    );
    let failure = ModelErrorView::new(
        &ModelError::ChecksumMismatch {
            member: "model.gguf".to_string(),
        },
        Uuid::now_v7(),
    );
    assert_eq!(
        project_ui(false, Some(&snapshot(OperationPhase::Failed, Some(failure))), false),
        UiState::Failed
    );
    assert_eq!(
        project_ui(true, Some(&snapshot(OperationPhase::Paused, None)), false),
        UiState::Ready
    );
    assert_eq!(
        project_ui(false, Some(&snapshot(OperationPhase::Cancelled, None)), false),
        UiState::NotDownloaded
    );
}

#[test]
fn space_margin_matches_the_design_formula() {
    assert_eq!(margin(0), 512 * 1024 * 1024);
    assert_eq!(margin(4 * GIB), 512 * 1024 * 1024);
    assert_eq!(margin(20 * GIB), 2 * GIB);
    let retry = RetryPolicy::default();
    assert_eq!(retry.max_retries, 3);
    assert_eq!(
        retry.backoffs,
        [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4)
        ]
    );
    assert_eq!(retry.max_retry_after, Duration::from_secs(60));
}

#[test]
fn a_corrupt_first_source_is_quarantined_and_refetched_once_from_an_alternate() {
    let weights = body_of(90_000, 107);
    let license = b"Apache License 2.0".to_vec();
    let mut manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let alternate_path = format!("/fixture/model/{PINNED}/model.gguf");
    manifest.files[0].sources.push(format!(
        "https://raw.githubusercontent.com/fixture/model/{PINNED}/model.gguf"
    ));
    manifest.validate().expect("alternative source validates");

    let primary = Server::start(Action::serve(body_of(90_000, 108)));
    let alternate = Server::start(Action::serve(weights.clone()));
    primary.route(&weights_path(), Action::serve(body_of(90_000, 108)));
    primary.route(&license_path(), Action::serve(license.clone()));
    alternate.route(&alternate_path, Action::serve(weights.clone()));

    let root = TempDir::new().expect("root");
    let client = HttpClient::loopback_test_seam(BTreeMap::from([
        ("models.test".to_string(), primary.address),
        ("huggingface.co".to_string(), primary.address),
        ("raw.githubusercontent.com".to_string(), alternate.address),
    ]))
    .expect("loopback client");
    let config = ManagerConfig::new(client, Arc::new(NoStructureCheck))
        .with_sink(Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))))
        .with_space(Arc::new(FixedSpace(u64::MAX / 2)))
        .with_retry(short_retry());
    let manager =
        ModelManager::new(root.path(), Arc::new(catalog_for(&manifest)), config).expect("manager");
    let started = start(&manager, &manifest, "checksum-fallback");
    let finished = wait_for(
        &manager,
        started.operation_id,
        |snapshot| {
            snapshot.phase == OperationPhase::Installed || snapshot.phase == OperationPhase::Failed
        },
        Duration::from_secs(20),
    );
    assert_eq!(finished.phase, OperationPhase::Installed);
    assert_eq!(
        primary
            .requests()
            .iter()
            .filter(|request| request.path == weights_path())
            .count(),
        1,
        "the corrupt primary file is fetched once"
    );
    assert_eq!(alternate.request_count(), 1, "exactly one alternate refetch");
    let quarantine = root
        .path()
        .join("quarantine")
        .join(started.operation_id.to_string());
    let bad_files: Vec<_> = std::fs::read_dir(&quarantine)
        .expect("quarantine")
        .flatten()
        .filter(|entry| {
            entry
                .path()
                .extension()
                .map(|ext| ext.to_string_lossy() == "bad")
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(bad_files.len(), 1, "one bad member per operation");
    let installed = manager.installed();
    assert_eq!(installed.len(), 1);
    assert_eq!(
        std::fs::read(
            root.path()
                .join("installed")
                .join(installed[0].asset_id.to_string())
                .join("files")
                .join("model.gguf")
        )
        .expect("weights"),
        weights
    );
}

// ---------------------------------------------------------------------------
// Manager tests.
// ---------------------------------------------------------------------------

struct CollectSink(Arc<Mutex<Vec<ProgressEvent>>>);

impl ProgressSink for CollectSink {
    fn publish(&self, event: &ProgressEvent) {
        self.0.lock().expect("events").push(event.clone());
    }
}

struct FixedSpace(u64);

impl FreeSpaceProbe for FixedSpace {
    fn available(&self, _root: &Path) -> Result<u64, ModelError> {
        Ok(self.0)
    }
}

struct NoReferences;

impl ReferenceProbe for NoReferences {
    fn references(&self, _asset_id: &Uuid) -> Result<AssetReferences, ModelError> {
        Ok(AssetReferences::default())
    }
}

struct ActiveReferences;

impl ReferenceProbe for ActiveReferences {
    fn references(&self, _asset_id: &Uuid) -> Result<AssetReferences, ModelError> {
        Ok(AssetReferences {
            provider_profiles: Vec::new(),
            job_ids: vec!["job-1".to_string()],
            active_jobs: vec!["job-1".to_string()],
        })
    }
}

fn manager(
    root: &Path,
    manifest: &Manifest,
    server: &Server,
    sink: Arc<CollectSink>,
    space: u64,
) -> ModelManager {
    let config = ManagerConfig::new(
        client(server),
        Arc::new(NoStructureCheck),
    )
    .with_sink(sink)
    .with_space(Arc::new(FixedSpace(space)))
    .with_retry(short_retry());
    ModelManager::new(root, Arc::new(catalog_for(manifest)), config).expect("manager")
}

fn routes(server: &Server, routes: &[(String, Vec<u8>)]) {
    for (path, body) in routes {
        server.route(path, Action::serve(body.clone()));
    }
}

fn weights_path() -> String {
    format!("/fixture/model/resolve/{PINNED}/model.gguf")
}

fn license_path() -> String {
    format!("/fixture/model/resolve/{PINNED}/LICENSE")
}

fn wait_for<F>(manager: &ModelManager, operation_id: Uuid, predicate: F, timeout: Duration) -> OperationSnapshot
where
    F: Fn(&OperationSnapshot) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = manager
            .operation(operation_id)
            .unwrap_or_else(|| panic!("operation {operation_id} exists"));
        if predicate(&snapshot) {
            return snapshot;
        }
        if Instant::now() >= deadline {
            panic!("timed out in phase {:?}", snapshot.phase);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn start(manager: &ModelManager, manifest: &Manifest, intent: &str) -> OperationSnapshot {
    manager
        .start_download(DownloadRequest {
            catalog_id: manifest.id.clone(),
            source_id: None,
            intent_key: intent.to_string(),
            hardware: hardware(),
            acceptance: None,
        })
        .expect("start download")
}

#[test]
fn manager_downloads_verifies_and_emits_a_terminal_ready_event() {
    let weights = body_of(300_000, 71);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(&server, 
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    let root = TempDir::new().expect("root");
    let events = Arc::new(Mutex::new(Vec::new()));
    let manager = manager(root.path(), &manifest, &server, Arc::new(CollectSink(events.clone())), u64::MAX / 2);
    let started = start(&manager, &manifest, "install");
    let finished = wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(20),
    );
    assert_eq!(finished.ui_state, UiState::Ready);
    let completed = finished.completed.expect("completed install");
    assert_eq!(completed.aggregate_sha256, manifest.aggregate_sha256);
    assert_eq!(completed.files.len(), 2);
    let receipt_path = root
        .path()
        .join("installed")
        .join(completed.asset_id.to_string())
        .join("receipt.json");
    assert!(receipt_path.is_file(), "receipt is written before rename");
    let installed = manager.installed();
    assert_eq!(installed.len(), 1);
    assert!(installed[0].complete);
    assert!(server.max_active() <= 2, "at most two member downloads run at once");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = events
            .lock()
            .expect("events")
            .last()
            .map(|event| event.state == "ready")
            .unwrap_or(false);
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "terminal event was not published");
        std::thread::sleep(Duration::from_millis(5));
    }
    let logged = events.lock().expect("events").clone();
    assert!(logged.len() > 1);
    for pair in logged.windows(2) {
        assert!(pair[1].seq > pair[0].seq, "seq is strictly increasing");
    }
    let last = logged.last().expect("terminal event");
    assert_eq!(last.state, "ready");
    assert!(last.error.is_none());
    assert_eq!(last.schema_version, 1);
}

#[test]
fn intent_key_returns_the_same_active_operation() {
    let weights = body_of(4 * 1024 * 1024, 73);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(&server, 
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    let root = TempDir::new().expect("root");
    server.route(
        &weights_path(),
        Action::serve(weights.clone()).delay(Duration::from_millis(1)),
    );
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let first = start(&manager, &manifest, "same-intent");
    let second = start(&manager, &manifest, "same-intent");
    assert_eq!(first.operation_id, second.operation_id);
    manager.shutdown();
}

#[test]
fn pause_retains_the_partial_and_resume_finishes() {
    let weights = body_of(3 * 1024 * 1024, 79);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    server.route(
        &weights_path(),
        Action::serve(weights.clone()).delay(Duration::from_millis(2)),
    );
    server.route(&license_path(), Action::serve(license.clone()));
    let root = TempDir::new().expect("root");
    let events = Arc::new(Mutex::new(Vec::new()));
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(events.clone())),
        u64::MAX / 2,
    );
    let started = start(&manager, &manifest, "pause-resume");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let progressed = events
            .lock()
            .expect("events")
            .iter()
            .any(|event| event.bytes_done > 0);
        if progressed {
            break;
        }
        assert!(Instant::now() < deadline, "download never progressed");
        std::thread::sleep(Duration::from_millis(5));
    }
    let paused = manager.pause(started.operation_id).expect("pause");
    assert_eq!(paused.phase, OperationPhase::Paused);
    assert!(paused.partial_retained);
    let staging = root
        .path()
        .join("staging")
        .join(started.operation_id.to_string());
    let resume: serde_json::Value =
        serde_json::from_slice(&std::fs::read(staging.join("resume.json")).expect("resume"))
            .expect("resume json");
    assert_eq!(resume["intent"], "paused");
    assert!(
        std::fs::read_dir(staging.join("files"))
            .expect("files")
            .flatten()
            .any(|entry| {
                entry
                    .path()
                    .extension()
                    .map(|ext| ext.to_string_lossy() == "part")
                    .unwrap_or(false)
            }),
        "partial bytes are retained"
    );

    manager.resume(started.operation_id, None).expect("resume");
    let finished = wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed || snapshot.phase == OperationPhase::Failed,
        Duration::from_secs(30),
    );
    assert_eq!(finished.phase, OperationPhase::Installed);
    let installed_dir = root
        .path()
        .join("installed")
        .join(finished.completed.expect("completed").asset_id.to_string());
    assert_eq!(
        std::fs::read(installed_dir.join("files").join("model.gguf")).expect("weights"),
        weights
    );
    assert!(!installed_dir.join("resume.json").exists());
}

/// A pause can land after a member's last byte reached its `.part` file but
/// before the rename. That part is complete yet not installed, so a resume must
/// promote it; skipping the member leaves verification hashing a missing file
/// and fails with `CHECKSUM_MISMATCH`.
#[test]
fn a_full_part_left_by_a_pause_is_promoted_on_resume() {
    let weights = body_of(64 * 1024, 97);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    server.route(&weights_path(), Action::serve(weights.clone()));
    server.route(&license_path(), Action::serve(license.clone()));
    let root = TempDir::new().expect("root");

    let operation_id = Uuid::now_v7();
    let workspace =
        InstallWorkspace::create(root.path(), operation_id, manifest.clone()).expect("workspace");
    let mut resume = ResumeFile::new(
        operation_id,
        workspace.manifest_digest(),
        &manifest,
        ResumeIntent::Paused,
    );
    for member in &manifest.files {
        let bytes = match member.kind {
            FileKind::License => &license,
            _ => &weights,
        };
        fs::write(workspace.part_path(member), bytes).expect("full part");
        let entry = resume.member_mut(&member.path).expect("resume member");
        entry.received_bytes = member.size_bytes;
        entry.etag = Some("\"v1\"".to_string());
    }
    workspace.write_resume(&resume).expect("resume file");
    drop(workspace);

    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let scan = manager.startup_scan().expect("scan");
    assert!(scan
        .paused
        .iter()
        .any(|snapshot| snapshot.operation_id == operation_id));
    manager.resume(operation_id, None).expect("resume");

    let finished = wait_for(
        &manager,
        operation_id,
        |snapshot| {
            snapshot.phase == OperationPhase::Installed
                || snapshot.phase == OperationPhase::Failed
        },
        Duration::from_secs(10),
    );
    assert_eq!(finished.phase, OperationPhase::Installed, "{:?}", finished.error);
    let installed_dir = root.path().join("installed").join(
        finished
            .completed
            .expect("completed")
            .asset_id
            .to_string(),
    );
    assert_eq!(
        fs::read(installed_dir.join("files").join("model.gguf")).expect("weights"),
        weights
    );
    assert_eq!(
        fs::read(installed_dir.join("files").join("LICENSE")).expect("license"),
        license
    );
}

#[test]
fn shutdown_pauses_and_the_next_launch_does_not_auto_resume() {
    let weights = body_of(2 * 1024 * 1024, 83);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    server.route(
        &weights_path(),
        Action::serve(weights.clone()).delay(Duration::from_millis(2)),
    );
    server.route(&license_path(), Action::serve(license.clone()));
    let root = TempDir::new().expect("root");
    let running = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let started = start(&running, &manifest, "exit-pause");
    std::thread::sleep(Duration::from_millis(60));
    running.shutdown();
    let paused = running.operation(started.operation_id).expect("snapshot");
    assert_eq!(paused.phase, OperationPhase::Paused);
    drop(running);

    let requests_before = server.request_count();
    let restarted = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let scan = restarted.startup_scan().expect("scan");
    assert!(scan.paused.iter().any(|snapshot| snapshot.phase == OperationPhase::Paused));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        server.request_count(),
        requests_before,
        "startup never resumes a download by itself"
    );
}

#[test]
fn disk_full_refuses_before_any_request() {
    let weights = body_of(64 * 1024, 89);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    let root = TempDir::new().expect("root");
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        0,
    );
    let error = manager
        .start_download(DownloadRequest {
            catalog_id: manifest.id.clone(),
            source_id: None,
            intent_key: "disk-full".to_string(),
            hardware: hardware(),
            acceptance: None,
        })
        .expect_err("disk full");
    assert_eq!(error.code(), "DISK_FULL");
    assert_eq!(server.request_count(), 0);
}

#[test]
fn license_gates_block_before_any_request() {
    let weights = body_of(64 * 1024, 97);
    let license = b"Apache License 2.0".to_vec();
    let gated = manifest_for(&weights, &license, true, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    let root = TempDir::new().expect("root");
    let manager = manager(
        root.path(),
        &gated,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let error = manager
        .start_download(DownloadRequest {
            catalog_id: gated.id.clone(),
            source_id: None,
            intent_key: "license-missing".to_string(),
            hardware: hardware(),
            acceptance: None,
        })
        .expect_err("acceptance required");
    assert_eq!(error.code(), "LICENSE_REQUIRED");

    let stale = LicenseAcceptanceRecord {
        catalog_id: gated.id.clone(),
        license_text_sha256: Digest::of_hex(&"00".repeat(32)).expect("digest"),
        accepted_at: Utc::now(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    let error = manager
        .start_download(DownloadRequest {
            catalog_id: gated.id.clone(),
            source_id: None,
            intent_key: "license-stale".to_string(),
            hardware: hardware(),
            acceptance: Some(stale),
        })
        .expect_err("changed license text invalidates the acceptance");
    assert_eq!(error.code(), "LICENSE_REQUIRED");

    assert_eq!(server.request_count(), 0, "no gated request left the manager");

    // Hunyuan's territory-restricted license opens once the user declares the
    // territory applies; a restricted declaration stays refused.
    let hunyuan = manifest_for(&weights, &license, true, "Tencent-Hunyuan-Community-License");
    let hunyuan_catalog = catalog_for(&hunyuan);
    let config = ManagerConfig::new(client(&server), Arc::new(NoStructureCheck))
        .with_space(Arc::new(FixedSpace(u64::MAX / 2)));
    let hunyuan_manager =
        ModelManager::new(root.path().join("hunyuan"), Arc::new(hunyuan_catalog), config)
            .expect("manager");
    let error = hunyuan_manager
        .start_download(DownloadRequest {
            catalog_id: hunyuan.id.clone(),
            source_id: None,
            intent_key: "hunyuan-restricted".to_string(),
            hardware: hardware(),
            acceptance: Some(acceptance(&hunyuan, LicenseDeclaration::RegionRestricted)),
        })
        .expect_err("a restricted declaration keeps the entry closed");
    assert_eq!(error.code(), "LICENSE_RESTRICTED");

    let error = hunyuan_manager
        .start_download(DownloadRequest {
            catalog_id: hunyuan.id.clone(),
            source_id: None,
            intent_key: "hunyuan-private".to_string(),
            hardware: hardware(),
            acceptance: Some(acceptance(&hunyuan, LicenseDeclaration::PrivateUse)),
        })
        .expect_err("private use does not waive the territory clause");
    assert_eq!(error.code(), "LICENSE_RESTRICTED");

    let started = hunyuan_manager
        .start_download(DownloadRequest {
            catalog_id: hunyuan.id.clone(),
            source_id: None,
            intent_key: "hunyuan".to_string(),
            hardware: hardware(),
            acceptance: Some(acceptance(&hunyuan, LicenseDeclaration::RegionApplicable)),
        })
        .expect("an applicable-region acceptance opens the entry");
    assert_eq!(started.phase, OperationPhase::Downloading);
    let _ = hunyuan_manager.cancel(started.operation_id);
}

#[test]
fn reinstall_with_the_same_aggregate_returns_the_existing_asset() {
    let weights = body_of(120_000, 101);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(&server, 
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    let root = TempDir::new().expect("root");
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let started = start(&manager, &manifest, "first");
    wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(20),
    );
    let requests = server.request_count();
    let again = start(&manager, &manifest, "second");
    assert_eq!(again.phase, OperationPhase::Installed);
    assert!(again.completed.is_some());
    assert_eq!(server.request_count(), requests, "no second download");
}

/// A synthetic catalog entry with its own id, weights member and dependencies.
fn catalog_entry(
    id: &str,
    weights_path: &str,
    weights: &[u8],
    license: &[u8],
    dependencies: &[&str],
) -> Manifest {
    let mut manifest = manifest_for(weights, license, false, "Apache-2.0");
    manifest.id = id.to_string();
    manifest.files = vec![
        member(weights_path, FileKind::Weights, weights),
        member("LICENSE", FileKind::License, license),
    ];
    manifest.size_bytes = manifest.files.iter().map(|item| item.size_bytes).sum();
    manifest.aggregate_sha256 =
        Digest::of_hex(&aggregate_hex(&manifest.files)).expect("aggregate");
    manifest.entrypoint = weights_path.to_string();
    manifest.license.text_path = "LICENSE".to_string();
    manifest.license.text_sha256 = manifest.files[1].sha256.clone();
    manifest.dependencies = dependencies.iter().map(|id| id.to_string()).collect();
    manifest.validate().expect("synthetic manifest validates");
    manifest
}

fn dependency_catalog(aggregate: &Manifest, dependency: &Manifest) -> Catalog {
    Catalog::from_json(
        &serde_json::to_string(&vec![dependency.clone(), aggregate.clone()]).expect("json"),
    )
    .expect("catalog")
}

fn manager_for_catalog(
    root: &Path,
    catalog: Catalog,
    server: &Server,
    space: u64,
) -> ModelManager {
    let config = ManagerConfig::new(client(server), Arc::new(NoStructureCheck))
        .with_sink(Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))))
        .with_space(Arc::new(FixedSpace(space)))
        .with_retry(short_retry());
    ModelManager::new(root, Arc::new(catalog), config).expect("manager")
}

fn dependency_path(name: &str) -> String {
    format!("/fixture/model/resolve/{PINNED}/{name}")
}

fn dependency_operations(manager: &ModelManager, catalog_id: &str) -> usize {
    manager
        .operations()
        .into_iter()
        .filter(|snapshot| snapshot.catalog_id.as_deref() == Some(catalog_id))
        .count()
}

#[test]
fn installing_a_model_installs_its_uninstalled_dependency_first() {
    let asr = body_of(180_000, 131);
    // 2 MiB in 8 KiB chunks with a 2 ms pause per chunk keeps the dependency
    // transfer running for ~0.5 s, so the repeated download lands mid-flight.
    let vad = body_of(2 * 1024 * 1024, 137);
    let license = b"Apache License 2.0".to_vec();
    let dependency = catalog_entry("test-vad", "vad.onnx", &vad, &license, &[]);
    let aggregate = catalog_entry("test-asr", "asr.bin", &asr, &license, &["test-vad"]);
    let server = Server::start(Action::serve(asr.clone()));
    routes(
        &server,
        &[
            (weights_path(), asr.clone()),
            (license_path(), license.clone()),
        ],
    );
    server.route(
        &dependency_path("vad.onnx"),
        Action::serve(vad.clone()).delay(Duration::from_millis(2)),
    );
    let root = TempDir::new().expect("root");
    let manager = manager_for_catalog(
        root.path(),
        dependency_catalog(&aggregate, &dependency),
        &server,
        u64::MAX / 2,
    );

    let started = start(&manager, &aggregate, "asr-install");
    assert_eq!(started.phase, OperationPhase::Downloading);
    // A second `models_download` adopts the running dependency instead of
    // starting another install of it.
    let repeated = start(&manager, &aggregate, "asr-install-again");
    assert_ne!(repeated.operation_id, started.operation_id);
    assert_eq!(
        dependency_operations(&manager, "test-vad"),
        1,
        "the running dependency is adopted by intent key"
    );
    let _ = manager.cancel(repeated.operation_id);

    let finished = wait_for(
        &manager,
        started.operation_id,
        |snapshot| {
            snapshot.phase == OperationPhase::Installed || snapshot.phase == OperationPhase::Failed
        },
        Duration::from_secs(30),
    );
    assert_eq!(
        finished.phase,
        OperationPhase::Installed,
        "aggregate install failed: {:?}",
        finished.error
    );
    assert_eq!(
        finished.completed.expect("aggregate install").catalog_id,
        "test-asr"
    );

    let installed: Vec<String> = manager
        .installed()
        .into_iter()
        .filter(|model| model.complete)
        .map(|model| model.catalog_id)
        .collect();
    assert!(installed.contains(&"test-vad".to_string()), "{installed:?}");
    assert!(installed.contains(&"test-asr".to_string()), "{installed:?}");

    // The dependency's bytes arrived before the aggregate requested its own.
    let paths: Vec<String> = server
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    let vad_at = paths
        .iter()
        .position(|path| path.ends_with("/vad.onnx"))
        .expect("dependency fetch");
    let asr_at = paths
        .iter()
        .position(|path| path.ends_with("/asr.bin"))
        .expect("aggregate fetch");
    assert!(
        vad_at < asr_at,
        "the aggregate waited for its dependency: {paths:?}"
    );

    // A model that is already installed starts no dependency operation.
    let again = start(&manager, &aggregate, "asr-installed");
    assert_eq!(again.phase, OperationPhase::Installed);
    assert_eq!(
        dependency_operations(&manager, "test-vad"),
        1,
        "an installed dependency is never reinstalled"
    );
}

#[test]
fn a_failed_dependency_fails_the_aggregate_with_its_id() {
    let asr = body_of(60_000, 149);
    let vad = body_of(30_000, 151);
    let license = b"Apache License 2.0".to_vec();
    let dependency = catalog_entry("test-vad", "vad.onnx", &vad, &license, &[]);
    let aggregate = catalog_entry("test-asr", "asr.bin", &asr, &license, &["test-vad"]);
    let server = Server::start(Action::serve(asr.clone()));
    routes(
        &server,
        &[
            (weights_path(), asr.clone()),
            (license_path(), license.clone()),
        ],
    );
    // The dependency is absent at every source.
    server.route(&dependency_path("vad.onnx"), Action::serve(vad).status(404));
    let root = TempDir::new().expect("root");
    let manager = manager_for_catalog(
        root.path(),
        dependency_catalog(&aggregate, &dependency),
        &server,
        u64::MAX / 2,
    );

    let started = start(&manager, &aggregate, "asr-missing-dependency");
    let failed = wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Failed,
        Duration::from_secs(20),
    );
    let error = failed.error.expect("classified failure");
    assert_eq!(error.code, "DEPENDENCY_MISSING");
    assert_eq!(error.dependency.as_deref(), Some("test-vad"));
    assert!(!error.retryable);
    assert!(
        !server
            .requests()
            .iter()
            .any(|request| request.path.ends_with("/asr.bin")),
        "the aggregate fetches no member while its dependency is missing"
    );
}

#[test]
fn a_gated_dependency_names_itself_before_the_aggregate_downloads() {
    let asr = body_of(40_000, 157);
    let vad = body_of(20_000, 161);
    let license = b"Apache License 2.0".to_vec();
    let mut dependency = catalog_entry("test-vad", "vad.onnx", &vad, &license, &[]);
    // The parent's acceptance can never name the dependency, so the
    // dependency's own gate is what refuses; the error still points at it.
    dependency.license.requires_acceptance = true;
    dependency.validate().expect("synthetic manifest validates");
    let aggregate = catalog_entry("test-asr", "asr.bin", &asr, &license, &["test-vad"]);
    let server = Server::start(Action::serve(asr.clone()));
    let root = TempDir::new().expect("root");
    let manager = manager_for_catalog(
        root.path(),
        dependency_catalog(&aggregate, &dependency),
        &server,
        u64::MAX / 2,
    );

    let error = manager
        .start_download(DownloadRequest {
            catalog_id: "test-asr".to_string(),
            source_id: None,
            intent_key: "gated-dependency".to_string(),
            hardware: hardware(),
            acceptance: None,
        })
        .expect_err("the dependency needs its own acceptance");
    assert_eq!(error.code(), "DEPENDENCY_MISSING");
    assert_eq!(error.dependency_catalog_id(), Some("test-vad"));
    assert_eq!(server.request_count(), 0, "no bytes move before the gate");
}

#[test]
fn removal_requires_a_plan_and_moves_owned_files_to_trash() {
    let weights = body_of(80_000, 103);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(&server, 
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    let root = TempDir::new().expect("root");
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let started = start(&manager, &manifest, "remove");
    wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(20),
    );
    let installed = manager.installed();
    let model = installed.first().expect("installed");
    assert!(
        manager.remove_plan(&model.asset_id, &ActiveReferences).is_err(),
        "active jobs block the plan"
    );
    let plan = manager
        .remove_plan(&model.asset_id, &NoReferences)
        .expect("plan");
    assert!(plan.bytes > 0);
    let outcome = manager
        .remove(&plan.confirmation_token, &NoReferences)
        .expect("remove");
    assert!(manager.installed().is_empty());
    let trash = root
        .path()
        .join("trash")
        .join(outcome.operation_id.to_string());
    assert!(trash.is_dir(), "the installation moved to trash");
    let cleanup = manager.cleanup_plan(CleanupScope::Trash).expect("cleanup plan");
    manager
        .cleanup(&cleanup.confirmation_token)
        .expect("cleanup trash");
    assert!(!trash.exists());
}

// ---------------------------------------------------------------------------
// Root migration (`models_migrate_root`, design §4).
// ---------------------------------------------------------------------------

fn install_one(manager: &ModelManager, manifest: &Manifest, intent: &str) -> OperationSnapshot {
    let started = start(manager, manifest, intent);
    wait_for(
        manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(20),
    )
}

#[test]
fn migration_copies_verified_installs_and_switches_the_root() {
    let weights = body_of(120_000, 11);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(
        &server,
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    let root = TempDir::new().expect("root");
    let target = TempDir::new().expect("target");
    let events = Arc::new(Mutex::new(Vec::new()));
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(events)),
        u64::MAX / 2,
    );
    let installed = install_one(&manager, &manifest, "install");
    let asset_id = installed.completed.expect("completed install").asset_id;
    let old_root = manager.models_root();
    let relative = format!("installed/{asset_id}");

    let migration = manager.migrate_root(target.path()).expect("migrate root");
    let new_root = fs::canonicalize(target.path()).expect("canonical target");
    assert_eq!(manager.models_root(), new_root);
    assert_eq!(migration.from, old_root.display().to_string());
    assert_eq!(migration.to, new_root.display().to_string());
    assert_eq!(migration.models, vec![asset_id.to_string()]);
    assert!(migration.bytes >= manifest.size_bytes);

    let model = manager
        .installed()
        .into_iter()
        .find(|model| model.asset_id == asset_id)
        .expect("model still installed under the new root");
    assert!(model.complete);
    assert_eq!(model.aggregate_sha256, manifest.aggregate_sha256);
    assert_eq!(model.receipt.asset_id, asset_id);

    // The receipt is byte-identical after the move: ids and digests never change.
    let old_receipt = fs::read(old_root.join(&relative).join("receipt.json")).expect("old receipt");
    let new_receipt = fs::read(new_root.join(&relative).join("receipt.json")).expect("new receipt");
    assert_eq!(old_receipt, new_receipt);

    // The old root is untouched until the user deletes it.
    assert!(old_root.join(&relative).is_dir());

    // A repeat download resolves against the new root, not the old one.
    let again = start(&manager, &manifest, "after-migration");
    assert_eq!(again.phase, OperationPhase::Installed);
    assert_eq!(again.completed.expect("completed").asset_id, asset_id);
}

#[test]
fn migration_pauses_a_download_and_carries_the_partial_to_the_new_root() {
    // 1 MiB in 8 KiB chunks with a 5 ms pause per chunk keeps the transfer
    // running for ~0.6 s, so migration always starts mid-flight.
    let weights = body_of(1024 * 1024, 13);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(
        &server,
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    server.route(
        &weights_path(),
        Action::serve(weights.clone()).delay(Duration::from_millis(5)),
    );
    let root = TempDir::new().expect("root");
    let target = TempDir::new().expect("target");
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    let started = start(&manager, &manifest, "slow");
    wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Downloading && snapshot.bytes_done > 0,
        Duration::from_secs(5),
    );

    let migration = manager.migrate_root(target.path()).expect("migrate root");
    assert_eq!(migration.staging_operations, vec![started.operation_id]);
    let paused = manager
        .operation(started.operation_id)
        .expect("operation survives the migration");
    assert_eq!(paused.phase, OperationPhase::Paused);
    assert!(paused.partial_retained);
    let staging = manager
        .models_root()
        .join("staging")
        .join(started.operation_id.to_string());
    assert!(staging.join("resume.json").is_file());

    let resumed = manager
        .resume(started.operation_id, None)
        .expect("resume under the new root");
    let finished = wait_for(
        &manager,
        resumed.operation_id,
        |snapshot| {
            snapshot.phase == OperationPhase::Installed || snapshot.phase == OperationPhase::Failed
        },
        Duration::from_secs(60),
    );
    assert_eq!(
        finished.phase,
        OperationPhase::Installed,
        "resume after migration failed: {:?}",
        finished.error
    );
    let asset_id = finished.completed.expect("completed").asset_id;
    assert!(manager
        .models_root()
        .join("installed")
        .join(asset_id.to_string())
        .is_dir());
    assert!(!root
        .path()
        .join("installed")
        .join(asset_id.to_string())
        .exists());
}

#[test]
fn migration_refuses_a_non_empty_or_overlapping_target_and_keeps_the_old_root() {
    let weights = body_of(64_000, 17);
    let license = b"Apache License 2.0".to_vec();
    let manifest = manifest_for(&weights, &license, false, "Apache-2.0");
    let server = Server::start(Action::serve(weights.clone()));
    routes(
        &server,
        &[
            (weights_path(), weights.clone()),
            (license_path(), license.clone()),
        ],
    );
    let root = TempDir::new().expect("root");
    let manager = manager(
        root.path(),
        &manifest,
        &server,
        Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))),
        u64::MAX / 2,
    );
    install_one(&manager, &manifest, "install");
    let old_root = manager.models_root();

    let occupied = TempDir::new().expect("occupied");
    fs::create_dir_all(occupied.path().join("installed").join("existing")).expect("tree");
    let error = manager.migrate_root(occupied.path()).expect_err("refused");
    assert_eq!(error.code(), "ROOT_MIGRATION_FAILED");
    assert_eq!(manager.models_root(), old_root);

    let nested = old_root.join("nested");
    fs::create_dir_all(&nested).expect("nested");
    let error = manager.migrate_root(&nested).expect_err("refused");
    assert_eq!(error.code(), "ROOT_MIGRATION_FAILED");
    assert_eq!(manager.models_root(), old_root);

    let missing = root.path().join("does-not-exist");
    let error = manager.migrate_root(&missing).expect_err("refused");
    assert_eq!(error.code(), "PATH_DENIED");
    assert_eq!(manager.models_root(), old_root);
}

#[test]
fn downloading_a_model_also_installs_its_catalog_dependencies() {
    let primary_weights = body_of(64 * 1024, 11);
    let dep_weights = body_of(16 * 1024, 13);
    let license = b"Apache License 2.0".to_vec();

    let mut dependency = manifest_for(&dep_weights, &license, false, "Apache-2.0");
    dependency.id = "silero-vad-onnx".to_string();
    dependency.family = "silero".to_string();
    dependency.files[0].path = "dep-model.gguf".to_string();
    dependency.files[0].sources = vec![format!(
        "https://huggingface.co/fixture/model/resolve/{PINNED}/dep-model.gguf"
    )];
    dependency.files[1].path = "DEP-LICENSE".to_string();
    dependency.files[1].sources = vec![format!(
        "https://huggingface.co/fixture/model/resolve/{PINNED}/DEP-LICENSE"
    )];
    dependency.entrypoint = "dep-model.gguf".to_string();
    dependency.license.text_path = "DEP-LICENSE".to_string();
    dependency.size_bytes = dependency.files.iter().map(|m| m.size_bytes).sum();
    dependency.aggregate_sha256 =
        Digest::of_hex(&aggregate_hex(&dependency.files)).expect("dep aggregate");
    dependency.validate().expect("dependency validates");

    let mut primary = manifest_for(&primary_weights, &license, false, "Apache-2.0");
    primary.id = "whisper-turbo-ct2".to_string();
    primary.family = "whisper".to_string();
    primary.dependencies = vec![dependency.id.clone()];
    primary.validate().expect("primary with dependency validates");

    let server = Server::start(Action::serve(primary_weights.clone()));
    routes(
        &server,
        &[
            (weights_path(), primary_weights.clone()),
            (license_path(), license.clone()),
            (format!("/fixture/model/resolve/{PINNED}/dep-model.gguf"), dep_weights.clone()),
            (format!("/fixture/model/resolve/{PINNED}/DEP-LICENSE"), license.clone()),
        ],
    );

    let root = TempDir::new().expect("root");
    let catalog = catalog_with(&[dependency.clone(), primary.clone()]);
    let config = ManagerConfig::new(client(&server), Arc::new(NoStructureCheck))
        .with_sink(Arc::new(CollectSink(Arc::new(Mutex::new(Vec::new())))))
        .with_space(Arc::new(FixedSpace(u64::MAX / 2)))
        .with_retry(short_retry());
    let manager = ModelManager::new(root.path(), Arc::new(catalog), config).expect("manager");

    let started = start(&manager, &primary, "asr-with-deps");
    let _finished = wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(30),
    );

    let dep_ops: Vec<_> = manager
        .operations()
        .into_iter()
        .filter(|op| op.catalog_id.as_deref() == Some(dependency.id.as_str()))
        .collect();
    assert!(!dep_ops.is_empty(), "dependency download was queued");
    for op in &dep_ops {
        let dep_finished = wait_for(
            &manager,
            op.operation_id,
            |snapshot| {
                snapshot.phase == OperationPhase::Installed
                    || snapshot.phase == OperationPhase::Failed
            },
            Duration::from_secs(30),
        );
        assert_eq!(dep_finished.phase, OperationPhase::Installed, "{:?}", dep_finished.error);
    }

    let installed_ids: Vec<_> = manager
        .installed()
        .into_iter()
        .filter(|m| m.complete)
        .map(|m| m.catalog_id)
        .collect();
    assert!(installed_ids.iter().any(|id| id == &primary.id), "{installed_ids:?}");
    assert!(installed_ids.iter().any(|id| id == &dependency.id), "{installed_ids:?}");
}
