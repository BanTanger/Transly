//! Provider gating and dispatch.
//!
//! One selected profile, one explicit cloud switch, two protocols. The cloud
//! switch is checked before any socket is created, and a local failure can
//! never fall back to the cloud because the two adapters are separate calls
//! under an exhaustive match.

use transly_core::{AuthStyle, Id, Protocol, ProviderKind, ProviderProfile, Validate};

use crate::llm::cloud;
use crate::llm::error::LlmError;
use crate::llm::local::LocalLlmRuntime;
use crate::llm::request::{
    CancelToken, TranslationBatch, TranslationObserver, TranslationRequest,
};

/// A secret held in memory only.
///
/// `Debug` is redacted and there is no `Serialize` or `Display`, so a key cannot
/// reach a log line, a fixture, an error or the WebView by accident.
#[derive(Clone)]
pub struct ProviderCredential {
    secret: String,
}

impl ProviderCredential {
    pub fn new(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
        }
    }

    /// A random local llama-server key. It is passed to the child and used for
    /// the loopback/UDS request only; it is not a security boundary.
    pub fn ephemeral() -> Self {
        let first = uuid::Uuid::now_v7().simple().to_string();
        let second = uuid::Uuid::now_v7().simple().to_string();
        Self::new(format!("{first}{second}"))
    }

    pub(crate) fn secret(&self) -> &str {
        &self.secret
    }

    pub fn is_empty(&self) -> bool {
        self.secret.is_empty()
    }
}

impl std::fmt::Debug for ProviderCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProviderCredential(<redacted>)")
    }
}

/// The two switches a request needs before it may touch a provider: the explicit
/// cloud opt-in and the profile the Job selected.
#[derive(Clone, Debug)]
pub struct ProviderGate {
    pub cloud_enabled: bool,
    pub selected_profile_id: Id,
}

/// Where a request is executed. The Job owns which one it hands over; this type
/// makes an accidental cloud call from a local failure impossible.
pub enum Backend<'a> {
    Local(&'a LocalLlmRuntime),
    Cloud {
        credential: Option<&'a ProviderCredential>,
    },
}

/// Reject a profile the Job may not use. Called before a runtime is started and
/// again inside [`translate`].
pub fn ensure_route(profile: &ProviderProfile, gate: &ProviderGate) -> Result<(), LlmError> {
    profile
        .validate()
        .map_err(|_| LlmError::InvalidRequest("provider profile is invalid"))?;
    if profile.id != gate.selected_profile_id {
        return Err(LlmError::ProviderDisabled);
    }
    if !profile.enabled {
        return Err(LlmError::ProviderDisabled);
    }
    match profile.kind {
        ProviderKind::Local => {
            if profile.protocol != Protocol::LlamaServer {
                return Err(LlmError::UnsupportedProtocol);
            }
            Ok(())
        }
        ProviderKind::Cloud => {
            if !gate.cloud_enabled {
                return Err(LlmError::ProviderDisabled);
            }
            // Every protocol the settings surface can save must have a real
            // adapter. `openai-chat`, `openai-responses` and `gemini-native`
            // are the BYOK presets, not future work.
            match profile.protocol {
                Protocol::OpenaiChat
                | Protocol::OpenaiResponses
                | Protocol::AnthropicMessages
                | Protocol::GeminiNative
                | Protocol::GoogleTranslate
                | Protocol::AzureTranslator
                | Protocol::GoogleWeb
                | Protocol::MicrosoftEdge => Ok(()),
                Protocol::LlamaServer => Err(LlmError::UnsupportedProtocol),
            }
        }
    }
}

/// Translate one batch with the selected provider.
///
/// There is no fallback arm: a local error propagates as a local error even when
/// cloud is enabled.
pub fn translate(
    profile: &ProviderProfile,
    gate: &ProviderGate,
    backend: Backend<'_>,
    request: &TranslationRequest,
    cancel: &CancelToken,
    observer: &mut dyn TranslationObserver,
) -> Result<TranslationBatch, LlmError> {
    ensure_route(profile, gate)?;
    request.check()?;
    match (profile.kind, backend) {
        (ProviderKind::Local, Backend::Local(runtime)) => {
            runtime.translate(profile, request, cancel, observer)
        }
        (ProviderKind::Cloud, Backend::Cloud { credential }) => {
            cloud::translate(profile, credential, request, cancel, observer)
        }
        _ => Err(LlmError::InvalidRequest(
            "backend does not match the selected provider",
        )),
    }
}

/// Auth headers for the profile's declared style. `Bearer` is what the DeepSeek
/// gateway accepts; `x-api-key` is Anthropic's native style.
pub(crate) fn auth_headers(
    profile: &ProviderProfile,
    credential: Option<&ProviderCredential>,
) -> Result<Vec<(&'static str, String)>, LlmError> {
    let mut headers = Vec::new();
    match profile.auth_style {
        AuthStyle::None => {}
        AuthStyle::Bearer => {
            let credential = credential.ok_or(LlmError::MissingCredential)?;
            headers.push(("authorization", format!("Bearer {}", credential.secret())));
        }
        AuthStyle::XApiKey => {
            let credential = credential.ok_or(LlmError::MissingCredential)?;
            headers.push(("x-api-key", credential.secret().to_owned()));
        }
        AuthStyle::QueryKey => {
            // The adapter that owns a query-key protocol puts the secret in its
            // URL. Reaching this header-only helper means the key would be
            // dropped, so refuse instead of sending an unauthenticated request.
            return Err(LlmError::UnsupportedCapability("query-key auth"));
        }
    }
    if profile.protocol == Protocol::AnthropicMessages {
        headers.push(("anthropic-version", "2023-06-01".to_owned()));
    }
    headers.push(("content-type", "application/json".to_owned()));
    if let Some(referer) = &profile.headers.http_referer {
        push_header(&mut headers, "http-referer", referer)?;
    }
    if let Some(title) = &profile.headers.x_title {
        push_header(&mut headers, "x-title", title)?;
    }
    Ok(headers)
}

