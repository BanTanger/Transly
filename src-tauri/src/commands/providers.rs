//! Provider profile and BYOK commands (T24).
//!
//! The key never crosses this boundary in the read direction: `provider_set_secret`
//! writes it to the OS secret store, `provider_test` only reports whether a
//! secret and a usable route exist, and the cloud gate refuses before any
//! socket is created when `settings.cloud_enabled` is false.

use serde::Deserialize;
use serde_json::{json, Value};

use transly_core::{ApiError, ErrorCode, Id, ProviderKind, ProviderProfile, Validate};
use transly_runtime::providers::ensure_capabilities;
use transly_runtime::secrets::{SecretRef, SecretStore};
use transly_store::Database;

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::JobFailure;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderIdArgs {
    profile_id: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderSecretArgs {
    profile_id: Id,
    secret: String,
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
            let args = decode::<ProviderIdArgs>(arguments)?;
            test_route(host.db.as_ref(), host.secrets.as_ref(), &args.profile_id)
        }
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
fn test_route(
    db: &Database,
    store: &dyn SecretStore,
    profile_id: &Id,
) -> Result<Value, ApiError> {
    let profile = get(db, profile_id)?;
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
    let plan = ensure_capabilities(&profile).map_err(|_| {
        api_error(
            ErrorCode::InvalidArgument,
            "provider.unsupported_capability",
            false,
        )
    })?;
    let has_secret = store
        .get(&reference(profile_id)?)
        .map_err(|_| api_error(ErrorCode::InternalError, "provider.secret_unavailable", true))?
        .is_some();
    if profile.kind == ProviderKind::Cloud && !has_secret {
        return Err(api_error(
            ErrorCode::InputRequired,
            "provider.missing_secret",
            false,
        ));
    }
    Ok(json!({
        "profile_id": profile_id.as_str(),
        "protocol": profile.protocol.as_str(),
        "auth_style": plan.auth_style.as_str(),
        "chat_path": plan.chat_path,
        "cloud_enabled": settings.cloud_enabled,
        "has_secret": has_secret,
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
        db.insert_provider_profile(profile(Protocol::AnthropicMessages))
            .expect("insert");
        let store = MemorySecretStore::new();
        let error = test_route(&db, &store, &id()).expect_err("cloud off");
        assert_eq!(error.code, ErrorCode::ProviderDisabled);
    }

    #[test]
    fn cloud_enabled_without_secret_requires_input() {
        let (_dir, db) = database();
        db.insert_provider_profile(profile(Protocol::AnthropicMessages))
            .expect("insert");
        db.write_settings(1, None, cloud_enabled(), now()).expect("settings");
        let store = MemorySecretStore::new();
        let error = test_route(&db, &store, &id()).expect_err("missing secret");
        assert_eq!(error.code, ErrorCode::InputRequired);
    }

    #[test]
    fn cloud_enabled_with_secret_returns_the_plan_without_the_key() {
        let (_dir, db) = database();
        db.insert_provider_profile(profile(Protocol::AnthropicMessages))
            .expect("insert");
        db.write_settings(1, None, cloud_enabled(), now()).expect("settings");
        let store = MemorySecretStore::new();
        set_secret(&store, &id(), "sk-secret-value").expect("set");

        let route = test_route(&db, &store, &id()).expect("route");
        assert_eq!(route["protocol"], "anthropic-messages");
        assert_eq!(route["auth_style"], "x-api-key");
        assert_eq!(route["has_secret"], true);
        assert!(!route.to_string().contains("sk-secret-value"));
        assert_eq!(
            store.get(&reference(&id()).unwrap()).unwrap(),
            Some("sk-secret-value".to_owned())
        );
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
