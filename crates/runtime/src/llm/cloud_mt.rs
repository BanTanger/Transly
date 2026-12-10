//! Machine-translation cloud adapters: Google Cloud Translation (Basic v2),
//! Azure Translator (v3), and the keyless Google web and Microsoft Edge
//! endpoints.
//!
//! None of the four services takes a prompt. One `TranslationRequest` becomes
//! 1..N provider requests, each carrying a slice of the batch in request order,
//! and each response maps back to those segments by index. Chunking keeps every
//! request inside the provider's limits, and a per-segment cap refuses an
//! over-long string before a socket exists. The batch is all-or-nothing: a
//! failed or malformed answer returns an error and no partial text.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use transly_core::{
    Digest, EffortLevel, Lang, ProvenanceKind, Protocol, ProviderProfile, TranslationParameters,
    TranslationUsage,
};
use url::Url;

use crate::llm::cloud::{build_client, remote_host, send_with_retries};
use crate::llm::error::{InvalidOutput, LlmError, Origin};
use crate::llm::provider::{push_header, ProviderCredential};
use crate::llm::request::{
    ActualProvenance, CancelToken, Endpoint, TranslatedSegment, TranslationBatch,
    TranslationRequest, TranslationSegment,
};
use crate::llm::MAX_REQUEST_TIMEOUT;

/// Request budgets and the per-segment cap. The keyed protocols come from the
/// public API documents; the two free endpoints come from measured wire
/// behaviour (a 2000-character Edge segment came back truncated).
const GOOGLE_MAX_SEGMENTS: usize = 128;
const GOOGLE_MAX_CHARS: usize = 5_000;
const GOOGLE_MAX_SEGMENT_CHARS: usize = 5_000;
const AZURE_MAX_SEGMENTS: usize = 1_000;
const AZURE_MAX_CHARS: usize = 50_000;
const AZURE_MAX_SEGMENT_CHARS: usize = 50_000;
const GOOGLE_WEB_MAX_SEGMENTS: usize = 128;
const GOOGLE_WEB_MAX_CHARS: usize = 5_000;
const GOOGLE_WEB_MAX_SEGMENT_CHARS: usize = 5_000;
const EDGE_MAX_SEGMENTS: usize = 1_000;
const EDGE_MAX_CHARS: usize = 50_000;
const EDGE_MAX_SEGMENT_CHARS: usize = 1_000;

/// The free Edge endpoint refuses a request without a browser user agent.
const EDGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) Chrome/153.0.0.0 Safari/537.36 Edg/153.0.0.0";

/// No prompt runs here, but provenance still names the request shape that ran.
pub(crate) const TEMPLATE_VERSION: &str = "transly.mt.v1";

#[derive(Serialize)]
struct GoogleBody<'a> {
    q: Vec<&'a str>,
    target: &'a str,
    format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
}

#[derive(Serialize)]
struct AzureItem<'a> {
    text: &'a str,
}

#[derive(Deserialize)]
struct GoogleResponse {
    data: GoogleData,
}

#[derive(Deserialize)]
struct GoogleData {
    translations: Vec<GoogleTranslation>,
}

#[derive(Deserialize)]
struct GoogleTranslation {
    #[serde(rename = "translatedText")]
    translated_text: String,
}

#[derive(Deserialize)]
struct AzureResponse {
    translations: Vec<AzureTranslation>,
}

#[derive(Deserialize)]
struct AzureTranslation {
    text: String,
}

#[derive(Deserialize)]
struct EdgeEntry {
    translations: Vec<EdgeTranslation>,
}

#[derive(Deserialize)]
struct EdgeTranslation {
    text: String,
}

