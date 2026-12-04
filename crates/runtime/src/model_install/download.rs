//! Real HTTPS member transfer with Range/ETag resume (`design/16` §4).
//!
//! One member is one sequential Range stream. The client counts every byte,
//! never appends a 200 response to an existing partial, validates 206
//! `Content-Range`, treats a weak or missing validator as "no resume", bounds
//! redirects to five HTTPS hops, strips `Authorization` on a host change, and
//! never forwards browser cookies.
//!
//! Production construction (`HttpClient::production`) only sends `https`. The
//! `loopback_test_seam` constructor rewrites a conceptual `https://<host>/…`
//! URL onto a local `127.0.0.1` server so integration tests can exercise the
//! real Range/redirect/retry code against a real socket. It is `#[doc(hidden)]`
//! and has no IPC path: nothing in the app can select it.
//!
//! Bytes land in a `.part` file next to the installation. Every 4 MiB or one
//! second the data is fsynced and the observer writes `resume.json`
//! atomically. Network interruptions retry with 1/2/4 second backoff, at most
//! three times; 429 honours `Retry-After` capped at 60 seconds; 401/403 stop
//! immediately. Exhausted retries keep the partial and surface
//! `NETWORK_RETRY_EXHAUSTED`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, ClientBuilder, Response};
use reqwest::header::{
    CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, LOCATION, RANGE, RETRY_AFTER,
};
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::Proxy;
use url::Url;

use super::error::ModelError;

/// Five redirect hops at most.
pub const MAX_REDIRECTS: usize = 5;
/// Read buffer; fsync/checkpoint cadence is independent.
pub const READ_CHUNK: usize = 256 * 1024;
/// `.part` sync and resume.json checkpoint cadence.
pub const CHECKPOINT_BYTES: u64 = 4 * 1024 * 1024;
pub const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

/// How the app reaches the network. Credentials are never part of the URL;
/// the OS credential store owns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkConfig {
    pub mode: NetworkMode,
    pub proxy_url: Option<String>,
    pub mirror_base_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkMode {
    System,
    Direct,
    Explicit,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            mode: NetworkMode::System,
            proxy_url: None,
            mirror_base_url: None,
        }
    }
}

/// Bounded retry budget. Defaults match the design: three retries at 1/2/4 s
/// and a 429 `Retry-After` cap of 60 s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_retries: usize,
    pub backoffs: [Duration; 3],
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            backoffs: [
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
            max_retry_after: Duration::from_secs(60),
        }
    }
}

impl RetryPolicy {
    fn delay(&self, attempt: usize, retry_after: Option<&str>) -> Duration {
        if let Some(seconds) = retry_after.and_then(parse_retry_after) {
            let capped = seconds.min(self.max_retry_after.as_secs());
            return Duration::from_secs(capped);
        }
        self.backoffs[attempt.min(self.backoffs.len() - 1)]
    }
}

fn parse_retry_after(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    trimmed.parse().ok()
}

/// Poll target for pause/cancel. The downloader checks it per read.
pub trait TransferControl: Send + Sync {
    fn is_paused(&self) -> bool;
    fn is_cancelled(&self) -> bool;
}

/// A control that never stops; used by direct transfer tests.
#[derive(Debug, Default)]
pub struct NeverStop;

