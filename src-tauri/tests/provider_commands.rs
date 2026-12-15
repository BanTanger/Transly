//! T24 command-surface acceptance: a saved OS secret plus `Settings.cloud_enabled`
//! make a real cloud translation possible, and a disabled switch refuses before
//! any socket. Hermetic: no engine process is started and no network is touched.
//!
//! These tests drive the same `invoke_checked` entry the Tauri command wrapper
//! uses, over a host opened without an engine (`JobHost::open_hermetic`).

use std::sync::Arc;

use serde_json::{json, Value};
use transly_app::config_env::ConfigSecretStore;
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_core::{ApiError, ErrorCode, Id, Settings};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::llm::ProviderCredential;
use transly_runtime::secrets::{MemorySecretStore, SecretStore, UnavailableSecretStore};

const PROFILE_ID: &str = "019ba100-0000-7000-8000-000000000001";

fn id(value: &str) -> Id {
    Id::try_from(value.to_owned()).expect("uuid v7")
}

fn host() -> (tempfile::TempDir, UiHost) {
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_secret_store(Arc::new(MemorySecretStore::new()));
    let host = JobHost::open_hermetic(config).expect("hermetic job host");
    (root, UiHost::new(Some(host)))
}

fn upsert(host: &UiHost, protocol: &str) -> Value {
    invoke_checked(
        host,
        "provider_upsert",
        Some(json!({
            "name": "test-cloud",
            "protocol": protocol,
            "base_url": "https://api.example.com",
            "model": "test-model",
        })),
    )
    .expect("provider_upsert")
}

fn upsert_with_id(host: &UiHost, profile_id: &str) -> Value {
    invoke_checked(
        host,
        "provider_upsert",
        Some(json!({
            "id": profile_id,
            "name": "test-cloud",
            "protocol": "anthropic-messages",
            "base_url": "https://api.example.com",
            "model": "test-model",
        })),
    )
    .expect("provider_upsert with id")
}

fn set_secret(host: &UiHost, profile_id: &str, secret: &str) {
    invoke_checked(
        host,
        "provider_set_secret",
        Some(json!({ "profile_id": profile_id, "secret": secret })),
    )
    .expect("provider_set_secret");
}

fn set_cloud_enabled(host: &UiHost, enabled: bool) {
    let mut settings = Settings::default();
    settings.cloud_enabled = enabled;
    invoke_checked(
        host,
        "settings_set",
        Some(json!({ "value": settings })),
    )
    .expect("settings_set");
}

fn create_text_job(host: &UiHost) -> Result<Value, ApiError> {
    invoke_checked(
        host,
        "create_text_job",
        Some(json!({
            "client_request_id": id("019ba100-0000-7000-8000-0000000000ff").as_str(),
            "text": "今日は晴れです。\n",
            "source_lang": "ja",
        })),
    )
}

#[test]
fn upsert_then_list_reports_the_selected_default() {
    let (_root, host) = host();
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id");
    assert_eq!(profile["name"], "test-cloud");
    assert_eq!(profile["protocol"], "anthropic-messages");
    assert_eq!(profile["kind"], "cloud");
    assert_eq!(profile["enabled"], true);
    assert_eq!(profile["models"]["translate"], "test-model");
    assert_eq!(profile["api_key_ref"], format!("provider/{profile_id}"));
    assert_eq!(profile["revision"], 1);

    let listing = invoke_checked(&host, "provider_list", Some(json!({}))).expect("provider_list");
    let items = listing["items"].as_array().expect("items");
    // The v5 migration seeds the two keyless presets next to the upserted one.
    assert_eq!(items.len(), 3);
    assert!(
        items.iter().any(|item| item["id"] == profile["id"]),
        "the upserted profile is listed"
    );
    let protocols: Vec<&str> = items
        .iter()
        .filter_map(|item| item["protocol"].as_str())
        .collect();
    assert!(protocols.contains(&"google-web"));
    assert!(protocols.contains(&"microsoft-edge"));
    assert_eq!(
        listing["default_profile_id"].as_str().expect("default id"),
        profile_id
    );

    host.shutdown();
}