/// Translate one batch with the profile's machine-translation protocol.
pub(crate) fn translate(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    request: &TranslationRequest,
    cancel: &CancelToken,
) -> Result<TranslationBatch, LlmError> {
    let model_label = profile
        .models
        .translate
        .as_ref()
        .ok_or(LlmError::InvalidRequest(
            "cloud profile has no translate model",
        ))?
        .as_str()
        .to_owned();
    let base = profile
        .base_url
        .as_deref()
        .ok_or(LlmError::InvalidRequest("cloud profile has no base url"))?;
    let protocol = profile.protocol;
    // The keyed protocols need a secret before the URL or headers exist; the
    // two free endpoints take none and ignore whatever the caller resolved.
    let (url, headers, max_segments, max_chars, max_segment_chars) = match protocol {
        Protocol::GoogleTranslate => (
            google_url(base, required_credential(credential)?.secret())?,
            google_headers(),
            GOOGLE_MAX_SEGMENTS,
            GOOGLE_MAX_CHARS,
            GOOGLE_MAX_SEGMENT_CHARS,
        ),
        Protocol::AzureTranslator => (
            azure_url(base, request)?,
            azure_headers(profile, required_credential(credential)?)?,
            AZURE_MAX_SEGMENTS,
            AZURE_MAX_CHARS,
            AZURE_MAX_SEGMENT_CHARS,
        ),
        Protocol::GoogleWeb => (
            google_web_url(base, request)?,
            Vec::new(),
            GOOGLE_WEB_MAX_SEGMENTS,
            GOOGLE_WEB_MAX_CHARS,
            GOOGLE_WEB_MAX_SEGMENT_CHARS,
        ),
        Protocol::MicrosoftEdge => (
            edge_url(base, request)?,
            edge_headers(),
            EDGE_MAX_SEGMENTS,
            EDGE_MAX_CHARS,
            EDGE_MAX_SEGMENT_CHARS,
        ),
        _ => return Err(LlmError::UnsupportedProtocol),
    };
    let method = if protocol == Protocol::GoogleWeb {
        reqwest::Method::GET
    } else {
        reqwest::Method::POST
    };

    // A provider rejects the entire request when one string is over its
    // character budget, and `chunks` never splits a source segment. Refuse
    // before a socket exists so the Job gets a typed, deterministic failure
    // instead of an HTTP 400.
    if request
        .segments
        .iter()
        .any(|segment| segment.source_text.chars().count() > max_segment_chars)
    {
        return Err(LlmError::InvalidRequest(
            "a segment is longer than the provider's per-segment character limit",
        ));
    }

    let timeout = Duration::from_millis(u64::from(profile.transport.timeout_ms.max(1)))
        .min(MAX_REQUEST_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let client = build_client(timeout)?;
    let mut segments = Vec::with_capacity(request.segments.len());
    for chunk in chunks(&request.segments, max_segments, max_chars) {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        // The keyless Google endpoint carries the batch in the query string,
        // one `q` per segment; the other three carry it in a JSON body.
        let mut request_url = url.clone();
        if protocol == Protocol::GoogleWeb {
            let mut query = request_url.query_pairs_mut();
            for segment in chunk {
                query.append_pair("q", &segment.source_text);
            }
        }
        let body = request_body(protocol, request, chunk)?;
        let reply = send_with_retries(
            &client,
            method.clone(),
            request_url,
            headers.clone(),
            body,
            deadline,
            profile.transport.max_retries,
            cancel,
        )?;
        // 401 is a bad or missing key — but only where a key exists. The
        // keyless endpoints answer 401 when they block a client, so blaming a
        // credential nobody sent would send the user to the wrong setting.
        // Both services also answer 403 for an exhausted quota or a disabled
        // API, so that stays a request failure either way.
        if reply.status == 401 && protocol.requires_credential() {
            return Err(LlmError::CredentialRejected);
        }
        if !(200..300).contains(&reply.status) {
            return Err(LlmError::CloudStatus(reply.status));
        }
        let texts = parse_translations(protocol, &reply.body, chunk.len())?;
        for (segment, text) in chunk.iter().zip(texts) {
            segments.push(TranslatedSegment {
                segment_id: segment.segment_id.clone(),
                text,
            });
        }
    }

    Ok(TranslationBatch {
        segments,
        provenance: ActualProvenance {
            provider_profile_id: profile.id.clone(),
            provider_profile_revision: profile.revision,
            provider_kind: ProvenanceKind::Cloud,
            protocol,
            model_label,
            model_asset_id: None,
            runtime_version: None,
            endpoint: Endpoint::Remote(remote_host(&url)),
            parameters: TranslationParameters {
                temperature: 0.0,
                top_p: None,
                top_k: None,
                thinking: false,
                effort: EffortLevel::None,
            },
            usage: TranslationUsage {
                input_tokens: None,
                output_tokens: None,
            },
            prompt_template_version: TEMPLATE_VERSION.to_owned(),
            prompt_template_sha256: template_sha256(protocol),
        },
    })
}

/// SHA-256 of the fixed request skeleton. A provenance line can then tell a
/// protocol change from a model change.
fn template_sha256(protocol: Protocol) -> Digest {
    let skeleton = format!("{}|{}", protocol.as_str(), TEMPLATE_VERSION);
    let mut hasher = Sha256::new();
    hasher.update(skeleton.as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    Digest::of_hex(&hex).expect("sha256 hex is a valid digest")
}

/// Accepts a root, the full path, or a trailing slash. HTTPS is required except
/// on loopback, where a fault-injection listener is legitimate.
fn checked_url(full: &str) -> Result<Url, LlmError> {
    let url = Url::parse(full).map_err(|_| LlmError::InvalidBaseUrl)?;
    match url.scheme() {
        "https" => {}
        "http" => {
            let host = url.host_str().unwrap_or_default();
            if host != "127.0.0.1" && host != "::1" && host != "localhost" {
                return Err(LlmError::InvalidBaseUrl);
            }
        }
        _ => return Err(LlmError::InvalidBaseUrl),
    }
    Ok(url)
}

fn google_url(base: &str, key: &str) -> Result<Url, LlmError> {
    let base = base.trim().trim_end_matches('/');
    let full = if base.ends_with("/language/translate/v2") {
        base.to_owned()
    } else {
        format!("{base}/language/translate/v2")
    };
    let mut url = checked_url(&full)?;
    url.query_pairs_mut().append_pair("key", key);
    Ok(url)
}

fn azure_url(base: &str, request: &TranslationRequest) -> Result<Url, LlmError> {
    let base = base.trim().trim_end_matches('/');
    let full = if base.ends_with("/translate") {
        base.to_owned()
    } else {
        format!("{base}/translate")
    };
    let mut url = checked_url(&full)?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("api-version", "3.0");
        query.append_pair("to", request.target_lang.as_str());
        if !request.source_lang.is_unknown() {
            query.append_pair("from", request.source_lang.as_str());
        }
    }
    Ok(url)
}

/// A keyed protocol refuses to build a request without a non-empty secret.
fn required_credential(
    credential: Option<&ProviderCredential>,
) -> Result<&ProviderCredential, LlmError> {
    credential
        .filter(|credential| !credential.is_empty())
        .ok_or(LlmError::MissingCredential)
}

/// The free Google endpoint names the source, the target and one `q` per
/// segment in the query string. `sl=auto` lets the endpoint detect the source.
fn google_web_url(base: &str, request: &TranslationRequest) -> Result<Url, LlmError> {
    let mut url = checked_url(base.trim().trim_end_matches('/'))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("client", "dict-chrome-ex");
        query.append_pair(
            "sl",
            if request.source_lang.is_unknown() {
                "auto"
            } else {
                google_lang(&request.source_lang)
            },
        );
        query.append_pair("tl", google_lang(&request.target_lang));
    }
    Ok(url)
}

