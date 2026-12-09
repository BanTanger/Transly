//! The cloud adapters: the `anthropic-messages` model turn and the
//! machine-translation protocols.
//!
//! One turn, one POST, no replay. The request is built from the selected
//! profile, bounded by `transport.timeout_ms`, and cancellable. Only text
//! blocks are read: a thinking block never becomes translated text. Nothing from
//! the response body is retained or logged except the parsed usage counts.

use std::io::Read;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::json;
use transly_core::{
    EffortLevel, Protocol, ProvenanceKind, ProviderProfile, TranslationParameters,
    TranslationUsage,
};
use url::Url;

use crate::llm::{cloud_chat, cloud_mt};
use crate::llm::error::{InvalidOutput, LlmError, Origin};
use crate::llm::provider::{auth_headers, ProviderCredential};
use crate::llm::request::{
    ActualProvenance, CancelToken, Endpoint, TranslationBatch, TranslationObserver,
    TranslationRequest,
};
use crate::llm::{json_out, prompt, MAX_REQUEST_TIMEOUT};

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

#[derive(Deserialize)]
struct MessageResponse {
    #[serde(default)]
    content: Vec<TextBlock>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct TextBlock {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct WireUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}

/// Run the batch on the adapter the profile's protocol names.
///
/// `anthropic-messages` answers a JSON object; the machine-translation
/// protocols answer a plain array. Any other protocol is refused before a
/// socket exists.
pub(crate) fn translate(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    request: &TranslationRequest,
    cancel: &CancelToken,
    observer: &mut dyn TranslationObserver,
) -> Result<TranslationBatch, LlmError> {
    match profile.protocol {
        Protocol::AnthropicMessages => {
            anthropic_translate(profile, credential, request, cancel, observer)
        }
        Protocol::OpenaiChat | Protocol::OpenaiResponses | Protocol::GeminiNative => {
            cloud_chat::translate(profile, credential, request, cancel)
        }
        Protocol::GoogleTranslate
        | Protocol::AzureTranslator
        | Protocol::GoogleWeb
        | Protocol::MicrosoftEdge => cloud_mt::translate(profile, credential, request, cancel),
        Protocol::LlamaServer => Err(LlmError::UnsupportedProtocol),
    }
}

/// One bounded, cancellable JSON POST. The interpreter thread exists so a
/// cancelled request stops waiting immediately even while the socket blocks.
pub(crate) fn post_json(
    profile: &ProviderProfile,
    url: Url,
    headers: Vec<(&'static str, String)>,
    body: serde_json::Value,
    cancel: &CancelToken,
) -> Result<Vec<u8>, LlmError> {
    let encoded =
        serde_json::to_vec(&body).map_err(|_| LlmError::Runtime("cloud request encoding"))?;
    if cancel.is_cancelled() {
        return Err(LlmError::Cancelled);
    }
    let timeout = Duration::from_millis(u64::from(profile.transport.timeout_ms.max(1)))
        .min(MAX_REQUEST_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let client = build_client(timeout)?;
    let (sender, receiver) = mpsc::channel();
    let worker_cancel = cancel.clone();
    let worker = thread::Builder::new()
        .name("transly-cloud-request".to_owned())
        .spawn(move || {
            let outcome = perform(
                &client,
                reqwest::Method::POST,
                url,
                &headers,
                &encoded,
                deadline,
                &worker_cancel,
            );
            let _ = sender.send(outcome);
        })
        .map_err(|_| LlmError::Runtime("cloud worker"))?;
    let reply = match await_reply(&receiver, cancel, deadline) {
        Ok(reply) => reply?,
        Err(error) => {
            drop(worker);
            return Err(error);
        }
    };
    drop(worker);
    if reply.status == 401 || reply.status == 403 {
        return Err(LlmError::CredentialRejected);
    }
    if !(200..300).contains(&reply.status) {
        return Err(LlmError::CloudStatus(reply.status));
    }
    Ok(reply.body)
}

/// HTTPS, except on loopback where a fault-injection or local model listener
/// is legitimate.
pub(crate) fn validated_url(full: String) -> Result<Url, LlmError> {
    let url = Url::parse(&full).map_err(|_| LlmError::InvalidBaseUrl)?;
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

fn anthropic_translate(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    request: &TranslationRequest,
    cancel: &CancelToken,
    _observer: &mut dyn TranslationObserver,
) -> Result<TranslationBatch, LlmError> {
    let model = profile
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
    let url = messages_url(base)?;
    let headers = auth_headers(profile, credential)?;
    let rendered = prompt::build(request);
    // Thinking is disabled in the body below; any thinking block a provider
    // still returns is ignored. The recorded parameters say `thinking: false`,
    // which is what ran.
    let parameters = TranslationParameters {
        temperature: profile.defaults.temperature,
        top_p: None,
        top_k: None,
        thinking: false,
        effort: EffortLevel::None,
    };
    let body = json!({
        "model": &model,
        "max_tokens": translation_budget(profile.defaults.max_tokens, request),
        "temperature": parameters.temperature,
        "thinking": { "type": "disabled" },
        "system": rendered.system,
        "messages": [{
            "role": "user",
            "content": [{ "type": "text", "text": rendered.user }],
        }],
    });
    let remote_endpoint = remote_host(&url);
    let body = post_json(profile, url, headers, body, cancel)?;
    let message: MessageResponse = serde_json::from_slice(&body).map_err(|_| {
        LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::NotJson,
        }
    })?;

    let mut text = String::new();
    for block in &message.content {
        if block.kind == "text" {
            if let Some(part) = &block.text {
                text.push_str(part);
            }
        }
    }
    if text.trim().is_empty() {
        return Err(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::MissingTranslations,
        });
    }
    let segments = json_out::parse(&text, request, Origin::Cloud)?;
    let usage = TranslationUsage {
        input_tokens: message.usage.as_ref().and_then(|usage| usage.input_tokens),
        output_tokens: message.usage.as_ref().and_then(|usage| usage.output_tokens),
    };

    Ok(TranslationBatch {
        segments,
        provenance: ActualProvenance {
            provider_profile_id: profile.id.clone(),
            provider_profile_revision: profile.revision,
            provider_kind: ProvenanceKind::Cloud,
            protocol: profile.protocol,
            model_label: model,
            model_asset_id: None,
            runtime_version: None,
            endpoint: Endpoint::Remote(remote_endpoint),
            parameters,
            usage,
            prompt_template_version: prompt::TEMPLATE_VERSION.to_owned(),
            prompt_template_sha256: prompt::template_sha256(),
        },
    })
}

pub(crate) fn build_client(timeout: Duration) -> Result<Client, LlmError> {
    Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| LlmError::Runtime("http client"))
}

pub(crate) fn perform(
    client: &Client,
    method: reqwest::Method,
    url: Url,
    headers: &[(&'static str, String)],
    body: &[u8],
    deadline: Instant,
    cancel: &CancelToken,
) -> Result<Reply, LlmError> {
    if cancel.is_cancelled() {
        return Err(LlmError::Cancelled);
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(LlmError::Timeout {
            origin: Origin::Cloud,
        });
    }
    let mut request = client.request(method, url).timeout(remaining).body(body.to_vec());
    for (name, value) in headers {
        request = request.header(*name, value.as_str());
    }
    let mut response = request.send().map_err(map_request)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Ok(Reply {
            status,
            body: Vec::new(),
        });
    }
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(LlmError::Timeout {
                origin: Origin::Cloud,
            });
        }
        match response.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                body.extend_from_slice(&chunk[..read]);
                if body.len() > MAX_RESPONSE_BYTES {
                    return Err(LlmError::Protocol {
                        origin: Origin::Cloud,
                        reason: "response body is too large",
                    });
                }
            }
            Err(error) => return Err(map_read(error)),
        }
    }
    Ok(Reply { status, body })
}

