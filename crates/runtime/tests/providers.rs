//! Public provider-protocol mapping and secret-boundary tests (T24).
//!
//! These are the externally-visible guarantees the command surface builds on:
//! the four cloud protocols map their auth style, thinking and structured
//! output, a capability a protocol cannot express is rejected before any
//! request is built, and a secret never leaves the store as a Debug, a
//! serialized value or an error.

use transly_core::{AuthStyle, Protocol, ProviderProfile};
use transly_runtime::llm::{LlmError, ProviderCredential};
use transly_runtime::providers::{ensure_capabilities, ProtocolPlan, StructuredOutput};
use transly_runtime::secrets::{SecretError, SecretRef};

const PROFILE_ID: &str = "019ba100-0000-7000-8000-000000000001";

fn profile(protocol: Protocol) -> ProviderProfile {
    let mut profile: ProviderProfile = serde_json::from_value(serde_json::json!({
        "id": PROFILE_ID,
        "name": "test-cloud",
        "kind": "cloud",
        "revision": 1,
        "enabled": true,
        "protocol": protocol.as_str(),
        "base_url": "https://example.com",
        "api_key_ref": format!("provider/{PROFILE_ID}"),
        "auth_style": "bearer",
        "model_ref": null,
        "models": {"translate": "m", "structured": null, "fast": null, "vision": null},
        "capabilities": {
            "stream": true,
            "json_object": true,
            "json_schema": true,
            "thinking_toggle": true,
            "effort_levels": [],
            "vision": false,
            "max_context": null
        },
        "pricing": {"input": 0.0, "output": 0.0, "cache_read": null, "currency": "USD"},
        "limits": {"rpm": null, "tpm": null, "concurrency": null, "rpd": null},
        "defaults": {
            "temperature": 0.2,
            "max_tokens": 1024,
            "thinking": false,
            "effort": "none",
            "response_format": "none"
        },
        "transport": {"timeout_ms": 60000, "max_retries": 2, "proxy_ref": null},
        "headers": {"HTTP-Referer": null, "X-Title": null},
        "runtime": null,
        "created_at": "2026-12-05T00:00:00.000Z",
        "updated_at": "2026-12-05T00:00:00.000Z"
    }))
    .expect("canonical profile");
    profile.protocol = protocol;
    profile
}

#[test]
fn cloud_protocols_map_auth_style_thinking_and_structured_output() {
    let cases = [
        (Protocol::OpenaiChat, AuthStyle::Bearer, StructuredOutput::JsonSchema),
        (Protocol::OpenaiResponses, AuthStyle::Bearer, StructuredOutput::JsonSchema),
        (Protocol::AnthropicMessages, AuthStyle::XApiKey, StructuredOutput::JsonSchema),
        (Protocol::GeminiNative, AuthStyle::QueryKey, StructuredOutput::JsonSchema),
    ];
    for (protocol, auth, structured) in cases {
        let plan = ProtocolPlan::for_protocol(protocol);
        assert_eq!(plan.auth_style, auth, "{protocol:?}");
        assert_eq!(plan.structured_output, structured, "{protocol:?}");
        assert!(plan.thinking, "{protocol:?}");
        assert!(plan.streaming, "{protocol:?}");
    }
}

#[test]
fn each_cloud_protocol_accepts_its_expressible_capabilities() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let plan = ensure_capabilities(&profile(protocol)).expect("expressible capabilities");
        assert_eq!(plan.protocol, protocol);
        assert_eq!(plan.structured_output, StructuredOutput::JsonSchema);
    }
}

#[test]
fn llama_server_rejects_json_schema_without_building_a_request() {
    let mut llama = profile(Protocol::LlamaServer);
    assert!(matches!(
        ensure_capabilities(&llama),
        Err(LlmError::UnsupportedCapability("json_schema"))
    ));
    llama.capabilities.json_schema = false;
    assert_eq!(
        ensure_capabilities(&llama).expect("json_object").structured_output,
        StructuredOutput::JsonObject
    );
}

#[test]
fn unsupported_capability_is_rejected_before_any_request() {
    // `ensure_capabilities` is a pure plan check: the error carries only the
    // capability name, and no profile, socket or request is ever touched.
    let mut llama = profile(Protocol::LlamaServer);
    llama.capabilities.json_schema = true;
    match ensure_capabilities(&llama) {
        Err(LlmError::UnsupportedCapability(capability)) => {
            assert_eq!(capability, "json_schema");
        }
        other => panic!("expected UnsupportedCapability, got {other:?}"),
    }
}

