//! Provider profile and BYOK commands (T24).
//!
//! The key never crosses this boundary in the read direction: `provider_set_secret`
//! writes it to the OS secret store, `provider_test` only reports whether a
//! secret and a usable route exist, and the cloud gate refuses before any
//! socket is created when `settings.cloud_enabled` is false.

use serde::Deserialize;
use serde_json::{json, Value};

use transly_core::{
    ApiError, AuthStyle, EffortLevel, ErrorCode, Id, Label, Protocol, ProviderCapabilities, ProviderDefaults,
    ProviderHeaders, ProviderKind, ProviderLimits, ProviderModels, ProviderPricing, ProviderProfile,
    ProviderTransport, ResponseFormat,
};
use transly_runtime::llm::{ensure_route, probe_cloud, CancelToken, ProviderGate};
use transly_runtime::providers::{ensure_capabilities, ProtocolPlan, StructuredOutput};
use transly_runtime::secrets::{SecretRef, SecretStore};
use transly_store::{Database, StoreError};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::util::{new_id, now};
use crate::jobs::JobFailure;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderIdArgs {
    profile_id: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderTestArgs {
    profile_id: Id,
    /// Run a reachability probe against the endpoint instead of the route-only
    /// check. The preferences test button passes this; hermetic tests do not.
    #[serde(default)]
    probe: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderSecretArgs {
    profile_id: Id,
    secret: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderUpsertArgs {
    id: Option<Id>,
    name: String,
    protocol: Protocol,
    base_url: String,
    model: String,
    /// Optional override: gateways often keep one wire shape but expect a
    /// different auth header than the protocol's default.
    #[serde(default)]
    auth_style: Option<AuthStyle>,
    /// Azure Translator resource region. Stored only for `azure-translator`.
    #[serde(default)]
    region: Option<String>,
}

pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "provider_get" => {
            let args = decode::<ProviderIdArgs>(arguments)?;
            Ok(to_value(get(host.db.as_ref(), &args.profile_id)?)?)
        }
        "provider_set_secret" => {
            let args = decode::<ProviderSecretArgs>(arguments)?;
            set_secret(host.secrets.as_ref(), &args.profile_id, &args.secret)?;
            Ok(Value::Null)
        }
        "provider_clear_secret" => {
            let args = decode::<ProviderIdArgs>(arguments)?;
            clear_secret(host.secrets.as_ref(), &args.profile_id)?;
            Ok(Value::Null)
        }
        "provider_test" => {
            let args = decode::<ProviderTestArgs>(arguments)?;
            let profile = get(host.db.as_ref(), &args.profile_id)?;
            // The same resolution a real cloud call uses: an env-file key or a
            // smoke credential counts, so a validation run reports the route as
            // ready without a Keychain entry.
            let has_secret = profile.protocol.requires_credential_for(profile.auth_style)
                && host.resolve_credential(&profile).is_some();
            test_route(host.db.as_ref(), &profile, has_secret, args.probe)
        }
        "provider_upsert" => {
            let args = decode::<ProviderUpsertArgs>(arguments)?;
            Ok(to_value(upsert(host.db.as_ref(), args)?)?)
        }
        "provider_list" => list(host.db.as_ref()),
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

fn get(db: &Database, profile_id: &Id) -> Result<ProviderProfile, ApiError> {
    db.get_provider_profile(profile_id).map_err(store_error)
}

fn reference(profile_id: &Id) -> Result<SecretRef, ApiError> {
    SecretRef::provider(profile_id.as_str())
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "provider.invalid_reference", false))
}

/// Azure resource regions are short tokens such as `eastasia` or `west-europe`.
fn validate_region(region: &str) -> Result<String, ApiError> {
    const MAX_REGION_BYTES: usize = 64;
    let trimmed = region.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_REGION_BYTES
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "provider.invalid_region",
            false,
        ));
    }
    Ok(trimmed.to_owned())
}

fn set_secret(store: &dyn SecretStore, profile_id: &Id, secret: &str) -> Result<(), ApiError> {
    if secret.trim().is_empty() {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "provider.empty_secret",
            false,
        ));
    }
    store
        .set(&reference(profile_id)?, secret)
        .map_err(|_| api_error(ErrorCode::InternalError, "provider.secret_unavailable", true))
}

