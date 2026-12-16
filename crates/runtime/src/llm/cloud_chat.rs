//! The BYOK chat adapters: OpenAI Chat Completions, OpenAI Responses and
//! Gemini `generateContent`.
//!
//! Each adapter turns one [`TranslationRequest`] into one prompt turn and reads
//! only the answer text. Structured output is requested on the wire, and the
//! answer still goes through the same strict id validation as every other
//! adapter, so a provider that ignores `response_format` fails as a typed
//! output error instead of committing a wrong batch.
//!

use serde_json::{json, Value};
use transly_core::{
    AuthStyle, EffortLevel, Protocol, ProvenanceKind, ProviderProfile, TranslationParameters,
    TranslationUsage,
};
use url::Url;

use crate::llm::cloud::{post_json, remote_host, translation_budget, validated_url};
use crate::llm::error::{InvalidOutput, LlmError, Origin};
use crate::llm::provider::{auth_headers, ProviderCredential};
use crate::llm::request::{
    ActualProvenance, CancelToken, Endpoint, TranslationBatch, TranslationRequest,
};
use crate::llm::{json_out, prompt};

pub(crate) fn translate(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    request: &TranslationRequest,
    cancel: &CancelToken,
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
    let rendered = prompt::build(request);
    let parameters = TranslationParameters {
        temperature: profile.defaults.temperature,
        top_p: None,
        top_k: None,
        thinking: false,
        effort: EffortLevel::None,
    };
    let max_tokens = translation_budget(profile.defaults.max_tokens, request);

    let (url, headers, body) = match profile.protocol {
        Protocol::OpenaiChat => {
            let (url, headers) =
                chat_url_and_headers(profile, credential, chat_completions_url(base)?)?;
            let mut body = json!({
                "model": &model,
                "messages": [
                    { "role": "system", "content": rendered.system },
                    { "role": "user", "content": rendered.user },
                ],
                "temperature": parameters.temperature,
                "max_tokens": max_tokens,
                "stream": false,
                "response_format": { "type": "json_object" },
            });
            if url.host_str() == Some("api.deepseek.com") {
                body["thinking"] = json!({ "type": "disabled" });
            }
            (url, headers, body)
        }
        Protocol::OpenaiResponses => {
            let (url, headers) =
                chat_url_and_headers(profile, credential, responses_url(base)?)?;
            let body = json!({
                "model": &model,
                "store": false,
                "instructions": rendered.system,
                "input": [{
                    "role": "user",
                    "content": [{ "type": "input_text", "text": rendered.user }],
                }],
                "temperature": parameters.temperature,
                "max_output_tokens": max_tokens,
                "text": { "format": { "type": "json_object" } },
            });
            (url, headers, body)
        }
        Protocol::GeminiNative => {
            let (url, headers) = gemini_request(profile, credential, base, &model)?;
            let mut generation = json!({
                "temperature": parameters.temperature,
                "maxOutputTokens": max_tokens,
                "responseMimeType": "application/json",
            });
            // Flash 2.5 allows zero. Earlier models reject thinkingConfig,
            // and Pro and Gemini 3 cannot turn thinking off this way.
            if model.starts_with("gemini-2.5-flash") {
                generation["thinkingConfig"] = json!({ "thinkingBudget": 0 });
            }
            let body = json!({
                "systemInstruction": { "parts": [{ "text": rendered.system }] },
                "contents": [{
                    "role": "user",
                    "parts": [{ "text": rendered.user }],
                }],
                "generationConfig": generation,
            });
            (url, headers, body)
        }
        _ => return Err(LlmError::UnsupportedProtocol),
    };

    let remote = remote_host(&url);
    let body = post_json(profile, url, headers, body, cancel)?;
    let value: Value = serde_json::from_slice(&body).map_err(|_| {
        LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::NotJson,
        }
    })?;
    let text = match profile.protocol {
        Protocol::OpenaiChat => openai_chat_text(&value)?,
        Protocol::OpenaiResponses => openai_responses_text(&value)?,
        Protocol::GeminiNative => gemini_text(&value)?,
        _ => return Err(LlmError::UnsupportedProtocol),
    };
    if text.trim().is_empty() {
        return Err(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::MissingTranslations,
        });
    }
    let segments = json_out::parse(&text, request, Origin::Cloud)?;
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
            endpoint: Endpoint::Remote(remote),
            parameters,
            usage: usage(profile.protocol, &value),
            prompt_template_version: prompt::TEMPLATE_VERSION.to_owned(),
            prompt_template_sha256: prompt::template_sha256(),
        },
    })
}

fn chat_completions_url(base: &str) -> Result<Url, LlmError> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(LlmError::InvalidBaseUrl);
    }
    let full = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else if origin_only(base) {
        format!("{base}/v1/chat/completions")
    } else {
        format!("{base}/chat/completions")
    };
    validated_url(full)
}