#[test]
fn upsert_with_the_same_id_bumps_the_revision() {
    let (_root, host) = host();
    let first = upsert_with_id(&host, PROFILE_ID);
    assert_eq!(first["revision"], 1);
    let second = upsert_with_id(&host, PROFILE_ID);
    assert_eq!(second["revision"], 2);
    assert_eq!(second["id"], first["id"]);

    let listing = invoke_checked(&host, "provider_list", Some(json!({}))).expect("provider_list");
    assert_eq!(
        listing["items"].as_array().expect("items").len(),
        3,
        "the two keyless seeds plus the upserted profile"
    );

    host.shutdown();
}

#[test]
fn selecting_the_other_seed_keeps_both_profiles_and_cloud_off() {
    let (_root, host) = host();
    let list = || invoke_checked(&host, "provider_list", Some(json!({}))).unwrap();
    let before = list();
    let microsoft = "019ba100-0000-7000-8000-00000000b002";
    invoke_checked(&host, "provider_upsert", Some(json!({
        "id": microsoft,
        "name": "Microsoft 翻译（免费）",
        "protocol": "microsoft-edge",
        "base_url": "https://edge.microsoft.com/translate/translatetext",
        "model": "nmt",
    }))).expect("select Microsoft");
    let after = list();
    assert_eq!(after["default_profile_id"], microsoft);
    assert_eq!(after["items"], before["items"]);
    assert_eq!(create_text_job(&host).unwrap_err().message_key.as_str(), "provider.cloud_disabled");
    host.shutdown();
}

#[test]
fn cloud_disabled_refuses_provider_test_and_create_text_job_before_any_socket() {
    let (_root, host) = host();
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id").to_owned();
    set_secret(&host, &profile_id, "sk-secret-value");

    let test_error = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id })),
    )
    .expect_err("provider_test must refuse while cloud is disabled");
    assert_eq!(test_error.code, ErrorCode::ProviderDisabled);

    let job_error = create_text_job(&host).expect_err("create_text_job must refuse while cloud is disabled");
    assert_eq!(job_error.code, ErrorCode::ProviderDisabled);
    assert_eq!(job_error.message_key.as_str(), "provider.cloud_disabled");

    host.shutdown();
}

#[test]
fn unauthenticated_openai_gateways_use_the_same_route_for_test_and_job() {
    for protocol in ["openai-chat", "openai-responses"] {
        let (_root, host) = host();
        let profile = invoke_checked(
            &host,
            "provider_upsert",
            Some(json!({
                "name": "loopback",
                "protocol": protocol,
                "base_url": "http://127.0.0.1:8080/v1",
                "model": "local",
                "auth_style": "none",
            })),
        )
        .expect("save compatible endpoint");
        assert_eq!(profile["api_key_ref"], Value::Null);
        let test = || invoke_checked(
            &host,
            "provider_test",
            Some(json!({ "profile_id": profile["id"] })),
        );
        assert_eq!(test().unwrap_err().code, ErrorCode::ProviderDisabled);
        set_cloud_enabled(&host, true);
        let route = test().expect("no key required");
        assert_eq!(route["auth_style"], "none");
        assert_eq!(route["has_secret"], false);
        create_text_job(&host).expect("the job accepts the tested route");
        host.shutdown();
    }
}

#[test]
fn a_keyless_protocol_stores_no_key_reference_and_routes_without_a_secret() {
    let (_root, host) = host();
    let profile = upsert(&host, "google-web");
    assert_eq!(profile["protocol"], "google-web");
    assert_eq!(profile["auth_style"], "none");
    assert_eq!(profile["api_key_ref"], Value::Null);
    set_cloud_enabled(&host, true);

    let profile_id = profile["id"].as_str().expect("profile id");
    let route = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id })),
    )
    .expect("a keyless route needs no secret");
    assert_eq!(route["protocol"], "google-web");
    assert_eq!(route["auth_style"], "none");
    assert_eq!(route["has_secret"], false);

    host.shutdown();
}