fn clear_secret(store: &dyn SecretStore, profile_id: &Id) -> Result<(), ApiError> {
    store
        .delete(&reference(profile_id)?)
        .map_err(|_| api_error(ErrorCode::InternalError, "provider.secret_unavailable", true))
}

/// Resolve the route without touching the network. A disabled cloud switch or a
/// missing secret is a typed failure; the returned plan never contains the key.
/// `has_secret` is the caller's credential resolution: an env-file or smoke key
/// counts, so a validation run does not need the OS store.
fn test_route(
    db: &Database,
    profile: &ProviderProfile,
    has_secret: bool,
    probe: bool,
) -> Result<Value, ApiError> {
    let settings = db
        .get_settings()
        .map_err(store_error)?
        .map(|record| record.value)
        .unwrap_or_default();
    if profile.kind == ProviderKind::Cloud && !settings.cloud_enabled {
        return Err(api_error(
            ErrorCode::ProviderDisabled,
            "provider.cloud_disabled",
            false,
        ));
    }
    // The same gate the Job uses. A protocol with no adapter must fail here
    // too, so "测试通过" can never promise a route the Job refuses.
    let gate = ProviderGate {
        cloud_enabled: settings.cloud_enabled,
        selected_profile_id: profile.id.clone(),
    };
    ensure_route(profile, &gate).map_err(|error| JobFailure::from(error).to_api())?;
    let plan = ensure_capabilities(profile).map_err(|_| {
        api_error(
            ErrorCode::InvalidArgument,
            "provider.unsupported_capability",
            false,
        )
    })?;
    if profile.kind == ProviderKind::Cloud
        && profile.protocol.requires_credential_for(profile.auth_style)
        && !has_secret
    {
        return Err(api_error(
            ErrorCode::InputRequired,
            "provider.missing_secret",
            false,
        ));
    }
    // A requested probe additionally proves the host answers: one lightweight
    // GET with a short timeout. A transport failure is classified the same way
    // a real request is, so the settings test reports why the route is unusable.
    let status = if probe && profile.kind == ProviderKind::Cloud {
        let result = probe_cloud(profile, &CancelToken::new()).map_err(JobFailure::from);
        let mut event = crate::logging::LogEvent::new(
            if result.is_ok() { "info" } else { "warn" },
            "providers",
            "provider_probe",
        );
        event.target_id = Some(profile.id.as_str().to_owned());
        match &result {
            Ok(status) => event.http_status = Some(*status),
            Err(failure) => {
                event.error_code = Some(failure.code.as_str().to_owned());
                event.message_key = Some(failure.message_key);
            }
        }
        crate::logging::log_event(event);
        Some(result?)
    } else {
        None
    };
    Ok(json!({
        "profile_id": profile.id.as_str(),
        "protocol": profile.protocol.as_str(),
        "auth_style": profile.auth_style.as_str(),
        "chat_path": plan.chat_path,
        "cloud_enabled": settings.cloud_enabled,
        "has_secret": has_secret,
        "status": status,
    }))
}