impl TransferControl for NeverStop {
    fn is_paused(&self) -> bool {
        false
    }
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Progress and resume checkpoint sink. `checkpoint` must persist durably
/// before it returns (the downloader has already fsynced the data).
pub trait TransferObserver: Send + Sync {
    fn transfer_progress(&self, bytes_done: u64, bytes_total: u64);
    fn checkpoint(&self, bytes_done: u64, etag: Option<&str>, last_modified: Option<&str>);
}

#[derive(Debug, Default)]
pub struct NoopObserver;

impl TransferObserver for NoopObserver {
    fn transfer_progress(&self, _bytes_done: u64, _bytes_total: u64) {}
    fn checkpoint(&self, _bytes_done: u64, _etag: Option<&str>, _last_modified: Option<&str>) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberTransfer {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub received_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchResult {
    Complete(MemberTransfer),
    Paused,
    Cancelled,
}

impl FetchResult {
    pub fn stopped(self) -> bool {
        !matches!(self, FetchResult::Complete(_))
    }
}

/// Everything one member transfer needs. `resume_etag` is only honoured when
/// it is a strong validator; `extra_headers` exists for the redirect/auth test
/// seam and is empty in production.
pub struct MemberRequest<'a> {
    pub url: &'a str,
    pub expected_size: u64,
    pub part: &'a Path,
    pub resume_etag: Option<&'a str>,
    pub resume_last_modified: Option<&'a str>,
    pub extra_headers: &'a [(String, String)],
}

#[derive(Clone)]
pub struct HttpClient {
    inner: Client,
    policy: TransportPolicy,
}

#[derive(Clone)]
enum TransportPolicy {
    Production,
    /// Host name -> loopback address. Only reachable through
    /// `loopback_test_seam`; the conceptual URLs stay `https`.
    LoopbackTest(BTreeMap<String, SocketAddr>),
}

impl HttpClient {
    /// Production client. `https` only; system/direct/explicit proxy; loopback
    /// hosts never go through the proxy; no cookie store.
    pub fn production(config: &NetworkConfig) -> Result<Self, ModelError> {
        let mut builder = ClientBuilder::new()
            .redirect(RedirectPolicy::none())
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Transly/model-install");
        match config.mode {
            NetworkMode::System => {}
            NetworkMode::Direct => {
                builder = builder.no_proxy();
            }
            NetworkMode::Explicit => {
                let raw = config.proxy_url.as_deref().ok_or_else(|| {
                    ModelError::NetworkOffline("explicit proxy mode without proxy_url".to_string())
                })?;
                let url = Url::parse(raw)
                    .map_err(|_| ModelError::NetworkOffline("invalid proxy URL".to_string()))?;
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(ModelError::NetworkOffline(
                        "proxy credentials belong in the OS credential store, not the URL"
                            .to_string(),
                    ));
                }
                let proxy = Proxy::all(url.as_str())
                    .map_err(|_| ModelError::NetworkOffline("invalid proxy URL".to_string()))?
                    .no_proxy(reqwest::NoProxy::from_string(
                        "localhost,127.0.0.1,[::1]",
                    ));
                builder = builder.proxy(proxy);
            }
        }
        let inner = builder
            .build()
            .map_err(|error| ModelError::NetworkOffline(error.to_string()))?;
        Ok(Self {
            inner,
            policy: TransportPolicy::Production,
        })
    }

    /// Test-only seam. Rewrites the listed host names to loopback addresses so
    /// the integration test drives the production Range/redirect logic against
    /// a real HTTP server. Not exposed through any app command.
    #[doc(hidden)]
    pub fn loopback_test_seam(
        hosts: BTreeMap<String, SocketAddr>,
    ) -> Result<Self, ModelError> {
        let inner = ClientBuilder::new()
            .redirect(RedirectPolicy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|error| ModelError::NetworkOffline(error.to_string()))?;
        Ok(Self {
            inner,
            policy: TransportPolicy::LoopbackTest(hosts),
        })
    }