#[test]
fn secret_ref_round_trips_through_provider_and_parse() {
    let reference = SecretRef::provider("019ba100-0000-7000-8000-000000000001").expect("valid");
    assert_eq!(
        reference.as_str(),
        "provider/019ba100-0000-7000-8000-000000000001"
    );
    let parsed = SecretRef::parse(reference.as_str()).expect("parse");
    assert_eq!(parsed, reference);
    assert!(matches!(
        SecretRef::parse("not-a-provider-ref"),
        Err(SecretError::InvalidReference)
    ));
    assert!(matches!(
        SecretRef::parse(""),
        Err(SecretError::InvalidReference)
    ));
    assert!(matches!(
        SecretRef::provider(""),
        Err(SecretError::InvalidReference)
    ));
}

#[test]
fn secret_never_appears_in_debug_serde_or_errors() {
    let secret = "sk-super-secret-value";

    // The in-memory credential's Debug is redacted and it has no Serialize or
    // Display, so a key cannot reach a log line or a fixture.
    let credential = ProviderCredential::new(secret);
    let debug = format!("{credential:?}");
    assert!(!debug.contains(secret));
    assert_eq!(debug, "ProviderCredential(<redacted>)");

    // A profile carries only the opaque reference, never the key.
    let profile = profile(Protocol::OpenaiChat);
    let serialized = serde_json::to_string(&profile).expect("serialize");
    assert!(!serialized.contains(secret));
    assert!(!format!("{profile:?}").contains(secret));
    assert_eq!(
        profile.api_key_ref.as_deref(),
        Some("provider/019ba100-0000-7000-8000-000000000001")
    );

    // SecretError is a closed enum: its Debug and Display carry no payload.
    for error in [SecretError::Unavailable, SecretError::InvalidReference] {
        assert!(!format!("{error}").contains(secret));
        assert!(!format!("{error:?}").contains(secret));
    }
}

// ---------------------------------------------------------------------------
// BYOK wire contract: every cloud protocol the settings surface can save must
// have a real adapter, and each adapter must send the shape its provider reads.
// ---------------------------------------------------------------------------

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use transly_core::{ContextMode, Id, Lang, Quality};
use transly_runtime::llm::{
    probe_cloud, translate, Backend, CancelToken, NoObserver, ProviderGate, TranslationRequest,
    TranslationSegment,
};

struct Captured {
    request_line: String,
    headers: String,
    body: String,
}

fn loopback_reply(reply: String) -> (u16, mpsc::Receiver<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let port = listener.local_addr().expect("address").port();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = stream.read(&mut chunk).expect("read");
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
            if let Some(header_end) = find_headers_end(&raw) {
                let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let length = content_length(&headers).unwrap_or(0);
                if raw.len() >= header_end + 4 + length {
                    break;
                }
            }
        }
        let header_end = find_headers_end(&raw).unwrap_or(raw.len());
        let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let body = String::from_utf8_lossy(&raw[header_end.min(raw.len())..])
            .trim_start_matches("\r\n")
            .to_owned();
        let request_line = headers.lines().next().unwrap_or_default().to_owned();
        let _ = sender.send(Captured {
            request_line,
            headers,
            body,
        });
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
            reply.len()
        );
        stream.write_all(response.as_bytes()).expect("write");
    });
    (port, receiver)
}

fn find_headers_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(headers: &str) -> Option<usize> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            value.trim().parse().ok()
        } else {
            None
        }
    })
}

fn request() -> TranslationRequest {
    TranslationRequest {
        job_id: Id::try_from("01a259d4-bff4-7050-be4f-f3bf06ba8683".to_owned()).expect("job id"),
        generation: 1,
        source_lang: Lang::try_from("ja".to_owned()).expect("source"),
        target_lang: Lang::try_from("zh-Hans".to_owned()).expect("target"),
        quality: Quality::Standard,
        context_mode: ContextMode::SentenceWindow,
        segments: vec![TranslationSegment {
            segment_id: Id::try_from("01a259d4-bff4-7050-be4f-f3bf06ba8684".to_owned())
                .expect("segment id"),
            source_text: "今日は晴れです。".to_owned(),
            source_revision: 1,
            context: Vec::new(),
        }],
        glossary: Vec::new(),
    }
}