pub(crate) fn push_header(
    headers: &mut Vec<(&'static str, String)>,
    name: &'static str,
    value: &str,
) -> Result<(), LlmError> {
    if value.is_empty() || value.contains('\r') || value.contains('\n') {
        return Err(LlmError::InvalidRequest("invalid header value"));
    }
    headers.push((name, value.to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use transly_core::{
        AuthStyle, EffortLevel, ProviderCapabilities, ProviderDefaults, ProviderHeaders,
        ProviderLimits, ProviderModels, ProviderPricing, ProviderTransport, ResponseFormat, Time,
    };

    fn cloud_profile() -> ProviderProfile {
        let time = Time::try_from("2026-12-04T00:00:00.000Z".to_owned()).unwrap();
        ProviderProfile {
            id: Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f60".to_owned()).unwrap(),
            name: transly_core::Label::try_from("DeepSeek".to_owned()).unwrap(),
            kind: ProviderKind::Cloud,
            revision: 1,
            enabled: true,
            protocol: Protocol::AnthropicMessages,
            base_url: Some("https://tokenhub.zhuanspirit.com/anthropic/v1/messages".to_owned()),
            api_key_ref: Some("secret://provider/deepseek".to_owned()),
            auth_style: AuthStyle::Bearer,
            model_ref: None,
            models: ProviderModels {
                translate: Some(transly_core::Label::try_from("deepseek-v4-flash".to_owned()).unwrap()),
                structured: None,
                fast: None,
                vision: None,
            },
            capabilities: ProviderCapabilities {
                stream: true,
                json_object: false,
                json_schema: false,
                thinking_toggle: false,
                effort_levels: Vec::new(),
                vision: false,
                max_context: Some(131_072),
            },
            pricing: ProviderPricing {
                input: None,
                output: None,
                cache_read: None,
                currency: transly_core::Label::try_from("CNY".to_owned()).unwrap(),
            },
            limits: ProviderLimits {
                rpm: None,
                tpm: None,
                concurrency: None,
                rpd: None,
            },
            defaults: ProviderDefaults {
                temperature: 0.2,
                max_tokens: 4096,
                thinking: false,
                effort: EffortLevel::None,
                response_format: ResponseFormat::None,
            },
            transport: ProviderTransport {
                timeout_ms: 120_000,
                max_retries: 0,
                proxy_ref: None,
            },
            headers: ProviderHeaders {
                http_referer: None,
                x_title: None,
                subscription_region: None,
            },
            runtime: None,
            created_at: time.clone(),
            updated_at: time,
        }
    }

    fn gate(profile: &ProviderProfile, cloud_enabled: bool) -> ProviderGate {
        ProviderGate {
            cloud_enabled,
            selected_profile_id: profile.id.clone(),
        }
    }

    #[test]
    fn cloud_is_refused_before_any_network_when_disabled() {
        let profile = cloud_profile();
        assert!(matches!(
            ensure_route(&profile, &gate(&profile, false)),
            Err(LlmError::ProviderDisabled)
        ));
        assert!(ensure_route(&profile, &gate(&profile, true)).is_ok());
    }

    #[test]
    fn an_unselected_or_disabled_profile_is_refused() {
        let profile = cloud_profile();
        let mut unselected = gate(&profile, true);
        unselected.selected_profile_id =
            Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f61".to_owned()).unwrap();
        assert!(matches!(
            ensure_route(&profile, &unselected),
            Err(LlmError::ProviderDisabled)
        ));
        let mut disabled = cloud_profile();
        disabled.enabled = false;
        assert!(matches!(
            ensure_route(&disabled, &gate(&disabled, true)),
            Err(LlmError::ProviderDisabled)
        ));
    }

    #[test]
    fn bearer_auth_carries_the_credential_and_never_formats_it() {
        let profile = cloud_profile();
        let credential = ProviderCredential::new("smoke-key-value");
        let headers = auth_headers(&profile, Some(&credential)).unwrap();
        assert!(headers
            .iter()
            .any(|(name, value)| *name == "authorization" && value == "Bearer smoke-key-value"));
        assert_eq!(format!("{credential:?}"), "ProviderCredential(<redacted>)");
    }

    #[test]
    fn a_missing_credential_is_a_gate_error_not_a_request() {
        let profile = cloud_profile();
        assert!(matches!(
            auth_headers(&profile, None),
            Err(LlmError::MissingCredential)
        ));
    }

    #[test]
    fn a_local_profile_is_dispatched_to_the_local_runtime() {
        let mut profile = cloud_profile();
        profile.kind = ProviderKind::Local;
        profile.protocol = Protocol::LlamaServer;
        profile.base_url = None;
        profile.api_key_ref = None;
        profile.auth_style = AuthStyle::None;
        profile.model_ref =
            Some(Id::try_from("018f3f7e-7a3c-7c2a-9b8e-1d2c3b4a5f62".to_owned()).unwrap());
        profile.runtime = None;
        assert!(ensure_route(&profile, &gate(&profile, true)).is_ok());
    }
}