    /// Rewrites a conceptual source URL to the address actually dialled and
    /// enforces the HTTPS policy.
    fn transport_url(&self, url: &Url) -> Result<Url, ModelError> {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ModelError::transport(
                "source URLs must not embed credentials",
            ));
        }
        match &self.policy {
            TransportPolicy::Production => {
                if url.scheme() != "https" {
                    return Err(ModelError::transport("only HTTPS model sources are allowed"));
                }
                Ok(url.clone())
            }
            TransportPolicy::LoopbackTest(hosts) => {
                let host = url.host_str().unwrap_or_default();
                if let Some(address) = hosts.get(host) {
                    let mut rewritten = Url::parse(&format!("http://{address}"))
                        .map_err(|error| ModelError::NetworkOffline(error.to_string()))?;
                    rewritten.set_path(url.path());
                    rewritten.set_query(url.query());
                    return Ok(rewritten);
                }
                if url.scheme() == "https" || is_loopback_host(host) {
                    Ok(url.clone())
                } else {
                    Err(ModelError::transport("only HTTPS model sources are allowed"))
                }
            }
        }
    }

    fn redirect_allowed(&self, url: &Url) -> bool {
        match &self.policy {
            TransportPolicy::Production => url.scheme() == "https",
            TransportPolicy::LoopbackTest(hosts) => {
                url.scheme() == "https"
                    || is_loopback_host(url.host_str().unwrap_or_default())
                    || hosts.contains_key(url.host_str().unwrap_or_default())
            }
        }
    }

    /// Sends one request, following at most five redirects. `Authorization`
    /// survives only while the authority is unchanged; `Cookie` is never sent.
    fn send(
        &self,
        source: &str,
        range: Option<u64>,
        if_range: Option<&str>,
        extra_headers: &[(String, String)],
    ) -> Result<Response, ModelError> {
        let mut current = Url::parse(source)
            .map_err(|_| ModelError::transport("invalid source URL"))?;
        let origin = authority(&current);
        let mut hops = 0usize;
        loop {
            let actual = self.transport_url(&current)?;
            let mut request = self.inner.get(actual);
            if let Some(start) = range {
                request = request.header(RANGE, format!("bytes={start}-"));
            }
            if let Some(etag) = if_range {
                request = request.header(IF_RANGE, etag);
            }
            let same_authority = authority(&current) == origin;
            for (name, value) in extra_headers {
                if name.eq_ignore_ascii_case("authorization") && !same_authority {
                    continue;
                }
                if name.eq_ignore_ascii_case("cookie") {
                    continue;
                }
                request = request.header(name.as_str(), value.as_str());
            }
            let response = request
                .send()
                .map_err(|error| ModelError::NetworkOffline(error.to_string()))?;
            if response.status().is_redirection() {
                if hops >= MAX_REDIRECTS {
                    return Err(ModelError::NetworkRetryExhausted {
                        member: "redirect limit".to_string(),
                    });
                }
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        ModelError::transport("redirect without Location")
                    })?;
                let next = current.join(location).map_err(|_| {
                    ModelError::transport("invalid redirect location")
                })?;
                if !self.redirect_allowed(&next) {
                    return Err(ModelError::transport("redirect to non-HTTPS source refused"));
                }
                current = next;
                hops += 1;
                continue;
            }
            return Ok(response);
        }
    }

    /// Fetches one member into `part`, resuming only from a strong validator.
    pub fn fetch_member(
        &self,
        request: &MemberRequest<'_>,
        retry: &RetryPolicy,
        control: &dyn TransferControl,
        observer: &dyn TransferObserver,
    ) -> Result<FetchResult, ModelError> {
        let expected = request.expected_size;
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(request.part)
            .map_err(|source| ModelError::io(request.part, source))?;
        let mut received = file
            .metadata()
            .map_err(|source| ModelError::io(request.part, source))?
            .len();
        if received > expected {
            file.set_len(0)
                .map_err(|source| ModelError::io(request.part, source))?;
            received = 0;
        }
        let mut etag = request
            .resume_etag
            .filter(|value| is_strong_etag(value))
            .map(str::to_string);
        let mut last_modified = request.resume_last_modified.map(str::to_string);
        if received > 0 && etag.is_none() {
            // A weak or absent validator cannot prove the partial matches the
            // remote file; restart instead of appending.
            file.set_len(0)
                .map_err(|source| ModelError::io(request.part, source))?;
            received = 0;
        }
        file.seek(SeekFrom::End(0))
            .map_err(|source| ModelError::io(request.part, source))?;

        let mut attempt = 0usize;
        let mut resets = 0usize;
        loop {
            if let Some(stop) = poll(control) {
                sync_part(&mut file, request.part)?;
                observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                return Ok(stop);
            }
            let if_range = if received > 0 { etag.as_deref() } else { None };
            let range = if received > 0 { Some(received) } else { None };
            let response = match self.send(request.url, range, if_range, request.extra_headers) {
                Ok(response) => response,
                Err(error) => {
                    if is_network_retryable(&error) {
                        if attempt < retry.max_retries {
                            let delay = retry.delay(attempt, None);
                            attempt += 1;
                            if let Some(stop) = sleep_interruptible(delay, control) {
                                observer.checkpoint(
                                    received,
                                    etag.as_deref(),
                                    last_modified.as_deref(),
                                );
                                return Ok(stop);
                            }
                            continue;
                        }
                        observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                        return Err(ModelError::NetworkRetryExhausted {
                            member: request.part.display().to_string(),
                        });
                    }
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    return Err(error);
                }
            };
            let status = response.status();
            match status.as_u16() {
                200 => {
                    if received > 0 {
                        file.set_len(0)
                            .map_err(|source| ModelError::io(request.part, source))?;
                        file.seek(SeekFrom::Start(0))
                            .map_err(|source| ModelError::io(request.part, source))?;
                        received = 0;
                    }
                    etag = header_etag(&response).filter(|value| is_strong_etag(value));
                    last_modified = header_last_modified(&response);
                }
                206 => {
                    let content_range = response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|value| value.to_str().ok())
                        .and_then(parse_content_range);
                    let valid = matches!(
                        content_range,
                        Some(ContentRange::Range { start, total, .. })
                            if start == received && total == expected
                    );
                    if !valid {
                        if !reset_file(&mut file, request.part, &mut received, resets, retry)? {
                            return Err(ModelError::SourceChanged {
                                member: request.part.display().to_string(),
                            });
                        }
                        resets += 1;
                        continue;
                    }
                    match header_etag(&response) {
                        Some(server_etag) => {
                            if !is_strong_etag(&server_etag)
                                || etag.as_deref() != Some(server_etag.as_str())
                            {
                                if !reset_file(&mut file, request.part, &mut received, resets, retry)?
                                {
                                    return Err(ModelError::SourceChanged {
                                        member: request.part.display().to_string(),
                                    });
                                }
                                resets += 1;
                                continue;
                            }
                            last_modified = header_last_modified(&response);
                        }
                        None => {
                            // A 206 without a validator cannot be verified as
                            // the continuation we asked for; restart.
                            if !reset_file(&mut file, request.part, &mut received, resets, retry)? {
                                return Err(ModelError::SourceChanged {
                                    member: request.part.display().to_string(),
                                });
                            }
                            resets += 1;
                            continue;
                        }
                    }
                }
                416 => {
                    let total = response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|value| value.to_str().ok())
                        .and_then(parse_unsatisfied_total);
                    let length = file
                        .metadata()
                        .map_err(|source| ModelError::io(request.part, source))?
                        .len();
                    if total == Some(expected) && length == expected {
                        // The server agrees the file is complete; the caller's
                        // SHA-256 check decides whether it is valid.
                        sync_part(&mut file, request.part)?;
                        observer.checkpoint(
                            received,
                            etag.as_deref(),
                            last_modified.as_deref(),
                        );
                        return Ok(FetchResult::Complete(MemberTransfer {
                            etag,
                            last_modified,
                            received_bytes: received,
                        }));
                    }
                    if !reset_file(&mut file, request.part, &mut received, resets, retry)? {
                        return Err(ModelError::SourceChanged {
                            member: request.part.display().to_string(),
                        });
                    }
                    resets += 1;
                    continue;
                }
                401 | 403 => {
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    return Err(ModelError::SourceUnauthorized {
                        status: status.as_u16(),
                        host: host_of(request.url),
                    });
                }
                404 => {
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    return Err(ModelError::SourceNotFound {
                        status: status.as_u16(),
                        host: host_of(request.url),
                    });
                }
                429 => {
                    if attempt >= retry.max_retries {
                        observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                        return Err(ModelError::NetworkRetryExhausted {
                            member: request.part.display().to_string(),
                        });
                    }
                    let delay = retry.delay(attempt, header_retry_after(&response).as_deref());
                    attempt += 1;
                    if let Some(stop) = sleep_interruptible(delay, control) {
                        observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                        return Ok(stop);
                    }
                    continue;
                }
                code if (500..=599).contains(&code) => {
                    if attempt >= retry.max_retries {
                        observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                        return Err(ModelError::NetworkRetryExhausted {
                            member: request.part.display().to_string(),
                        });
                    }
                    let delay = retry.delay(
                        attempt,
                        header_retry_after(&response).as_deref(),
                    );
                    attempt += 1;
                    if let Some(stop) = sleep_interruptible(delay, control) {
                        observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                        return Ok(stop);
                    }
                    continue;
                }
                _ => {
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    return Err(ModelError::SourceChanged {
                        member: request.part.display().to_string(),
                    });
                }
            }

            let mut checkpoint = Checkpoint {
                since_sync: 0,
                last_sync: Instant::now(),
            };
            match stream_body(
                response,
                &mut file,
                request.part,
                &mut received,
                expected,
                control,
                observer,
                etag.as_deref(),
                last_modified.as_deref(),
                &mut checkpoint,
            ) {
                Ok(StreamOutcome::Complete) => {
                    sync_part(&mut file, request.part)?;
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    if received == expected {
                        return Ok(FetchResult::Complete(MemberTransfer {
                            etag,
                            last_modified,
                            received_bytes: received,
                        }));
                    }
                    if attempt >= retry.max_retries {
                        return Err(ModelError::NetworkRetryExhausted {
                            member: request.part.display().to_string(),
                        });
                    }
                    attempt += 1;
                    if let Some(stop) = sleep_interruptible(retry.delay(attempt - 1, None), control)
                    {
                        return Ok(stop);
                    }
                }
                Ok(StreamOutcome::Paused) => {
                    sync_part(&mut file, request.part)?;
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    return Ok(FetchResult::Paused);
                }
                Ok(StreamOutcome::Cancelled) => {
                    sync_part(&mut file, request.part)?;
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    return Ok(FetchResult::Cancelled);
                }
                Err(error) => {
                    sync_part(&mut file, request.part)?;
                    observer.checkpoint(received, etag.as_deref(), last_modified.as_deref());
                    if matches!(&error, ModelError::SourceChanged { .. }) {
                        if !reset_file(&mut file, request.part, &mut received, resets, retry)? {
                            return Err(error);
                        }
                        resets += 1;
                        continue;
                    }
                    if is_network_retryable(&error) {
                        if attempt < retry.max_retries {
                            attempt += 1;
                            if let Some(stop) =
                                sleep_interruptible(retry.delay(attempt - 1, None), control)
                            {
                                return Ok(stop);
                            }
                            continue;
                        }
                        return Err(ModelError::NetworkRetryExhausted {
                            member: request.part.display().to_string(),
                        });
                    }
                    return Err(error);
                }
            }
        }
    }
}

