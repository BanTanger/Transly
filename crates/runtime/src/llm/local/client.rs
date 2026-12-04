//! Local llama-server HTTP: readiness, `/props` verification and the streaming
//! chat request.
//!
//! On macOS the client talks over the private UDS with proxies disabled; on
//! Windows it uses `127.0.0.1` with the system proxy bypassed. Requests are
//! bounded by the profile timeout and the stream is decoded incrementally, so a
//! UTF-8 character split across reads survives and a cancelled stream yields no
//! result.

use std::io::Read;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, ClientBuilder};
use serde::Deserialize;

use crate::llm::error::{LlmError, LocalFailure, Origin};
use crate::llm::request::{CancelToken, TranslationObserver};
use crate::llm::sse::SseDecoder;

use super::launch::LocalEndpoint;
use super::HealthState;

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROPS_BYTES: usize = 1024 * 1024;
const MAX_GENERATED_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct ServerProps {
    pub(crate) ctx_size: Option<u32>,
    pub(crate) chat_template: Option<String>,
    pub(crate) model_path: Option<String>,
    pub(crate) build_info: Option<String>,
}

#[derive(Deserialize, Default)]
struct PropsWire {
    #[serde(default)]
    n_ctx: Option<u32>,
    #[serde(default)]
    default_generation_settings: Option<GenerationSettings>,
    #[serde(default)]
    chat_template: Option<String>,
    #[serde(default)]
    model_path: Option<String>,
    #[serde(default)]
    build_info: Option<String>,
}

#[derive(Deserialize, Default)]
struct GenerationSettings {
    #[serde(default)]
    n_ctx: Option<u32>,
}

pub(crate) struct ChatUsage {
    pub(crate) prompt_tokens: Option<u64>,
    pub(crate) completion_tokens: Option<u64>,
}

pub(crate) struct ChatOutcome {
    pub(crate) text: String,
    pub(crate) usage: Option<ChatUsage>,
}

#[derive(Deserialize)]
struct ChatChunk {
    #[serde(default)]
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<ChatUsageWire>,
}

#[derive(Deserialize)]
struct ChatChoice {
    #[serde(default)]
    delta: Option<ChatDelta>,
}