fn responses_url(base: &str) -> Result<Url, LlmError> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(LlmError::InvalidBaseUrl);
    }
    let full = if base.ends_with("/responses") {
        base.to_owned()
    } else if origin_only(base) {
        format!("{base}/v1/responses")
    } else {
        format!("{base}/responses")
    };
    validated_url(full)
}

/// Build the Gemini URL and headers. A query-key profile puts the secret in
/// `?key=`; an explicit header style sends it as `x-goog-api-key` instead.
fn gemini_request(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    base: &str,
    model: &str,
) -> Result<(Url, Vec<(&'static str, String)>), LlmError> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(LlmError::InvalidBaseUrl);
    }
    let full = if base.ends_with(":generateContent") {
        base.to_owned()
    } else if origin_only(base) {
        format!("{base}/v1beta/models/{model}:generateContent")
    } else if base.ends_with("/models") {
        format!("{base}/{model}:generateContent")
    } else {
        format!("{base}/models/{model}:generateContent")
    };
    let mut url = validated_url(full)?;
    let secret = credential.ok_or(LlmError::MissingCredential)?;
    let mut headers = base_headers(profile)?;
    if profile.auth_style == AuthStyle::QueryKey {
        url.query_pairs_mut().append_pair("key", secret.secret());
    } else {
        // Gemini reads its key from `x-goog-api-key`, never from an
        // Authorization or x-api-key header. The style dropdown offers those,
        // so the protocol ignores them here instead of sending a key Gemini
        // would discard.
        headers.push(("x-goog-api-key", secret.secret().to_owned()));
    }
    Ok((url, headers))
}

/// An OpenAI-shaped endpoint carries the key either as a header or, for a
/// gateway that asks for it, as `?key=`. Never silently drop it.
fn chat_url_and_headers(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
    mut url: Url,
) -> Result<(Url, Vec<(&'static str, String)>), LlmError> {
    if profile.auth_style == AuthStyle::QueryKey {
        let secret = credential.ok_or(LlmError::MissingCredential)?;
        url.query_pairs_mut().append_pair("key", secret.secret());
        return Ok((url, base_headers(profile)?));
    }
    let headers = auth_headers(profile, credential)?;
    Ok((url, headers))
}

fn base_headers(profile: &ProviderProfile) -> Result<Vec<(&'static str, String)>, LlmError> {
    let mut headers = vec![("content-type", "application/json".to_owned())];
    if let Some(referer) = &profile.headers.http_referer {
        crate::llm::provider::push_header(&mut headers, "http-referer", referer)?;
    }
    if let Some(title) = &profile.headers.x_title {
        crate::llm::provider::push_header(&mut headers, "x-title", title)?;
    }
    Ok(headers)
}

fn origin_only(base: &str) -> bool {
    Url::parse(base)
        .map(|url| url.path().is_empty() || url.path() == "/")
        .unwrap_or(false)
}

fn openai_chat_text(value: &Value) -> Result<String, LlmError> {
    let content = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .ok_or(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::NotJson,
        })?;
    match content {
        Value::String(text) => Ok(text.clone()),
        // Some gateways answer content as typed parts.
        Value::Array(parts) => Ok(parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")),
        _ => Err(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::NotJson,
        }),
    }
}

fn openai_responses_text(value: &Value) -> Result<String, LlmError> {
    // The raw Responses API carries text inside `output`; a gateway may also
    // expose the SDK's flattened `output_text`.
    if let Some(text) = value.get("output_text").and_then(Value::as_str) {
        return Ok(text.to_owned());
    }
    let output = value
        .get("output")
        .and_then(Value::as_array)
        .ok_or(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::NotJson,
        })?;
    let mut text = String::new();
    for item in output {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(parts) = item.get("content").and_then(Value::as_array) else {
            continue;
        };
        for part in parts {
            let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
            if kind == "output_text" || kind == "text" {
                if let Some(part) = part.get("text").and_then(Value::as_str) {
                    text.push_str(part);
                }
            }
        }
    }
    Ok(text)
}

fn gemini_text(value: &Value) -> Result<String, LlmError> {
    let candidate = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .ok_or(LlmError::InvalidOutput {
            origin: Origin::Cloud,
            invalid: InvalidOutput::NotJson,
        })?;
    let mut text = String::new();
    if let Some(parts) = candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
    {
        for part in parts {
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(part) = part.get("text").and_then(Value::as_str) {
                text.push_str(part);
            }
        }
    }
    Ok(text)
}

