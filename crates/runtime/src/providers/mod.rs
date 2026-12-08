//! Provider protocol mapping (T24).
//!
//! `docs/design/15-data-model.md` §2.3 freezes nine `Protocol` values and four
//! `AuthStyle` values. This module maps a profile to the wire plan it implies
//! and rejects a capability the protocol cannot express, so a profile that asks
//! for `json_schema` on `llama-server` fails before any socket is opened.

use transly_core::{AuthStyle, Protocol, ProviderProfile};
use crate::llm::LlmError;

/// How a protocol carries structured output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructuredOutput {
    /// No structured-output channel; the caller parses free text.
    None,
    /// `response_format: {"type":"json_object"}` only.
    JsonObject,
    /// A full JSON schema (`json_schema` / `responseSchema`).
    JsonSchema,
}

/// The request plan a profile's protocol implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolPlan {
    pub protocol: Protocol,
    pub auth_style: AuthStyle,
    /// Path appended to the profile's `base_url`.
    pub chat_path: &'static str,
    pub thinking: bool,
    pub streaming: bool,
    pub structured_output: StructuredOutput,
}

impl ProtocolPlan {
    pub fn for_protocol(protocol: Protocol) -> Self {
        match protocol {
            Protocol::LlamaServer => Self {
                protocol,
                auth_style: AuthStyle::None,
                chat_path: "/v1/chat/completions",
                thinking: true,
                streaming: true,
                structured_output: StructuredOutput::JsonObject,
            },
            Protocol::OpenaiChat => Self {
                protocol,
                auth_style: AuthStyle::Bearer,
                chat_path: "/chat/completions",
                thinking: true,
                streaming: true,
                structured_output: StructuredOutput::JsonSchema,
            },
            Protocol::OpenaiResponses => Self {
                protocol,
                auth_style: AuthStyle::Bearer,
                chat_path: "/responses",
                thinking: true,
                streaming: true,
                structured_output: StructuredOutput::JsonSchema,
            },
            Protocol::AnthropicMessages => Self {
                protocol,
                auth_style: AuthStyle::XApiKey,
                chat_path: "/v1/messages",
                thinking: true,
                streaming: true,
                structured_output: StructuredOutput::JsonSchema,
            },
            Protocol::GeminiNative => Self {
                protocol,
                auth_style: AuthStyle::QueryKey,
                chat_path: "/v1beta/models",
                thinking: true,
                streaming: true,
                structured_output: StructuredOutput::JsonSchema,
            },
            // Machine translation answers a plain array, not a model turn:
            // no thinking, no streaming and no structured-output channel.
            Protocol::GoogleTranslate => Self {
                protocol,
                auth_style: AuthStyle::QueryKey,
                chat_path: "/language/translate/v2",
                thinking: false,
                streaming: false,
                structured_output: StructuredOutput::None,
            },
            Protocol::AzureTranslator => Self {
                protocol,
                auth_style: AuthStyle::XApiKey,
                chat_path: "/translate",
                thinking: false,
                streaming: false,
                structured_output: StructuredOutput::None,
            },
            // The free endpoints take a keyless GET/POST of their own shape. The
            // profile's `base_url` already names the endpoint, so no path is
            // appended and no credential is sent.
            Protocol::GoogleWeb => Self {
                protocol,
                auth_style: AuthStyle::None,
                chat_path: "",
                thinking: false,
                streaming: false,
                structured_output: StructuredOutput::None,
            },
            Protocol::MicrosoftEdge => Self {
                protocol,
                auth_style: AuthStyle::None,
                chat_path: "",
                thinking: false,
                streaming: false,
                structured_output: StructuredOutput::None,
            },
        }
    }
}

/// Validate that the profile's declared capabilities are expressible by its
/// protocol. Returns the plan on success.
pub fn ensure_capabilities(profile: &ProviderProfile) -> Result<ProtocolPlan, LlmError> {
    let plan = ProtocolPlan::for_protocol(profile.protocol);
    let capabilities = &profile.capabilities;
    if capabilities.json_schema && plan.structured_output != StructuredOutput::JsonSchema {
        return Err(LlmError::UnsupportedCapability("json_schema"));
    }
    if capabilities.json_object && plan.structured_output == StructuredOutput::None {
        return Err(LlmError::UnsupportedCapability("json_object"));
    }
    if capabilities.thinking_toggle && !plan.thinking {
        return Err(LlmError::UnsupportedCapability("thinking"));
    }
    if capabilities.stream && !plan.streaming {
        return Err(LlmError::UnsupportedCapability("stream"));
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use transly_core::ProviderProfile;

    fn profile(protocol: Protocol) -> ProviderProfile {
        let mut profile: ProviderProfile = serde_json::from_value(serde_json::json!({
            "id": "019ba100-0000-7000-8000-000000000001",
            "name": "test",
            "kind": "cloud",
            "revision": 1,
            "enabled": true,
            "protocol": protocol.as_str(),
            "base_url": "https://example.com",
            "api_key_ref": "provider/019ba100-0000-7000-8000-000000000001",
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
    fn each_protocol_maps_its_auth_style_and_path() {
        let cases = [
            (Protocol::LlamaServer, AuthStyle::None, "/v1/chat/completions"),
            (Protocol::OpenaiChat, AuthStyle::Bearer, "/chat/completions"),
            (Protocol::OpenaiResponses, AuthStyle::Bearer, "/responses"),
            (Protocol::AnthropicMessages, AuthStyle::XApiKey, "/v1/messages"),
            (Protocol::GeminiNative, AuthStyle::QueryKey, "/v1beta/models"),
            (
                Protocol::GoogleTranslate,
                AuthStyle::QueryKey,
                "/language/translate/v2",
            ),
            (
                Protocol::AzureTranslator,
                AuthStyle::XApiKey,
                "/translate",
            ),
            (Protocol::GoogleWeb, AuthStyle::None, ""),
            (Protocol::MicrosoftEdge, AuthStyle::None, ""),
        ];
        for (protocol, auth, path) in cases {
            let plan = ProtocolPlan::for_protocol(protocol);
            assert_eq!(plan.auth_style, auth, "{protocol:?}");
            assert_eq!(plan.chat_path, path, "{protocol:?}");
        }
    }

    #[test]
    fn only_the_keyless_protocols_skip_a_credential() {
        for protocol in [
            Protocol::GoogleWeb,
            Protocol::MicrosoftEdge,
            Protocol::LlamaServer,
        ] {
            assert!(!protocol.requires_credential(), "{protocol:?}");
        }
        for protocol in [
            Protocol::OpenaiChat,
            Protocol::OpenaiResponses,
            Protocol::AnthropicMessages,
            Protocol::GeminiNative,
            Protocol::GoogleTranslate,
            Protocol::AzureTranslator,
        ] {
            assert!(protocol.requires_credential(), "{protocol:?}");
        }
    }

    #[test]
    fn llama_server_rejects_json_schema_but_allows_json_object() {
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
    fn openai_chat_accepts_json_schema() {
        let plan = ensure_capabilities(&profile(Protocol::OpenaiChat)).expect("schema");
        assert_eq!(plan.structured_output, StructuredOutput::JsonSchema);
    }
}