#[test]
fn cloud_enabled_without_a_secret_only_refuses_on_the_missing_secret() {
    let (_root, host) = host();
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id").to_owned();
    set_cloud_enabled(&host, true);

    // The route check distinguishes a disabled switch from a missing secret.
    let test_error = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id })),
    )
    .expect_err("provider_test must require a secret");
    assert_eq!(test_error.code, ErrorCode::InputRequired);

    // Job creation refuses at credential resolution: PROVIDER_DISABLED, never a
    // socket. It must not fall back to local or report a cloud request failure.
    let job_error = create_text_job(&host).expect_err("create_text_job must refuse without a key");
    assert_eq!(job_error.code, ErrorCode::ProviderDisabled);
    assert_eq!(job_error.message_key.as_str(), "error.provider_missing_secret");

    host.shutdown();
}

#[test]
fn cloud_enabled_with_a_secret_resolves_the_route_without_the_key() {
    let (_root, host) = host();
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id").to_owned();
    set_secret(&host, &profile_id, "sk-secret-value");
    set_cloud_enabled(&host, true);

    let route = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id })),
    )
    .expect("provider_test");
    assert_eq!(route["has_secret"], true);
    assert_eq!(route["auth_style"], "x-api-key");
    assert_eq!(route["protocol"], "anthropic-messages");
    assert!(!route.to_string().contains("sk-secret-value"));

    host.shutdown();
}

#[test]
fn machine_translation_profiles_store_the_azure_region_and_validate_it() {
    let (_root, host) = host();
    let azure = invoke_checked(
        &host,
        "provider_upsert",
        Some(json!({
            "name": "Microsoft 翻译",
            "protocol": "azure-translator",
            "base_url": "https://api.cognitive.microsofttranslator.com/translate",
            "model": "nmt",
            "region": "eastasia",
        })),
    )
    .expect("azure upsert");
    assert_eq!(azure["protocol"], "azure-translator");
    assert_eq!(azure["headers"]["Ocp-Apim-Subscription-Region"], "eastasia");
    let azure_id = azure["id"].as_str().expect("azure id").to_owned();
    set_secret(&host, &azure_id, "azure-key-value");
    set_cloud_enabled(&host, true);

    let route = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": azure_id })),
    )
    .expect("azure route");
    assert_eq!(route["protocol"], "azure-translator");
    assert_eq!(route["auth_style"], "x-api-key");
    assert_eq!(route["chat_path"], "/translate");
    assert!(!route.to_string().contains("azure-key-value"));

    let google = upsert(&host, "google-translate");
    assert_eq!(google["protocol"], "google-translate");
    assert!(
        google["headers"]
            .get("Ocp-Apim-Subscription-Region")
            .is_none(),
        "a Google profile must not carry a region"
    );

    for region in ["east asia", "a\nb", "   "] {
        let error = invoke_checked(
            &host,
            "provider_upsert",
            Some(json!({
                "name": "bad region",
                "protocol": "azure-translator",
                "base_url": "https://api.cognitive.microsofttranslator.com/translate",
                "model": "nmt",
                "region": region,
            })),
        )
        .expect_err("invalid region");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    host.shutdown();
}

#[test]
fn an_env_file_credential_resolves_the_route_without_the_os_store() {
    // The startup seam hands the env-file key in as the in-memory credential
    // and leaves the OS store empty, exactly like a re-signed validation build
    // whose Keychain access was revoked.
    let root = tempfile::tempdir().expect("data root");
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_secret_store(Arc::new(MemorySecretStore::new()))
        .with_provider_credential(ProviderCredential::new("sk-env-file".to_owned()));
    let host = UiHost::new(Some(JobHost::open_hermetic(config).expect("hermetic job host")));
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id").to_owned();
    set_cloud_enabled(&host, true);

    let route = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id })),
    )
    .expect("provider_test");
    assert_eq!(route["has_secret"], true);
    assert!(!route.to_string().contains("sk-env-file"));

    host.shutdown();
}