/// The free Edge endpoint takes the target as-is and refuses `from=auto`, so an
/// unknown source omits the parameter entirely.
fn edge_url(base: &str, request: &TranslationRequest) -> Result<Url, LlmError> {
    let mut url = checked_url(base.trim().trim_end_matches('/'))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("to", request.target_lang.as_str());
        query.append_pair("isEnterpriseClient", "false");
        if !request.source_lang.is_unknown() {
            query.append_pair("from", request.source_lang.as_str());
        }
    }
    Ok(url)
}

fn edge_headers() -> Vec<(&'static str, String)> {
    vec![
        ("content-type", "application/json".to_owned()),
        ("user-agent", EDGE_USER_AGENT.to_owned()),
    ]
}

/// Google's v2 language table has no `zh-Hans` / `zh-Hant`; Azure accepts both.
fn google_lang(lang: &Lang) -> &str {
    match lang.as_str() {
        "zh-Hans" => "zh-CN",
        "zh-Hant" => "zh-TW",
        other => other,
    }
}

fn google_headers() -> Vec<(&'static str, String)> {
    vec![("content-type", "application/json".to_owned())]
}

fn azure_headers(
    profile: &ProviderProfile,
    credential: &ProviderCredential,
) -> Result<Vec<(&'static str, String)>, LlmError> {
    let mut headers = Vec::new();
    push_header(&mut headers, "content-type", "application/json")?;
    push_header(
        &mut headers,
        "Ocp-Apim-Subscription-Key",
        credential.secret(),
    )?;
    if let Some(region) = &profile.headers.subscription_region {
        push_header(&mut headers, "Ocp-Apim-Subscription-Region", region)?;
    }
    Ok(headers)
}

fn request_body(
    protocol: Protocol,
    request: &TranslationRequest,
    chunk: &[TranslationSegment],
) -> Result<Vec<u8>, LlmError> {
    let body = match protocol {
        // Everything already sits in the query string.
        Protocol::GoogleWeb => return Ok(Vec::new()),
        Protocol::GoogleTranslate => serde_json::to_vec(&GoogleBody {
            q: chunk
                .iter()
                .map(|segment| segment.source_text.as_str())
                .collect(),
            target: google_lang(&request.target_lang),
            format: "text",
            source: if request.source_lang.is_unknown() {
                None
            } else {
                Some(google_lang(&request.source_lang))
            },
        }),
        Protocol::AzureTranslator => serde_json::to_vec(
            &chunk
                .iter()
                .map(|segment| AzureItem {
                    text: segment.source_text.as_str(),
                })
                .collect::<Vec<_>>(),
        ),
        Protocol::MicrosoftEdge => serde_json::to_vec(
            &chunk
                .iter()
                .map(|segment| segment.source_text.as_str())
                .collect::<Vec<_>>(),
        ),
        _ => return Err(LlmError::UnsupportedProtocol),
    };
    body.map_err(|_| LlmError::Runtime("cloud request encoding"))
}

fn parse_translations(
    protocol: Protocol,
    body: &[u8],
    expected: usize,
) -> Result<Vec<String>, LlmError> {
    let texts: Vec<String> = match protocol {
        Protocol::GoogleTranslate => serde_json::from_slice::<GoogleResponse>(body)
            .map_err(|_| not_json())?
            .data
            .translations
            .into_iter()
            .map(|translation| translation.translated_text)
            .collect(),
        Protocol::AzureTranslator => serde_json::from_slice::<Vec<AzureResponse>>(body)
            .map_err(|_| not_json())?
            .into_iter()
            .map(|entry| {
                entry
                    .translations
                    .into_iter()
                    .next()
                    .map(|translation| translation.text)
                    .unwrap_or_default()
            })
            .collect(),
        // Measured shapes: `["你好","早上好"]` with an explicit source and
        // `[["你好","ja"],["早上好","fr"]]` with `sl=auto`. The text is the
        // first element of each entry either way.
        Protocol::GoogleWeb => {
            let entries = serde_json::from_slice::<Vec<serde_json::Value>>(body)
                .map_err(|_| not_json())?;
            let mut texts = Vec::with_capacity(entries.len());
            for entry in entries {
                let text = match entry {
                    serde_json::Value::String(text) => text,
                    serde_json::Value::Array(parts) => parts
                        .first()
                        .and_then(|part| part.as_str())
                        .map(str::to_owned)
                        .ok_or_else(not_json)?,
                    _ => return Err(not_json()),
                };
                texts.push(text);
            }
            texts
        }
        Protocol::MicrosoftEdge => serde_json::from_slice::<Vec<EdgeEntry>>(body)
            .map_err(|_| not_json())?
            .into_iter()
            .map(|entry| {
                entry
                    .translations
                    .into_iter()
                    .next()
                    .map(|translation| translation.text)
                    .unwrap_or_default()
            })
            .collect(),
        _ => return Err(LlmError::UnsupportedProtocol),
    };
    if texts.len() != expected {
        return Err(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::MissingTranslations,
        });
    }
    if texts.iter().any(|text| text.trim().is_empty()) {
        return Err(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::EmptyText,
        });
    }
    Ok(texts)
}

fn not_json() -> LlmError {
    LlmError::InvalidOutput {
        origin: Origin::Cloud,
        invalid: InvalidOutput::NotJson,
    }
}