fn usage(protocol: Protocol, value: &Value) -> TranslationUsage {
    match protocol {
        Protocol::OpenaiChat => TranslationUsage {
            input_tokens: value
                .get("usage")
                .and_then(|usage| usage.get("prompt_tokens"))
                .and_then(Value::as_u64),
            output_tokens: value
                .get("usage")
                .and_then(|usage| usage.get("completion_tokens"))
                .and_then(Value::as_u64),
        },
        Protocol::OpenaiResponses => TranslationUsage {
            input_tokens: value
                .get("usage")
                .and_then(|usage| usage.get("input_tokens"))
                .and_then(Value::as_u64),
            output_tokens: value
                .get("usage")
                .and_then(|usage| usage.get("output_tokens"))
                .and_then(Value::as_u64),
        },
        Protocol::GeminiNative => TranslationUsage {
            input_tokens: value
                .get("usageMetadata")
                .and_then(|usage| usage.get("promptTokenCount"))
                .and_then(Value::as_u64),
            output_tokens: value
                .get("usageMetadata")
                .and_then(|usage| usage.get("candidatesTokenCount"))
                .and_then(Value::as_u64),
        },
        _ => TranslationUsage {
            input_tokens: None,
            output_tokens: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_accept_preset_root_and_full_forms() {
        assert_eq!(
            chat_completions_url("https://api.deepseek.com/v1")
                .unwrap()
                .as_str(),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.openai.com")
                .unwrap()
                .as_str(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            responses_url("https://api.openai.com/v1")
                .unwrap()
                .as_str(),
            "https://api.openai.com/v1/responses"
        );
    }

    #[test]
    fn gemini_path_joins_the_preset_and_the_origin() {
        assert_eq!(
            gemini_request(
                &gemini_profile("https://generativelanguage.googleapis.com/v1beta"),
                Some(&ProviderCredential::new("k".to_owned())),
                "https://generativelanguage.googleapis.com/v1beta",
                "gemini-2.0-flash"
            )
            .unwrap()
            .0
            .as_str(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.0-flash:generateContent?key=k"
        );
        assert_eq!(
            gemini_request(
                &gemini_profile("https://example.com"),
                Some(&ProviderCredential::new("k".to_owned())),
                "https://example.com",
                "m"
            )
            .unwrap()
            .0
            .path(),
            "/v1beta/models/m:generateContent"
        );
    }

    #[test]
    fn query_key_is_not_dropped_for_openai_and_gemini_ignores_foreign_header_styles() {
        let credential = ProviderCredential::new("secret".to_owned());
        let mut openai = gemini_profile("http://127.0.0.1:1234/v1");
        openai.protocol = Protocol::OpenaiChat;
        openai.auth_style = AuthStyle::QueryKey;
        let (url, headers) = chat_url_and_headers(
            &openai,
            Some(&credential),
            chat_completions_url("http://127.0.0.1:1234/v1").unwrap(),
        )
        .unwrap();
        assert!(url.as_str().ends_with("/chat/completions?key=secret"));
        assert!(!headers.iter().any(|(name, _)| *name == "authorization"));

        let mut gemini = gemini_profile("https://example.com/v1beta");
        gemini.auth_style = AuthStyle::XApiKey;
        let (url, headers) = gemini_request(
            &gemini,
            Some(&credential),
            "https://example.com/v1beta",
            "gemini-2.0-flash",
        )
        .unwrap();
        assert!(!url.as_str().contains("key="));
        assert!(headers
            .iter()
            .any(|(name, value)| *name == "x-goog-api-key" && value == "secret"));
        assert!(!headers.iter().any(|(name, _)| *name == "x-api-key"));
    }

    #[test]
    fn reads_text_from_each_protocol_shape() {
        assert_eq!(
            openai_chat_text(&json!({
                "choices": [{ "message": { "content": "{\"translations\":[]}" } }]
            }))
            .unwrap(),
            "{\"translations\":[]}"
        );
        assert_eq!(
            openai_chat_text(&json!({
                "choices": [{ "message": { "content": [{ "type": "text", "text": "a" }] } }]
            }))
            .unwrap(),
            "a"
        );
        assert_eq!(
            openai_responses_text(&json!({
                "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "b" }] }]
            }))
            .unwrap(),
            "b"
        );
        assert_eq!(
            gemini_text(&json!({
                "candidates": [{ "content": { "parts": [{ "text": "c" }] } }]
            }))
            .unwrap(),
            "c"
        );
    }

    fn gemini_profile(base: &str) -> ProviderProfile {
        let mut profile: ProviderProfile = serde_json::from_value(json!({
            "id": "019ba100-0000-7000-8000-000000000001",
            "name": "gemini",
            "kind": "cloud",
            "revision": 1,
            "enabled": true,
            "protocol": "gemini-native",
            "base_url": base,
            "api_key_ref": "provider/019ba100-0000-7000-8000-000000000001",
            "auth_style": "query-key",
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
        profile.base_url = Some(base.to_owned());
        profile
    }
}