fn byok_profile(protocol: Protocol, base: &str, auth: AuthStyle) -> ProviderProfile {
    let mut profile = profile(protocol);
    profile.base_url = Some(base.to_owned());
    profile.auth_style = auth;
    profile
}

#[test]
fn every_preset_protocol_passes_the_job_route() {
    for protocol in Protocol::ALL {
        if *protocol == Protocol::LlamaServer {
            continue;
        }
        let profile = profile(*protocol);
        let gate = ProviderGate {
            cloud_enabled: true,
            selected_profile_id: profile.id.clone(),
        };
        assert!(
            transly_runtime::llm::ensure_route(&profile, &gate).is_ok(),
            "{protocol:?} must have a route"
        );
    }
}

#[test]
fn openai_chat_sends_a_chat_completion_and_reads_its_json_content() {
    let reply = format!(
        r#"{{"choices":[{{"message":{{"content":"{{\"translations\":[{{\"id\":\"01a259d4-bff4-7050-be4f-f3bf06ba8684\",\"text\":\"译文\"}}]}}"}}}}],"usage":{{"prompt_tokens":11,"completion_tokens":7}}}}"#
    );
    let (port, captured) = loopback_reply(reply);
    let profile = byok_profile(
        Protocol::OpenaiChat,
        &format!("http://127.0.0.1:{port}/v1"),
        AuthStyle::Bearer,
    );
    let credential = ProviderCredential::new("sk-chat".to_owned());
    let request = request();
    let gate = ProviderGate {
        cloud_enabled: true,
        selected_profile_id: profile.id.clone(),
    };
    let batch = translate(
        &profile,
        &gate,
        Backend::Cloud {
            credential: Some(&credential),
        },
        &request,
        &CancelToken::new(),
        &mut NoObserver,
    )
    .expect("chat translation");
    assert_eq!(batch.segments[0].text, "译文");
    let captured = captured.recv().expect("captured request");
    assert!(captured.request_line.starts_with("POST /v1/chat/completions "));
    assert!(
        captured
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-chat"),
        "{}",
        captured.headers
    );
    assert!(captured.body.contains("\"response_format\":{\"type\":\"json_object\"}"));
    assert!(captured.body.contains("\"model\":\"m\""));
}