#[derive(Deserialize)]
struct ChatDelta {
    /// Only `content` is read. `reasoning_content` (thinking) is deliberately
    /// absent, so it can never become translated text.
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct ChatUsageWire {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

pub(crate) fn build_client(
    endpoint: &LocalEndpoint,
    default_timeout: Duration,
) -> Result<Client, LlmError> {
    let mut builder = ClientBuilder::new()
        .timeout(default_timeout)
        .connect_timeout(Duration::from_secs(2))
        .http1_only();
    match endpoint {
        LocalEndpoint::UnixSocket(path) => {
            #[cfg(unix)]
            {
                builder = builder.no_proxy().unix_socket(path.clone());
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                return Err(LlmError::Local(LocalFailure::InvalidEndpoint));
            }
        }
        LocalEndpoint::Loopback { .. } => {
            builder = builder.no_proxy();
        }
    }
    builder.build().map_err(|_| LlmError::Local(LocalFailure::Spawn))
}

pub(crate) fn base_url(endpoint: &LocalEndpoint) -> String {
    match endpoint {
        LocalEndpoint::UnixSocket(_) => "http://localhost".to_owned(),
        LocalEndpoint::Loopback { port } => format!("http://127.0.0.1:{port}"),
    }
}

/// One readiness probe. 503 means `loading` and is never a failure on its own.
pub(crate) fn health(client: &Client, base: &str) -> HealthState {
    match client
        .get(format!("{base}/health"))
        .timeout(PROBE_TIMEOUT)
        .send()
    {
        Ok(response) => match response.status().as_u16() {
            200 => HealthState::Ready,
            503 => HealthState::Loading,
            _ => HealthState::Unreachable,
        },
        Err(_) => HealthState::Unreachable,
    }
}

pub(crate) fn fetch_props(
    client: &Client,
    base: &str,
    api_key: &str,
) -> Result<ServerProps, LlmError> {
    let mut response = client
        .get(format!("{base}/props"))
        .timeout(PROBE_TIMEOUT)
        .header("authorization", format!("Bearer {api_key}"))
        .send()
        .map_err(map_request)?;
    if response.status().as_u16() != 200 {
        return Err(LlmError::Local(LocalFailure::PropsMismatch));
    }
    let mut body = Vec::new();
    let mut limited = response.by_ref().take(MAX_PROPS_BYTES as u64 + 1);
    limited.read_to_end(&mut body).map_err(map_read)?;
    if body.len() > MAX_PROPS_BYTES {
        return Err(LlmError::Local(LocalFailure::PropsMismatch));
    }
    let wire: PropsWire = serde_json::from_slice(&body)
        .map_err(|_| LlmError::Local(LocalFailure::PropsMismatch))?;
    Ok(ServerProps {
        ctx_size: wire
            .default_generation_settings
            .as_ref()
            .and_then(|settings| settings.n_ctx)
            .or(wire.n_ctx),
        chat_template: wire.chat_template,
        model_path: wire.model_path,
        build_info: wire.build_info,
    })
}

/// Stream one chat completion. Deltas reach the observer as they arrive; the
/// returned text is only the concatenated `content`, never reasoning.
pub(crate) fn stream_chat(
    client: &Client,
    base: &str,
    api_key: &str,
    body: Vec<u8>,
    deadline: Instant,
    cancel: &CancelToken,
    observer: &mut dyn TranslationObserver,
) -> Result<ChatOutcome, LlmError> {
    let (sender, receiver) = mpsc::channel();
    let client = client.clone();
    let url = format!("{base}/v1/chat/completions");
    let key = api_key.to_owned();
    let worker_cancel = cancel.clone();
    let worker = thread::Builder::new()
        .name("transly-llama-stream".to_owned())
        .spawn(move || {
            stream_worker(
                client,
                url,
                key,
                body,
                deadline,
                worker_cancel,
                sender,
            )
        })
        .map_err(|_| LlmError::Local(LocalFailure::Spawn))?;

    let outcome = loop {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(LlmError::Timeout {
                origin: Origin::Local,
            });
        }
        let slice = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(100));
        match receiver.recv_timeout(slice) {
            Ok(StreamEvent::Delta(text)) => observer.delta(&text),
            Ok(StreamEvent::Done { text, usage }) => break ChatOutcome { text, usage },
            Ok(StreamEvent::Failed(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(LlmError::Protocol {
                    origin: Origin::Local,
                    reason: "stream worker stopped",
                })
            }
        }
    };
    drop(worker);
    Ok(outcome)
}

enum StreamEvent {
    Delta(String),
    Done {
        text: String,
        usage: Option<ChatUsage>,
    },
    Failed(LlmError),
}

#[allow(clippy::too_many_arguments)]
fn stream_worker(
    client: Client,
    url: String,
    api_key: String,
    body: Vec<u8>,
    deadline: Instant,
    cancel: CancelToken,
    sender: mpsc::Sender<StreamEvent>,
) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        let _ = sender.send(StreamEvent::Failed(LlmError::Timeout {
            origin: Origin::Local,
        }));
        return;
    }
    let response = client
        .post(url)
        .timeout(remaining)
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", "application/json")
        .body(body)
        .send();
    let mut response = match response {
        Ok(response) => response,
        Err(error) => {
            let _ = sender.send(StreamEvent::Failed(map_request(error)));
            return;
        }
    };
    let status = response.status().as_u16();
    if status != 200 {
        let _ = sender.send(StreamEvent::Failed(LlmError::Local(
            LocalFailure::Request(status),
        )));
        return;
    }
    let mut decoder = SseDecoder::new();
    let mut text = String::new();
    let mut usage: Option<ChatUsage> = None;
    let mut chunk = [0u8; 8192];
    loop {
        if cancel.is_cancelled() {
            let _ = sender.send(StreamEvent::Failed(LlmError::Cancelled));
            return;
        }
        if Instant::now() >= deadline {
            let _ = sender.send(StreamEvent::Failed(LlmError::Timeout {
                origin: Origin::Local,
            }));
            return;
        }
        let read = match response.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => {
                let _ = sender.send(StreamEvent::Failed(map_read(error)));
                return;
            }
        };
        let events = match decoder.feed(&chunk[..read]) {
            Ok(events) => events,
            Err(error) => {
                let _ = sender.send(StreamEvent::Failed(error));
                return;
            }
        };
        let mut finished = false;
        for event in events {
            let event = event.trim();
            if event.is_empty() {
                continue;
            }
            if event == "[DONE]" {
                finished = true;
                break;
            }
            let parsed: ChatChunk = match serde_json::from_str(event) {
                Ok(parsed) => parsed,
                Err(_) => {
                    let _ = sender.send(StreamEvent::Failed(LlmError::Protocol {
                        origin: Origin::Local,
                        reason: "chat chunk is not JSON",
                    }));
                    return;
                }
            };
            if let Some(wire) = parsed.usage {
                usage = Some(ChatUsage {
                    prompt_tokens: wire.prompt_tokens,
                    completion_tokens: wire.completion_tokens,
                });
            }
            for choice in parsed.choices {
                let Some(content) = choice.delta.and_then(|delta| delta.content) else {
                    continue;
                };
                if content.is_empty() {
                    continue;
                }
                text.push_str(&content);
                if text.len() > MAX_GENERATED_BYTES {
                    let _ = sender.send(StreamEvent::Failed(LlmError::Protocol {
                        origin: Origin::Local,
                        reason: "generated text is too large",
                    }));
                    return;
                }
                let _ = sender.send(StreamEvent::Delta(content));
            }
        }
        if finished {
            let _ = sender.send(StreamEvent::Done { text, usage });
            return;
        }
    }
    let _ = sender.send(StreamEvent::Failed(LlmError::Protocol {
        origin: Origin::Local,
        reason: "event stream ended before completion",
    }));
}

fn map_request(error: reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::Timeout {
            origin: Origin::Local,
        }
    } else if error.is_connect() {
        LlmError::Local(LocalFailure::GuardExited)
    } else {
        LlmError::Protocol {
            origin: Origin::Local,
            reason: "request failed",
        }
    }
}

fn map_read(error: std::io::Error) -> LlmError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => LlmError::Timeout {
            origin: Origin::Local,
        },
        _ => LlmError::Local(LocalFailure::GuardExited),
    }
}