struct Checkpoint {
    since_sync: u64,
    last_sync: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamOutcome {
    Complete,
    Paused,
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
fn stream_body(
    mut response: Response,
    file: &mut std::fs::File,
    part: &Path,
    received: &mut u64,
    expected: u64,
    control: &dyn TransferControl,
    observer: &dyn TransferObserver,
    etag: Option<&str>,
    last_modified: Option<&str>,
    checkpoint: &mut Checkpoint,
) -> Result<StreamOutcome, ModelError> {
    let mut buffer = vec![0u8; READ_CHUNK];
    loop {
        if control.is_cancelled() {
            return Ok(StreamOutcome::Cancelled);
        }
        if control.is_paused() {
            return Ok(StreamOutcome::Paused);
        }
        let read = match response.read(&mut buffer) {
            Ok(read) => read,
            Err(source) => {
                return Err(ModelError::NetworkOffline(source.to_string()));
            }
        };
        if read == 0 {
            return Ok(StreamOutcome::Complete);
        }
        file.write_all(&buffer[..read])
            .map_err(|source| ModelError::io(part, source))?;
        *received = received.saturating_add(read as u64);
        if *received > expected {
            return Err(ModelError::SourceChanged {
                member: part.display().to_string(),
            });
        }
        observer.transfer_progress(*received, expected);
        checkpoint.since_sync += read as u64;
        if checkpoint.since_sync >= CHECKPOINT_BYTES
            || checkpoint.last_sync.elapsed() >= CHECKPOINT_INTERVAL
        {
            file.sync_data()
                .map_err(|source| ModelError::io(part, source))?;
            observer.checkpoint(*received, etag, last_modified);
            checkpoint.since_sync = 0;
            checkpoint.last_sync = Instant::now();
        }
    }
}

/// Truncates back to zero. Returns false once the reset budget is exhausted.
fn reset_file(
    file: &mut std::fs::File,
    part: &Path,
    received: &mut u64,
    resets: usize,
    retry: &RetryPolicy,
) -> Result<bool, ModelError> {
    file.set_len(0)
        .map_err(|source| ModelError::io(part, source))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|source| ModelError::io(part, source))?;
    *received = 0;
    if resets >= retry.max_retries {
        return Ok(false);
    }
    Ok(true)
}

fn sync_part(file: &mut std::fs::File, part: &Path) -> Result<(), ModelError> {
    file.sync_data()
        .map_err(|source| ModelError::io(part, source))
}

fn poll(control: &dyn TransferControl) -> Option<FetchResult> {
    if control.is_cancelled() {
        Some(FetchResult::Cancelled)
    } else if control.is_paused() {
        Some(FetchResult::Paused)
    } else {
        None
    }
}

fn sleep_interruptible(duration: Duration, control: &dyn TransferControl) -> Option<FetchResult> {
    let deadline = Instant::now() + duration;
    loop {
        if let Some(stop) = poll(control) {
            return Some(stop);
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

fn is_network_retryable(error: &ModelError) -> bool {
    matches!(error, ModelError::NetworkOffline(_))
}

/// RFC 9110 strong validator: a quoted entity tag without the `W/` prefix.
pub fn is_strong_etag(value: &str) -> bool {
    value.starts_with('"') && !value.starts_with("W/")
}

fn header_etag(response: &Response) -> Option<String> {
    response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

fn header_last_modified(response: &Response) -> Option<String> {
    response
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

fn header_retry_after(response: &Response) -> Option<String> {
    response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

fn host_of(source: &str) -> String {
    Url::parse(source)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentRange {
    Range { start: u64, end: u64, total: u64 },
    Satisfied { total: u64 },
}

/// Parses `bytes start-end/total` and `bytes */total`.
pub fn parse_content_range(value: &str) -> Option<ContentRange> {
    let value = value.trim();
    let rest = value.strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let total: u64 = total.trim().parse().ok()?;
    let range = range.trim();
    if range == "*" {
        return Some(ContentRange::Satisfied { total });
    }
    let (start, end) = range.split_once('-')?;
    Some(ContentRange::Range {
        start: start.trim().parse().ok()?,
        end: end.trim().parse().ok()?,
        total,
    })
}

pub fn parse_unsatisfied_total(value: &str) -> Option<u64> {
    match parse_content_range(value)? {
        ContentRange::Satisfied { total } | ContentRange::Range { total, .. } => Some(total),
    }
}

fn authority(url: &Url) -> Option<(String, Option<u16>)> {
    url.host_str()
        .map(|host| (host.to_ascii_lowercase(), url.port_or_known_default()))
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

/// Rewrites a source URL onto the configured mirror base while keeping the
/// pinned path. The digest still comes from the manifest, never the mirror.
pub fn mirror_url(base: &str, source: &str) -> Result<Url, ModelError> {
    let mut mirror =
        Url::parse(base).map_err(|_| ModelError::NetworkOffline("invalid mirror URL".into()))?;
    let source =
        Url::parse(source).map_err(|_| ModelError::NetworkOffline("invalid source URL".into()))?;
    if mirror.scheme() != "https" {
        return Err(ModelError::NetworkOffline(
            "mirror base must be HTTPS".to_string(),
        ));
    }
    let base_path = mirror.path().trim_end_matches('/').to_string();
    let path = format!("{base_path}{}", source.path());
    mirror.set_path(&path);
    mirror.set_query(source.query());
    mirror.set_fragment(None);
    Ok(mirror)
}

/// Removes a quarantined file's directory entry when present.
pub fn remove_if_exists(path: &Path) -> Result<(), ModelError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(ModelError::io(path, source)),
    }
}