#[test]
fn keyless_compatible_chat_sends_no_credentials_and_rejects_wrong_ids() {
    let reply = serde_json::json!({
        "choices": [{"message": {"content": r#"{"translations":[{"id":"01a259d4-bff4-7050-be4f-f3bf06ba8685","text":"wrong"}]}"#}}]
    });
    let (port, captured) = loopback_reply(reply.to_string());
    let mut profile = byok_profile(
        Protocol::OpenaiChat,
        &format!("http://127.0.0.1:{port}"),
        AuthStyle::None,
    );
    profile.api_key_ref = None;
    let gate = ProviderGate {
        cloud_enabled: true,
        selected_profile_id: profile.id.clone(),
    };
    let result = translate(
        &profile,
        &gate,
        Backend::Cloud { credential: None },
        &request(),
        &CancelToken::new(),
        &mut NoObserver,
    );
    assert!(matches!(result, Err(LlmError::InvalidOutput { .. })));
    let captured = captured.recv().expect("captured request");
    assert!(captured.request_line.starts_with("POST /v1/chat/completions "));
    let headers = captured.headers.to_ascii_lowercase();
    assert!(!headers.contains("authorization:"));
    assert!(!headers.contains("x-api-key:"));
}

#[test]
fn openai_responses_sends_the_responses_shape() {
    let reply = r#"{"output":[{"type":"reasoning","content":[{"type":"text","text":"not an answer"}]},{"type":"message","content":[{"type":"output_text","text":"{\"translations\":[{\"id\":\"01a259d4-bff4-7050-be4f-f3bf06ba8684\",\"text\":\"译文\"}]}"}]}],"usage":{"input_tokens":3,"output_tokens":4}}"#;
    let (port, captured) = loopback_reply(reply.to_owned());
    let profile = byok_profile(
        Protocol::OpenaiResponses,
        &format!("http://127.0.0.1:{port}/v1"),
        AuthStyle::Bearer,
    );
    let credential = ProviderCredential::new("sk-responses".to_owned());
    let request = request();
    let gate = ProviderGate {
        cloud_enabled: true,
        selected_profile_id: profile.id.clone(),
    };
    let batch = translate(
        &profile,
        &gate,
        Backend::Cloud {
            credential: Some(&credential),
        },
        &request,
        &CancelToken::new(),
        &mut NoObserver,
    )
    .expect("responses translation");
    assert_eq!(batch.segments[0].text, "译文");
    let captured = captured.recv().expect("captured request");
    assert!(captured.request_line.starts_with("POST /v1/responses "));
    assert!(captured.body.contains("\"input_text\""));
    assert!(captured.body.contains("\"json_object\""));
    let body: serde_json::Value = serde_json::from_str(&captured.body).unwrap();
    assert_eq!(body["store"], false);
}

#[test]
fn gemini_native_sends_the_key_and_disables_thinking() {
    let reply = r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"not an answer"},{"text":"{\"translations\":[{\"id\":\"01a259d4-bff4-7050-be4f-f3bf06ba8684\",\"text\":\"译文\"}]}"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":6}}"#;
    let (port, captured) = loopback_reply(reply.to_owned());
    let mut profile = byok_profile(
        Protocol::GeminiNative,
        &format!("http://127.0.0.1:{port}/v1beta"),
        AuthStyle::QueryKey,
    );
    profile.models.translate =
        Some(transly_core::Label::try_from("gemini-2.5-flash".to_owned()).expect("model"));
    let credential = ProviderCredential::new("gemini-key".to_owned());
    let request = request();
    let gate = ProviderGate {
        cloud_enabled: true,
        selected_profile_id: profile.id.clone(),
    };
    let batch = translate(
        &profile,
        &gate,
        Backend::Cloud {
            credential: Some(&credential),
        },
        &request,
        &CancelToken::new(),
        &mut NoObserver,
    )
    .expect("gemini translation");
    assert_eq!(batch.segments[0].text, "译文");
    let captured = captured.recv().expect("captured request");
    assert!(
        captured
            .request_line
            .starts_with("POST /v1beta/models/gemini-2.5-flash:generateContent?key=gemini-key "),
        "{}",
        captured.request_line
    );
    assert!(captured.body.contains("\"thinkingBudget\":0"));
    assert!(captured.body.contains("\"responseMimeType\":\"application/json\""));
}

/// A listener that answers one request with `response` and closes. The probe
/// reads only the status line, so the body is optional.
fn listener_answering(response: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let port = listener.local_addr().expect("address").port();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).expect("read");
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
            if find_headers_end(&raw).is_some() {
                break;
            }
        }
        let _ = stream.write_all(response.as_bytes());
    });
    port
}

/// The probe answers reachability, not route correctness: any HTTP status means
/// the host spoke. A 418 is therefore a success with status 418.
#[test]
fn the_probe_reports_the_status_of_any_http_answer() {
    let port = listener_answering("HTTP/1.1 418 I'm a teapot\r\ncontent-length: 0\r\n\r\n");
    let mut profile = profile(Protocol::AnthropicMessages);
    profile.base_url = Some(format!("http://127.0.0.1:{port}"));
    let status = probe_cloud(&profile, &CancelToken::new()).expect("reachable");
    assert_eq!(status, 418);
}

/// A closed port is a refused listener, reported as such rather than as a
/// generic request failure. The retry budget is spent and still fails.
#[test]
fn a_closed_port_probe_is_a_classified_refusal_after_its_retries() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        listener.local_addr().expect("address").port()
    };
    let mut profile = profile(Protocol::AnthropicMessages);
    profile.base_url = Some(format!("http://127.0.0.1:{port}"));
    profile.transport.max_retries = 2;
    let error = probe_cloud(&profile, &CancelToken::new()).expect_err("closed port");
    assert!(
        matches!(
            error,
            LlmError::Transport {
                failure: transly_runtime::llm::TransportFailure::ConnectionRefused,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(error.reason(), "connection refused");
}

/// A stored profile cannot point the probe at a private network target: only
/// HTTPS or loopback HTTP pass the endpoint policy.
#[test]
fn the_probe_refuses_plain_http_off_loopback() {
    let mut profile = profile(Protocol::AnthropicMessages);
    profile.base_url = Some("http://10.0.0.5/v1".to_owned());
    let error = probe_cloud(&profile, &CancelToken::new()).expect_err("private target");
    assert!(matches!(error, LlmError::InvalidBaseUrl), "{error:?}");
}