pub(crate) fn await_reply(
    receiver: &mpsc::Receiver<Result<Reply, LlmError>>,
    cancel: &CancelToken,
    deadline: Instant,
) -> Result<Result<Reply, LlmError>, LlmError> {
    loop {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(LlmError::Timeout {
                origin: Origin::Cloud,
            });
        }
        let slice = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(100));
        match receiver.recv_timeout(slice) {
            Ok(outcome) => return Ok(outcome),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(LlmError::Runtime("cloud worker stopped"))
            }
        }
    }
}

fn map_request(error: reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::Timeout {
            origin: Origin::Cloud,
        }
    } else if error.is_connect() {
        LlmError::Transport {
            origin: Origin::Cloud,
        }
    } else {
        LlmError::Protocol {
            origin: Origin::Cloud,
            reason: "request failed",
        }
    }
}

fn map_read(error: std::io::Error) -> LlmError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => LlmError::Timeout {
            origin: Origin::Cloud,
        },
        _ => LlmError::Transport {
            origin: Origin::Cloud,
        },
    }
}

/// The completion budget for one batch.
///
/// The profile's `max_tokens` is a floor; a multi-segment page can need more
/// than the 1024 default, and a truncated JSON reply is a deterministic failure.
/// The estimate scales with the source text and the segment count, bounded by
/// the same 8192 cap the vision OCR path uses.
pub(crate) fn translation_budget(configured: u32, request: &TranslationRequest) -> u32 {
    let chars: usize = request
        .segments
        .iter()
        .map(|segment| segment.source_text.chars().count())
        .sum();
    translation_budget_for(configured, chars, request.segments.len())
}