/// Split the batch into consecutive request-sized slices. `translate` refuses a
/// segment over the character budget before this runs, so every slice is legal
/// and a source segment is never split across requests.
fn chunks(
    segments: &[TranslationSegment],
    max_segments: usize,
    max_chars: usize,
) -> Vec<&[TranslationSegment]> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut count = 0;
    let mut chars = 0;
    for (index, segment) in segments.iter().enumerate() {
        let size = segment.source_text.chars().count();
        if count > 0 && (count + 1 > max_segments || chars + size > max_chars) {
            chunks.push(&segments[start..index]);
            start = index;
            count = 0;
            chars = 0;
        }
        count += 1;
        chars += size;
    }
    if start < segments.len() {
        chunks.push(&segments[start..]);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
    use std::thread;

    use serde_json::json;
    use transly_core::{ContextMode, Id, Quality};

    use super::*;
    use crate::llm::error::TransportFailure;

    const PROFILE_ID: &str = "019ba100-0000-7000-8000-000000000001";
    const JOB_ID: &str = "019ba100-0000-7000-8000-0000000000ff";

    struct Captured {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl Captured {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }

        fn query(&self, name: &str) -> Option<String> {
            let url = Url::parse(&format!("http://fixture{}", self.target)).ok()?;
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        }

        fn queries(&self, name: &str) -> Vec<String> {
            let Ok(url) = Url::parse(&format!("http://fixture{}", self.target)) else {
                return Vec::new();
            };
            url.query_pairs()
                .filter(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .collect()
        }
    }

    /// A loopback server that answers a fixed sequence of responses and records
    /// every request it saw.
    struct Fixture {
        address: SocketAddr,
        captured: thread::JoinHandle<Vec<Captured>>,
    }

    impl Fixture {
        fn start(responses: Vec<(u16, String)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
            let address = listener.local_addr().expect("local addr");
            let captured = thread::spawn(move || {
                let mut captured = Vec::new();
                for (status, body) in responses {
                    let (mut stream, _) = listener.accept().expect("accept");
                    captured.push(read_request(&mut stream));
                    let reason = if status == 200 { "OK" } else { "ERROR" };
                    let response = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).expect("write response");
                    stream.flush().ok();
                    stream.shutdown(Shutdown::Both).ok();
                }
                captured
            });
            Self { address, captured }
        }

        fn base(&self) -> String {
            format!("http://{}", self.address)
        }

        fn join(self) -> Vec<Captured> {
            self.captured.join().expect("server thread")
        }
    }

    fn read_request(stream: &mut TcpStream) -> Captured {
        let mut data = Vec::new();
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            if let Some(position) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            let read = stream.read(&mut chunk).expect("read request");
            assert!(read > 0, "connection closed before headers");
            data.extend_from_slice(&chunk[..read]);
        };
        let head = String::from_utf8_lossy(&data[..header_end]).to_string();
        let mut content_length = 0usize;
        for line in head.split("\r\n").skip(1) {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().expect("content length");
                }
            }
        }
        while data.len() < header_end + content_length {
            let read = stream.read(&mut chunk).expect("read body");
            assert!(read > 0, "connection closed before body");
            data.extend_from_slice(&chunk[..read]);
        }
        let mut lines = head.split("\r\n");
        let mut request_line = lines.next().expect("request line").split_whitespace();
        let method = request_line.next().expect("method").to_owned();
        let target = request_line.next().expect("target").to_owned();
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        let body = String::from_utf8_lossy(&data[header_end..header_end + content_length])
            .to_string();
        Captured {
            method,
            target,
            headers,
            body,
        }
    }

    fn id(value: &str) -> Id {
        Id::try_from(value.to_owned()).expect("id")
    }

    fn lang(value: &str) -> Lang {
        Lang::try_from(value.to_owned()).expect("lang")
    }

    fn provider_profile(protocol: Protocol, base_url: &str, region: Option<&str>) -> ProviderProfile {
        serde_json::from_value(json!({
            "id": PROFILE_ID,
            "name": "mt",
            "kind": "cloud",
            "revision": 3,
            "enabled": true,
            "protocol": protocol.as_str(),
            "base_url": base_url,
            "api_key_ref": if protocol.requires_credential() {
                Some(format!("provider/{PROFILE_ID}"))
            } else {
                None
            },
            "auth_style": if protocol == Protocol::GoogleTranslate {
                "query-key"
            } else if protocol.requires_credential() {
                "x-api-key"
            } else {
                "none"
            },
            "model_ref": null,
            "models": {"translate": "nmt", "structured": null, "fast": null, "vision": null},
            "capabilities": {
                "stream": false,
                "json_object": false,
                "json_schema": false,
                "thinking_toggle": false,
                "effort_levels": [],
                "vision": false,
                "max_context": null
            },
            "pricing": {"input": null, "output": null, "cache_read": null, "currency": "USD"},
            "limits": {"rpm": null, "tpm": null, "concurrency": null, "rpd": null},
            "defaults": {
                "temperature": 0.0,
                "max_tokens": 1024,
                "thinking": false,
                "effort": "none",
                "response_format": "none"
            },
            "transport": {"timeout_ms": 5000, "max_retries": 0, "proxy_ref": null},
            "headers": {
                "HTTP-Referer": null,
                "X-Title": null,
                "Ocp-Apim-Subscription-Region": region
            },
            "runtime": null,
            "created_at": "2026-12-05T00:00:00.000Z",
            "updated_at": "2026-12-05T00:00:00.000Z"
        }))
        .expect("canonical profile")
    }

    fn translation_request(source: &str, target: &str, texts: &[&str]) -> TranslationRequest {
        TranslationRequest {
            job_id: id(JOB_ID),
            generation: 1,
            source_lang: lang(source),
            target_lang: lang(target),
            quality: Quality::Standard,
            context_mode: ContextMode::SentenceWindow,
            segments: texts
                .iter()
                .enumerate()
                .map(|(index, text)| TranslationSegment {
                    segment_id: id(&format!("019ba100-0000-7000-8000-{index:012}")),
                    source_text: (*text).to_owned(),
                    source_revision: 1,
                    context: Vec::new(),
                })
                .collect(),
            glossary: Vec::new(),
        }
    }

    fn google_response(texts: &[String]) -> String {
        let translations: Vec<serde_json::Value> = texts
            .iter()
            .map(|text| json!({ "translatedText": text }))
            .collect();
        json!({ "data": { "translations": translations } }).to_string()
    }

    fn azure_response(texts: &[&str]) -> String {
        let entries: Vec<serde_json::Value> = texts
            .iter()
            .map(|text| json!({ "translations": [{ "text": text, "to": "zh-Hans" }] }))
            .collect();
        serde_json::Value::Array(entries).to_string()
    }

    #[test]
    fn google_request_carries_the_key_and_maps_the_target_and_order() {
        let fixture = Fixture::start(vec![(
            200,
            google_response(&["你好".to_owned(), "世界".to_owned()]),
        )]);
        let profile = provider_profile(
            Protocol::GoogleTranslate,
            &format!("{}/language/translate/v2", fixture.base()),
            None,
        );
        let credential = ProviderCredential::new("AIza-test-key");
        let request = translation_request("ja", "zh-Hans", &["こんにちは", "世界"]);

        let batch = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect("google batch");
        let sent = fixture.join();

        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "POST");
        assert_eq!(sent[0].target.split('?').next(), Some("/language/translate/v2"));
        assert_eq!(sent[0].query("key").as_deref(), Some("AIza-test-key"));
        let body: serde_json::Value = serde_json::from_str(&sent[0].body).expect("json body");
        assert_eq!(body["q"], json!(["こんにちは", "世界"]));
        assert_eq!(body["target"], "zh-CN");
        assert_eq!(body["source"], "ja");
        assert_eq!(body["format"], "text");

        assert_eq!(batch.segments.len(), 2);
        assert_eq!(batch.segments[0].segment_id, request.segments[0].segment_id);
        assert_eq!(batch.segments[0].text, "你好");
        assert_eq!(batch.segments[1].segment_id, request.segments[1].segment_id);
        assert_eq!(batch.segments[1].text, "世界");
        assert_eq!(batch.provenance.protocol, Protocol::GoogleTranslate);
        assert_eq!(batch.provenance.model_label, "nmt");
        assert_eq!(batch.provenance.provider_profile_revision, 3);
        assert_eq!(
            batch.provenance.prompt_template_version,
            "transly.mt.v1"
        );
        assert_eq!(batch.provenance.usage.input_tokens, None);
        assert_eq!(
            batch.provenance.endpoint,
            Endpoint::Remote(fixture_address(&profile))
        );
    }

    fn fixture_address(profile: &ProviderProfile) -> String {
        remote_host(&Url::parse(profile.base_url.as_deref().expect("base url")).expect("url"))
    }

    #[test]
    fn google_omits_the_source_for_an_unknown_language() {
        let fixture = Fixture::start(vec![(200, google_response(&["hello".to_owned()]))]);
        let profile = provider_profile(Protocol::GoogleTranslate, &fixture.base(), None);
        let credential = ProviderCredential::new("AIza-test-key");
        let request = translation_request("und", "zh-Hant", &["hello"]);

        translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect("google batch");
        let sent = fixture.join();

        let body: serde_json::Value = serde_json::from_str(&sent[0].body).expect("json body");
        assert!(body.get("source").is_none(), "source must be omitted");
        assert_eq!(body["target"], "zh-TW");
        assert!(sent[0].target.starts_with("/language/translate/v2?"));
    }

    #[test]
    fn azure_request_carries_the_key_region_and_language_query() {
        let fixture = Fixture::start(vec![(200, azure_response(&["你好"]))]);
        let profile = provider_profile(
            Protocol::AzureTranslator,
            &fixture.base(),
            Some("eastasia"),
        );
        let credential = ProviderCredential::new("azure-key-value");
        let request = translation_request("ja", "zh-Hans", &["こんにちは"]);

        let batch = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect("azure batch");
        let sent = fixture.join();

        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "POST");
        assert!(
            sent[0].target.starts_with("/translate?"),
            "path must be appended: {}",
            sent[0].target
        );
        assert_eq!(sent[0].query("api-version").as_deref(), Some("3.0"));
        assert_eq!(sent[0].query("to").as_deref(), Some("zh-Hans"));
        assert_eq!(sent[0].query("from").as_deref(), Some("ja"));
        assert_eq!(
            sent[0].header("ocp-apim-subscription-key"),
            Some("azure-key-value")
        );
        assert_eq!(
            sent[0].header("ocp-apim-subscription-region"),
            Some("eastasia")
        );
        let body: serde_json::Value = serde_json::from_str(&sent[0].body).expect("json body");
        assert_eq!(body, json!([{ "text": "こんにちは" }]));

        assert_eq!(batch.segments.len(), 1);
        assert_eq!(batch.segments[0].text, "你好");
        assert_eq!(batch.provenance.protocol, Protocol::AzureTranslator);
    }

    #[test]
    fn a_google_batch_over_the_segment_limit_is_split_and_keeps_the_order() {
        let texts = vec!["a"; 129];
        let first: Vec<String> = (0..128).map(|index| format!("t{index}")).collect();
        let fixture = Fixture::start(vec![
            (200, google_response(&first)),
            (200, google_response(&["t128".to_owned()])),
        ]);
        let profile = provider_profile(Protocol::GoogleTranslate, &fixture.base(), None);
        let credential = ProviderCredential::new("AIza-test-key");
        let request = translation_request("ja", "zh-Hans", &texts);

        let batch = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect("split google batch");
        let sent = fixture.join();

        assert_eq!(sent.len(), 2);
        let first_body: serde_json::Value = serde_json::from_str(&sent[0].body).expect("json");
        let second_body: serde_json::Value = serde_json::from_str(&sent[1].body).expect("json");
        assert_eq!(first_body["q"].as_array().expect("q").len(), 128);
        assert_eq!(second_body["q"].as_array().expect("q").len(), 1);

        assert_eq!(batch.segments.len(), 129);
        for (index, segment) in batch.segments.iter().enumerate() {
            assert_eq!(segment.segment_id, request.segments[index].segment_id);
            assert_eq!(segment.text, format!("t{index}"));
        }
    }

    #[test]
    fn a_keyless_route_does_not_blame_a_credential_for_401() {
        let fixture = Fixture::start(vec![(401, String::new())]);
        let profile = provider_profile(Protocol::MicrosoftEdge, &fixture.base(), None);
        let request = translation_request("ja", "zh-Hans", &["a"]);

        let error = translate(&profile, None, &request, &CancelToken::new())
            .expect_err("a keyless endpoint answers 401 when it blocks a client");
        assert!(matches!(error, LlmError::CloudStatus(401)), "{error:?}");
        fixture.join();
    }

    #[test]
    fn rejected_and_malformed_answers_are_typed_failures() {
        let fixture = Fixture::start(vec![(401, String::new())]);
        let profile = provider_profile(Protocol::GoogleTranslate, &fixture.base(), None);
        let credential = ProviderCredential::new("AIza-test-key");
        let request = translation_request("ja", "zh-Hans", &["a"]);
        let error = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect_err("401");
        assert!(matches!(error, LlmError::CredentialRejected));
        fixture.join();

        let fixture = Fixture::start(vec![(403, String::new())]);
        let profile = provider_profile(Protocol::GoogleTranslate, &fixture.base(), None);
        let error = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect_err("403 is a quota or API-state failure, not a bad key");
        assert!(matches!(error, LlmError::CloudStatus(403)));
        fixture.join();

        let fixture = Fixture::start(vec![(200, google_response(&["only".to_owned()]))]);
        let profile = provider_profile(Protocol::GoogleTranslate, &fixture.base(), None);
        let request = translation_request("ja", "zh-Hans", &["a", "b"]);
        let error = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect_err("count mismatch");
        assert!(matches!(
            error,
            LlmError::InvalidOutput {
                origin: Origin::Cloud,
                invalid: InvalidOutput::MissingTranslations,
            }
        ));
        fixture.join();
    }

    #[test]
    fn a_missing_credential_is_refused_before_any_request() {
        let profile = provider_profile(Protocol::GoogleTranslate, "https://example.com", None);
        let request = translation_request("ja", "zh-Hans", &["a"]);
        let error = translate(&profile, None, &request, &CancelToken::new())
            .expect_err("missing credential");
        assert!(matches!(error, LlmError::MissingCredential));
    }

    #[test]
    fn a_segment_over_the_character_budget_is_refused_before_any_request() {
        let fixture = Fixture::start(Vec::new());
        let profile = provider_profile(Protocol::GoogleTranslate, &fixture.base(), None);
        let credential = ProviderCredential::new("AIza-test-key");
        let over_budget = "a".repeat(GOOGLE_MAX_CHARS + 1);
        let request = translation_request("en", "zh-Hans", &[over_budget.as_str()]);
        let error = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect_err("one segment over the google budget");
        // Without the guard this batch reaches the socket and fails as a
        // transport error, or (with a live provider) as an HTTP 400.
        assert!(matches!(error, LlmError::InvalidRequest(_)), "{error:?}");
        fixture.join();

        // The same length sits inside the Azure budget.
        let fixture = Fixture::start(vec![(
            200,
            azure_response(&["translated"]),
        )]);
        let profile = provider_profile(Protocol::AzureTranslator, &fixture.base(), None);
        let request = translation_request("en", "zh-Hans", &[over_budget.as_str()]);
        let batch = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect("azure accepts a 5001-character segment");
        assert_eq!(fixture.join().len(), 1);
        assert_eq!(batch.segments.len(), 1);
    }

    #[test]
    fn google_web_carries_the_batch_in_the_query_and_keeps_the_order() {
        let fixture = Fixture::start(vec![(200, json!(["你好", "早上好"]).to_string())]);
        let profile = provider_profile(Protocol::GoogleWeb, &fixture.base(), None);
        let request = translation_request("ja", "zh-Hans", &["こんにちは", "おはよう"]);

        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("google-web batch");
        let sent = fixture.join();

        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "GET");
        assert_eq!(sent[0].target.split('?').next(), Some("/"));
        assert_eq!(sent[0].query("client").as_deref(), Some("dict-chrome-ex"));
        assert_eq!(sent[0].query("sl").as_deref(), Some("ja"));
        assert_eq!(sent[0].query("tl").as_deref(), Some("zh-CN"));
        assert_eq!(sent[0].query("key"), None, "the free endpoint takes no key");
        assert_eq!(sent[0].queries("q"), vec!["こんにちは", "おはよう"]);
        assert_eq!(sent[0].body, "");

        assert_eq!(batch.segments.len(), 2);
        assert_eq!(batch.segments[0].segment_id, request.segments[0].segment_id);
        assert_eq!(batch.segments[0].text, "你好");
        assert_eq!(batch.segments[1].segment_id, request.segments[1].segment_id);
        assert_eq!(batch.segments[1].text, "早上好");
        assert_eq!(batch.provenance.protocol, Protocol::GoogleWeb);
        assert_eq!(batch.provenance.model_label, "nmt");
        assert_eq!(
            batch.provenance.endpoint,
            Endpoint::Remote(fixture_address(&profile))
        );
    }

    #[test]
    fn google_web_asks_for_auto_detection_and_reads_the_nested_shape() {
        let fixture = Fixture::start(vec![(
            200,
            json!([["你好", "ja"], ["早上好", "fr"]]).to_string(),
        )]);
        let profile = provider_profile(Protocol::GoogleWeb, &fixture.base(), None);
        let request = translation_request("und", "zh-Hant", &["こんにちは", "Bonjour"]);

        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("google-web auto batch");
        let sent = fixture.join();

        assert_eq!(sent[0].query("sl").as_deref(), Some("auto"));
        assert_eq!(sent[0].query("tl").as_deref(), Some("zh-TW"));
        assert_eq!(
            batch
                .segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>(),
            vec!["你好", "早上好"]
        );
    }

    #[test]
    fn google_web_count_mismatch_is_a_typed_failure() {
        let fixture = Fixture::start(vec![(200, json!(["only"]).to_string())]);
        let profile = provider_profile(Protocol::GoogleWeb, &fixture.base(), None);
        let request = translation_request("ja", "zh-Hans", &["a", "b"]);

        let error = translate(&profile, None, &request, &CancelToken::new())
            .expect_err("count mismatch");
        assert!(matches!(
            error,
            LlmError::InvalidOutput {
                origin: Origin::Cloud,
                invalid: InvalidOutput::MissingTranslations,
            }
        ));
        fixture.join();
    }

    #[test]
    fn google_web_refuses_an_over_budget_segment_before_any_request() {
        let fixture = Fixture::start(Vec::new());
        let profile = provider_profile(Protocol::GoogleWeb, &fixture.base(), None);
        let over_budget = "a".repeat(GOOGLE_WEB_MAX_SEGMENT_CHARS + 1);
        let request = translation_request("en", "zh-Hans", &[over_budget.as_str()]);

        let error = translate(&profile, None, &request, &CancelToken::new())
            .expect_err("one segment over the free google budget");
        assert!(matches!(error, LlmError::InvalidRequest(_)), "{error:?}");
        assert!(fixture.join().is_empty(), "no request may reach the socket");
    }

    #[test]
    fn edge_posts_the_batch_as_a_json_array_with_the_language_query() {
        let fixture = Fixture::start(vec![(
            200,
            json!([
                { "translations": [{ "text": "你好，世界", "to": "zh-Hans" }] },
                { "translations": [{ "text": "早上好", "to": "zh-Hans" }] },
            ])
            .to_string(),
        )]);
        let profile = provider_profile(Protocol::MicrosoftEdge, &fixture.base(), None);
        let request = translation_request("ja", "zh-Hans", &["こんにちは、世界", "おはよう"]);

        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("edge batch");
        let sent = fixture.join();

        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "POST");
        assert_eq!(sent[0].query("to").as_deref(), Some("zh-Hans"));
        assert_eq!(sent[0].query("from").as_deref(), Some("ja"));
        assert_eq!(sent[0].query("isEnterpriseClient").as_deref(), Some("false"));
        assert_eq!(sent[0].header("content-type"), Some("application/json"));
        assert!(
            sent[0]
                .header("user-agent")
                .unwrap_or_default()
                .contains("Edg/"),
            "the free endpoint needs the Edge user agent"
        );
        let body: serde_json::Value = serde_json::from_str(&sent[0].body).expect("json body");
        assert_eq!(body, json!(["こんにちは、世界", "おはよう"]));

        assert_eq!(batch.segments.len(), 2);
        assert_eq!(batch.segments[0].text, "你好，世界");
        assert_eq!(batch.segments[1].text, "早上好");
        assert_eq!(batch.provenance.protocol, Protocol::MicrosoftEdge);
    }

    #[test]
    fn edge_omits_from_for_an_unknown_source() {
        let fixture = Fixture::start(vec![(
            200,
            json!([{ "translations": [{ "text": "你好" }] }]).to_string(),
        )]);
        let profile = provider_profile(Protocol::MicrosoftEdge, &fixture.base(), None);
        let request = translation_request("und", "zh-Hans", &["hello"]);

        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("edge auto batch");
        let sent = fixture.join();

        assert_eq!(sent[0].query("from"), None, "from=auto answers 400");
        assert_eq!(sent[0].query("to").as_deref(), Some("zh-Hans"));
        assert_eq!(batch.segments[0].text, "你好");
    }

    #[test]
    fn edge_caps_a_segment_at_one_thousand_characters() {
        let fixture = Fixture::start(Vec::new());
        let profile = provider_profile(Protocol::MicrosoftEdge, &fixture.base(), None);
        let over_budget = "a".repeat(EDGE_MAX_SEGMENT_CHARS + 1);
        let request = translation_request("en", "zh-Hans", &[over_budget.as_str()]);

        let error = translate(&profile, None, &request, &CancelToken::new())
            .expect_err("a 1001-character segment is over the measured budget");
        assert!(matches!(error, LlmError::InvalidRequest(_)), "{error:?}");
        assert!(fixture.join().is_empty(), "no request may reach the socket");

        let fixture = Fixture::start(vec![(
            200,
            json!([{ "translations": [{ "text": "translated" }] }]).to_string(),
        )]);
        let profile = provider_profile(Protocol::MicrosoftEdge, &fixture.base(), None);
        let at_budget = "a".repeat(EDGE_MAX_SEGMENT_CHARS);
        let request = translation_request("en", "zh-Hans", &[at_budget.as_str()]);
        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("a 1000-character segment is accepted");
        assert_eq!(fixture.join().len(), 1);
        assert_eq!(batch.segments[0].text, "translated");
    }

    #[test]
    #[ignore = "hits the live public endpoint"]
    fn google_web_translates_against_the_live_endpoint() {
        let mut profile = provider_profile(
            Protocol::GoogleWeb,
            "https://clients5.google.com/translate_a/t",
            None,
        );
        profile.transport.timeout_ms = 20_000;
        let request = translation_request("en", "zh-Hans", &["Hello, world."]);

        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("live google-web batch");
        assert_eq!(batch.segments.len(), 1);
        assert!(!batch.segments[0].text.trim().is_empty());
        println!("google-web: {}", batch.segments[0].text);
    }

    #[test]
    #[ignore = "hits the live public endpoint"]
    fn edge_translates_against_the_live_endpoint() {
        let mut profile = provider_profile(
            Protocol::MicrosoftEdge,
            "https://edge.microsoft.com/translate/translatetext",
            None,
        );
        profile.transport.timeout_ms = 20_000;
        let request = translation_request("en", "zh-Hans", &["Hello, world."]);

        let batch = translate(&profile, None, &request, &CancelToken::new())
            .expect("live edge batch");
        assert_eq!(batch.segments.len(), 1);
        assert!(!batch.segments[0].text.trim().is_empty());
        println!("microsoft-edge: {}", batch.segments[0].text);
    }

    #[test]
    fn plain_http_off_loopback_is_refused() {
        assert!(matches!(
            google_url("http://example.com", "k"),
            Err(LlmError::InvalidBaseUrl)
        ));
        assert!(google_url("http://127.0.0.1:8787", "k").is_ok());
        assert!(matches!(
            azure_url("http://example.com", &translation_request("ja", "zh-Hans", &["a"])),
            Err(LlmError::InvalidBaseUrl)
        ));
        assert!(azure_url("http://127.0.0.1:8787", &translation_request("ja", "zh-Hans", &["a"])).is_ok());
    }

    #[test]
    fn the_template_hash_separates_the_two_protocols() {
        let google = template_sha256(Protocol::GoogleTranslate);
        let azure = template_sha256(Protocol::AzureTranslator);
        assert_ne!(google, azure);
        assert!(google.to_string().starts_with("sha256:"));
        assert_eq!(google, template_sha256(Protocol::GoogleTranslate));
    }

    #[test]
    fn a_http_status_is_not_replayed_despite_a_retry_budget() {
        let fixture = Fixture::start(vec![(401, String::new())]);
        let mut profile = provider_profile(Protocol::MicrosoftEdge, &fixture.base(), None);
        profile.transport.max_retries = 2;
        let request = translation_request("ja", "zh-Hans", &["a"]);
        let error = translate(&profile, None, &request, &CancelToken::new()).expect_err("401");
        assert!(matches!(error, LlmError::CloudStatus(401)), "{error:?}");
        assert_eq!(fixture.join().len(), 1, "an HTTP status is deterministic, not replayed");
    }

    #[test]
    fn a_connection_refused_is_classified_and_not_a_generic_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let address = listener.local_addr().expect("local addr");
        drop(listener); // closed port: every attempt is refused

        let mut profile =
            provider_profile(Protocol::MicrosoftEdge, &format!("http://{address}"), None);
        profile.transport.max_retries = 2;
        let request = translation_request("ja", "zh-Hans", &["a"]);
        let error = translate(&profile, None, &request, &CancelToken::new()).expect_err("refused");
        assert!(
            matches!(
                error,
                LlmError::Transport {
                    origin: Origin::Cloud,
                    failure: TransportFailure::ConnectionRefused,
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_transient_mid_stream_failure_is_retried_up_to_max_retries() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let address = listener.local_addr().expect("local addr");
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let server = thread::spawn(move || {
            for round in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                counter.fetch_add(1, Ordering::SeqCst);
                read_request(&mut stream);
                if round < 2 {
                    // A 200 status line declaring more bytes than are sent, then
                    // a close: the client's body read fails with an unexpected
                    // EOF, which maps to a transient `Transport` and a retry.
                    let head = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort";
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Both);
                } else {
                    let body = google_response(&["你好".to_owned()]);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len(),
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Both);
                }
            }
        });

        let mut profile = provider_profile(
            Protocol::GoogleTranslate,
            &format!("http://{address}/language/translate/v2"),
            None,
        );
        profile.transport.max_retries = 2;
        let credential = ProviderCredential::new("AIza-test-key");
        let request = translation_request("ja", "zh-Hans", &["こんにちは"]);
        let batch = translate(&profile, Some(&credential), &request, &CancelToken::new())
            .expect("the third attempt succeeds");
        server.join().expect("server");
        assert_eq!(batch.segments[0].text, "你好");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            3,
            "one initial attempt plus max_retries retries"
        );
    }
}