/// Build or replace a cloud provider profile and select it as the default.
///
/// The plan for the requested protocol fixes the auth style and capabilities,
/// so a stored profile can never ask a protocol for something it cannot
/// express. The write is one transaction: the profile row and the settings row
/// (default provider + preserved settings value, revision bumped) land or roll
/// back together.
fn upsert(db: &Database, args: ProviderUpsertArgs) -> Result<ProviderProfile, ApiError> {
    if args.protocol == Protocol::LlamaServer {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "provider.invalid_protocol",
            false,
        ));
    }
    let name = Label::try_from(args.name)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "provider.invalid_name", false))?;
    if args.base_url.trim().is_empty() {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "provider.invalid_base_url",
            false,
        ));
    }
    let model = Label::try_from(args.model)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "provider.invalid_model", false))?;

    let region = match args.region.as_deref() {
        Some(region) => Some(validate_region(region)?),
        None => None,
    };
    // The region header is an Azure Translator resource attribute; a profile of
    // any other protocol must not carry it.
    let subscription_region = if args.protocol == Protocol::AzureTranslator {
        region
    } else {
        None
    };

    let plan = ProtocolPlan::for_protocol(args.protocol);
    let auth_style = args.auth_style.unwrap_or(plan.auth_style);
    let id = args.id.unwrap_or_else(new_id);
    let base_url = Some(args.base_url);

    db.write(move |tx| {
        let previous = tx.provider_profile(&id)?;
        let current = transly_store::fetch::settings(tx.connection())?;
        let (settings_revision, settings_value) = match current {
            Some(record) => (record.revision + 1, record.value),
            None => (1, transly_core::Settings::default()),
        };
        let replacing = previous.is_some();
        let (revision, created_at) = match previous {
            Some(stored) if matches!(args.protocol, Protocol::GoogleWeb | Protocol::MicrosoftEdge)
                && stored.protocol == args.protocol
                && stored.enabled
                && stored.base_url == base_url
                && stored.name == name
                && stored.models.translate.as_ref() == Some(&model)
                && stored.auth_style == args.auth_style.unwrap_or(plan.auth_style)
            => {
                tx.write_settings(settings_revision, Some(&id), &settings_value, &now())?;
                return Ok(stored);
            }
            Some(profile) => (profile.revision + 1, profile.created_at),
            None => (1u32, now()),
        };
        let updated_at = now();
        let profile = ProviderProfile {
            id: id.clone(),
            name: name.clone(),
            kind: ProviderKind::Cloud,
            revision,
            enabled: true,
            protocol: args.protocol,
            base_url,
            api_key_ref: if args.protocol.requires_credential_for(auth_style) {
                Some(format!("provider/{}", id.as_str()))
            } else {
                None
            },
            auth_style,
            model_ref: None,
            models: ProviderModels {
                translate: Some(model.clone()),
                structured: None,
                fast: None,
                vision: None,
            },
            capabilities: ProviderCapabilities {
                stream: plan.streaming,
                json_object: plan.structured_output == StructuredOutput::JsonObject,
                json_schema: plan.structured_output == StructuredOutput::JsonSchema,
                thinking_toggle: plan.thinking,
                effort_levels: Vec::new(),
                vision: false,
                max_context: None,
            },
            pricing: ProviderPricing {
                input: None,
                output: None,
                cache_read: None,
                currency: Label::try_from("USD".to_owned()).expect("currency label"),
            },
            limits: ProviderLimits {
                rpm: None,
                tpm: None,
                concurrency: None,
                rpd: None,
            },
            defaults: ProviderDefaults {
                temperature: 0.2,
                max_tokens: 1024,
                thinking: false,
                effort: EffortLevel::None,
                response_format: ResponseFormat::None,
            },
            transport: ProviderTransport {
                timeout_ms: 120000,
                max_retries: 2,
                proxy_ref: None,
            },
            headers: ProviderHeaders {
                http_referer: None,
                x_title: None,
                subscription_region,
            },
            runtime: None,
            created_at,
            updated_at: updated_at.clone(),
        };
        if replacing {
            // Replace the row. Referencing rows use `ON DELETE SET NULL`; the
            // settings write below re-points the default selection.
            tx.connection()
                .execute(
                    "DELETE FROM provider_profile WHERE id = ?1",
                    [id.as_str()],
                )?;
        }
        tx.insert_provider_profile(&profile)?;

        tx.write_settings(settings_revision, Some(&id), &settings_value, &updated_at)?;
        Ok(profile)
    })
    .map_err(store_error)
}

/// List every stored provider profile plus the selected default id.
fn list(db: &Database) -> Result<Value, ApiError> {
    let items = db
        .read(|connection| {
            let mut statement = connection.prepare("SELECT id FROM provider_profile ORDER BY id")?;
            let mut rows = statement.query([])?;
            let mut profiles = Vec::new();
            while let Some(row) = rows.next()? {
                let raw = row.get::<_, String>(0)?;
                let id = Id::try_from(raw).map_err(StoreError::Corrupt)?;
                if let Some(profile) = transly_store::fetch::provider_profile(connection, &id)? {
                    profiles.push(profile);
                }
            }
            Ok(profiles)
        })
        .map_err(store_error)?;
    let default_profile_id = db
        .get_settings()
        .map_err(store_error)?
        .and_then(|record| record.default_provider_profile_id);
    Ok(json!({
        "items": items,
        "default_profile_id": default_profile_id,
    }))
}