fn translation_budget_for(configured: u32, chars: usize, segments: usize) -> u32 {
    let estimate = 512usize
        .saturating_add(chars.saturating_mul(3))
        .saturating_add(segments.saturating_mul(32));
    let estimate = u32::try_from(estimate.min(8192)).unwrap_or(8192);
    configured.max(estimate)
}

/// Accepts a base URL with or without `/v1` or the full messages path. HTTPS is
/// required except on loopback, where a fault-injection listener is legitimate.
fn messages_url(base: &str) -> Result<Url, LlmError> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(LlmError::InvalidBaseUrl);
    }
    let full = if base.ends_with("/v1/messages") {
        base.to_owned()
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };
    validated_url(full)
}

pub(crate) fn remote_host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Ask a vision model to transcribe one page image.
///
/// Test seam for the screen pipeline: when `TRANSLY_VISION_OCR` is set, the
/// worker uses this instead of the local OCR adapter so the rest of the Job
/// (segmentation, DeepSeek translation, persistence) runs on real text. The
/// profile's `vision` model is used when present, else the translate model.
pub fn vision_text(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    media_type: &str,
    image: &[u8],
    prompt: &str,
) -> Result<String, LlmError> {
    if profile.protocol != Protocol::AnthropicMessages {
        return Err(LlmError::UnsupportedProtocol);
    }
    let model = profile
        .models
        .vision
        .as_ref()
        .or(profile.models.translate.as_ref())
        .ok_or(LlmError::InvalidRequest("cloud profile has no vision model"))?
        .as_str()
        .to_owned();
    let base = profile
        .base_url
        .as_deref()
        .ok_or(LlmError::InvalidRequest("cloud profile has no base url"))?;
    let url = messages_url(base)?;
    let headers = auth_headers(profile, credential)?;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    let encoded = STANDARD.encode(image);
    let body = json!({
        "model": model,
        "max_tokens": 8192,
        "temperature": 0.0,
        "thinking": { "type": "disabled" },
        "messages": [{
            "role": "user",
            "content": [
                {
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": encoded,
                    },
                },
                { "type": "text", "text": prompt },
            ],
        }],
    });
    let encoded = serde_json::to_vec(&body).map_err(|_| LlmError::Runtime("vision request encoding"))?;
    let timeout = Duration::from_millis(u64::from(profile.transport.timeout_ms.max(1)))
        .min(MAX_REQUEST_TIMEOUT);
    let client = build_client(timeout)?;
    let cancel = CancelToken::new();
    let reply = perform(
        &client,
        reqwest::Method::POST,
        url,
        &headers,
        &encoded,
        Instant::now() + timeout,
        &cancel,
    )?;
    if !(200..300).contains(&reply.status) {
        return Err(LlmError::Protocol {
            origin: Origin::Cloud,
            reason: "vision request was rejected",
        });
    }
    let value: serde_json::Value = serde_json::from_slice(&reply.body).map_err(|_| {
        LlmError::Protocol {
            origin: Origin::Cloud,
            reason: "vision response is not JSON",
        }
    })?;
    let text = value
        .get("content")
        .and_then(serde_json::Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err(LlmError::Protocol {
            origin: Origin::Cloud,
            reason: "vision response has no text",
        });
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_budget_scales_with_the_batch() {
        assert_eq!(translation_budget_for(1024, 500, 22), 2716);
        assert_eq!(translation_budget_for(4096, 10, 1), 4096);
        assert_eq!(translation_budget_for(1024, 100_000, 256), 8192);
    }

    #[test]
    fn accepts_root_v1_and_full_paths() {
        let root = messages_url("https://example.com/anthropic").unwrap();
        assert_eq!(
            root.as_str(),
            "https://example.com/anthropic/v1/messages"
        );
        let v1 = messages_url("https://example.com/anthropic/v1/").unwrap();
        assert_eq!(v1.as_str(), "https://example.com/anthropic/v1/messages");
        let full = messages_url("https://example.com/anthropic/v1/messages").unwrap();
        assert_eq!(full.as_str(), "https://example.com/anthropic/v1/messages");
    }

    #[test]
    fn rejects_plain_http_off_loopback() {
        assert!(matches!(
            messages_url("http://example.com"),
            Err(LlmError::InvalidBaseUrl)
        ));
        assert!(messages_url("http://127.0.0.1:8787").is_ok());
    }

    #[test]
    fn provenance_host_has_no_path_or_credentials() {
        let url = Url::parse("https://user:pass@example.com:8443/api/v1/messages").unwrap();
        assert_eq!(remote_host(&url), "example.com:8443");
    }
}