#[test]
fn a_config_file_key_saves_and_resolves_without_an_os_store() {
    // Every target outside macOS answers `Unavailable` from the OS store, so a
    // save has to land in the operator's file and survive a restart.
    let root = tempfile::tempdir().expect("data root");
    let path = root.path().join("config.env");
    let store = || {
        Arc::new(ConfigSecretStore::new(
            Box::new(UnavailableSecretStore),
            Some(path.clone()),
        )) as Arc<dyn SecretStore>
    };
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_secret_store(store());
    let host = UiHost::new(Some(JobHost::open_hermetic(config).expect("hermetic job host")));
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id").to_owned();
    set_secret(&host, &profile_id, "sk-file-saved");
    host.shutdown();

    let text = std::fs::read_to_string(&path).expect("config file");
    assert!(
        text.contains("TRANSLY_PROVIDER_API_KEY=\"sk-file-saved\""),
        "{text}"
    );

    // A restart: a fresh host over the same file and no OS store.
    let config = JobHostConfig::new(root.path().to_path_buf(), EngineLaunch::new("python3"))
        .with_secret_store(store());
    let host = UiHost::new(Some(JobHost::open_hermetic(config).expect("hermetic job host")));
    set_cloud_enabled(&host, true);
    let route = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id })),
    )
    .expect("provider_test");
    assert_eq!(route["has_secret"], true);
    assert!(!route.to_string().contains("sk-file-saved"));

    host.shutdown();
}

/// A fresh install has no Settings row; the first text Job must resolve the
/// canonical defaults instead of failing on `options.target_lang`. Later stages
/// still need an engine, so only that refusal is fatal here.
#[test]
fn a_fresh_store_resolves_default_job_options() {
    let (_root, host) = host();
    upsert(&host, "openai-chat");
    set_secret(&host, PROFILE_ID, "sk-test");
    let mut settings: Settings =
        serde_json::from_str(include_str!("../../contracts/default-settings.json"))
            .expect("contract defaults");
    settings.cloud_enabled = true;
    invoke_checked(&host, "settings_set", Some(json!({ "value": settings })))
        .expect("settings_set");

    let request = Id::try_from("019ba100-0000-7000-8000-0000000000aa".to_owned()).expect("id");
    match invoke_checked(
        &host,
        "create_text_job",
        Some(json!({
            "client_request_id": request.as_str(),
            "text": "今日は晴れです。",
            "source_lang": "ja",
            "options": {},
        })),
    ) {
        Ok(created) => assert_eq!(created["options"]["target_lang"], "zh-Hans"),
        Err(error) => assert_ne!(
            error.message_key.as_str(),
            "options.target_lang",
            "a missing Settings row must fall back to the canonical defaults"
        ),
    }
}

/// A probe that cannot reach its host names the transport cause, not the
/// generic request failure; a probe that can names the HTTP status. The route
/// check itself stays hermetic when no probe is asked for.
#[test]
fn a_probe_reports_reachability_and_its_classified_failure() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let (_root, host) = host();
    let profile = upsert(&host, "anthropic-messages");
    let profile_id = profile["id"].as_str().expect("profile id").to_owned();
    set_secret(&host, &profile_id, "sk-secret-value");
    set_cloud_enabled(&host, true);

    // A closed loopback port: the connect is refused, so the probe says so.
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        listener.local_addr().expect("address").port()
    };
    invoke_checked(
        &host,
        "provider_upsert",
        Some(json!({
            "id": profile_id,
            "name": "test-cloud",
            "protocol": "anthropic-messages",
            "base_url": format!("http://127.0.0.1:{closed}"),
            "model": "test-model",
        })),
    )
    .expect("provider_upsert with a loopback base");
    let refused = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id, "probe": true })),
    )
    .expect_err("a closed port must fail the probe");
    assert_eq!(refused.code, ErrorCode::CloudRequestFailed);
    assert_eq!(refused.message_key.as_str(), "error.cloud_connection_refused");

    // A live listener: any HTTP status is reachability, reported as its number.
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let port = listener.local_addr().expect("address").port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut chunk).expect("read");
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
        }
        let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n");
    });
    invoke_checked(
        &host,
        "provider_upsert",
        Some(json!({
            "id": profile_id,
            "name": "test-cloud",
            "protocol": "anthropic-messages",
            "base_url": format!("http://127.0.0.1:{port}"),
            "model": "test-model",
        })),
    )
    .expect("provider_upsert with a live base");
    let answered = invoke_checked(
        &host,
        "provider_test",
        Some(json!({ "profile_id": profile_id, "probe": true })),
    )
    .expect("a live listener answers the probe");
    assert_eq!(answered["status"], 401);

    server.join().expect("server thread");
    host.shutdown();
}
