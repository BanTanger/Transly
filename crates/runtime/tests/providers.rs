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