fn decode<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments).map_err(|_| {
        api_error(
            ErrorCode::InvalidArgument,
            "command.invalid_arguments",
            false,
        )
    })
}

fn store_error(error: transly_store::StoreError) -> ApiError {
    JobFailure::from(error).to_api()
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|_| {
        api_error(ErrorCode::InternalError, "command.serialize", false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use transly_core::Protocol;
    use transly_runtime::secrets::{MemorySecretStore, SecretStore};

    const PROFILE_ID: &str = "019ba100-0000-7000-8000-000000000001";

    fn profile(protocol: Protocol) -> ProviderProfile {
        let mut profile: ProviderProfile = serde_json::from_value(json!({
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

    fn keyless_profile(protocol: Protocol) -> ProviderProfile {
        let mut profile = profile(protocol);
        profile.auth_style = AuthStyle::None;
        profile.api_key_ref = None;
        profile.capabilities = transly_core::ProviderCapabilities {
            stream: false,
            json_object: false,
            json_schema: false,
            thinking_toggle: false,
            effort_levels: Vec::new(),
            vision: false,
            max_context: None,
        };
        profile
    }

    fn database() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().expect("temp data root");
        let db = Database::open(dir.path()).expect("store");
        (dir, db)
    }

    fn id() -> Id {
        Id::try_from(PROFILE_ID.to_owned()).expect("id")
    }

    #[test]
    fn cloud_disabled_refuses_before_any_secret_lookup() {
        let (_dir, db) = database();
        let canonical = profile(Protocol::AnthropicMessages);
        db.insert_provider_profile(canonical.clone())
            .expect("insert");
        let error = test_route(&db, &canonical, false, false).expect_err("cloud off");
        assert_eq!(error.code, ErrorCode::ProviderDisabled);
    }

    #[test]
    fn cloud_enabled_without_secret_requires_input() {
        let (_dir, db) = database();
        let canonical = profile(Protocol::AnthropicMessages);
        db.insert_provider_profile(canonical.clone())
            .expect("insert");
        db.write_settings(1, None, cloud_enabled(), now()).expect("settings");
        let error = test_route(&db, &canonical, false, false).expect_err("missing secret");
        assert_eq!(error.code, ErrorCode::InputRequired);
    }

    #[test]
    fn cloud_enabled_with_secret_returns_the_plan_without_the_key() {
        let (_dir, db) = database();
        let canonical = profile(Protocol::AnthropicMessages);
        db.insert_provider_profile(canonical.clone())
            .expect("insert");
        db.write_settings(1, None, cloud_enabled(), now()).expect("settings");
        let store = MemorySecretStore::new();
        set_secret(&store, &id(), "sk-secret-value").expect("set");

        let route = test_route(&db, &canonical, true, false).expect("route");
        assert_eq!(route["protocol"], "anthropic-messages");
        assert_eq!(route["auth_style"], "bearer");
        assert_eq!(route["has_secret"], true);
        assert!(!route.to_string().contains("sk-secret-value"));
        assert_eq!(
            store.get(&reference(&id()).unwrap()).unwrap(),
            Some("sk-secret-value".to_owned())
        );
    }

    #[test]
    fn a_keyless_protocol_reports_the_route_without_a_secret() {
        let (_dir, db) = database();
        let canonical = keyless_profile(Protocol::GoogleWeb);
        db.insert_provider_profile(canonical.clone())
            .expect("insert");
        db.write_settings(1, None, cloud_enabled(), now()).expect("settings");

        let route = test_route(&db, &canonical, false, false).expect("keyless route");
        assert_eq!(route["protocol"], "google-web");
        assert_eq!(route["auth_style"], "none");
        assert_eq!(route["chat_path"], "");
        assert_eq!(route["has_secret"], false);
    }

    #[test]
    fn empty_secret_is_rejected() {
        let store = MemorySecretStore::new();
        let error = set_secret(&store, &id(), "   ").expect_err("empty");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    fn cloud_enabled() -> transly_core::Settings {
        let mut settings = transly_core::Settings::default();
        settings.cloud_enabled = true;
        settings
    }

    fn now() -> transly_core::Time {
        transly_core::Time::try_from("2026-12-05T00:00:00.000Z".to_owned()).expect("time")
    }
}
