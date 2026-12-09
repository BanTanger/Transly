//! Issue 100 acceptance: an installed GGUF appears with its asset id, `load`
//! creates the local profile and selects it as default, and a launch failure is
//! reported instead of a silent dead button.
//!
//! The fixture is a receipt + manifest on disk, exactly the shape the installer
//! leaves after the rename. No weight is downloaded and no process starts: the
//! host's factory returns a typed missing-executable error so the test can
//! prove the command reached the runtime boundary without a GPU.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_core::ErrorCode;
use transly_runtime::catalog::{aggregate_hex, Catalog, Digest, Provenance};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::llm::{LlmError, LocalFailure};
use transly_runtime::model_install::receipt::{FileHash, Receipt};
use transly_runtime::secrets::MemorySecretStore;

const CATALOG_ID: &str = "qwen3-4b-q4_k_m";

fn device_uuid() -> Uuid {
    Uuid::now_v7()
}

/// Write one complete install whose members are one byte each. The real catalog
/// manifest is cloned so every field the validator checks stays real; only the
/// sizes and the aggregate they cover are shrunk.
fn installed_fixture(root: &Path) -> String {
    let catalog = Catalog::embedded().expect("embedded catalog");
    let mut manifest = catalog
        .manifests()
        .iter()
        .find(|manifest| manifest.id == CATALOG_ID)
        .expect("catalog entry")
        .clone();
    for file in &mut manifest.files {
        file.size_bytes = 1;
    }
    manifest.size_bytes = manifest.files.len() as u64;
    manifest.aggregate_sha256 = Digest::of_hex(&aggregate_hex(&manifest.files)).expect("aggregate");

    let asset_id = device_uuid();
    let directory = root
        .join("models")
        .join("installed")
        .join(asset_id.to_string());
    std::fs::create_dir_all(directory.join("files")).expect("install dir");
    for file in &manifest.files {
        let path = directory.join("files").join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("member dir");
        }
        std::fs::write(path, [0u8]).expect("member");
    }
    std::fs::write(
        directory.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("manifest");
    let receipt = Receipt {
        asset_id,
        manifest_digest: Digest::of_hex(&"0".repeat(64)).expect("digest"),
        aggregate_sha256: manifest.aggregate_sha256.clone(),
        file_hashes: manifest
            .files
            .iter()
            .map(|file| FileHash {
                path: file.path.clone(),
                sha256: file.sha256.clone(),
                size_bytes: file.size_bytes,
            })
            .collect(),
        provenance: Provenance::Catalog,
        verified_at: Utc::now(),
        license_acceptance: None,
        installed_at: Utc::now(),
    };
    std::fs::write(
        directory.join("receipt.json"),
        serde_json::to_vec_pretty(&receipt).expect("receipt json"),
    )
    .expect("receipt");
    asset_id.to_string()
}

fn host(root: &Path) -> UiHost {
    let config = JobHostConfig::new(PathBuf::from(root), EngineLaunch::new("python3"))
        .with_secret_store(Arc::new(MemorySecretStore::new()))
        .with_local_runtime(Arc::new(|_, _| {
            Err(LlmError::Local(LocalFailure::MissingExecutable))
        }));
    let host = JobHost::open_hermetic(config).expect("hermetic host");
    UiHost::new(Some(host))
}

#[test]
fn an_installed_model_becomes_an_asset_and_a_selected_local_profile() {
    let root = tempfile::tempdir().expect("root");
    let asset_id = installed_fixture(root.path());
    let ui = host(root.path());

    // 1. `models_list` reconciles the receipt into `Asset(kind=model)` and
    //    projects its id, so the row can act on a real asset.
    let list = invoke_checked(&ui, "models_list", Some(json!({}))).expect("models_list");
    let row = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["catalog_id"] == CATALOG_ID)
        .expect("installed row");
    assert_eq!(row["asset_id"], asset_id);
    assert_eq!(row["loadable"], true);

    // 2. `models_load` writes the local profile and selects it as default. The
    //    package has no runtime here, so the launch itself is a typed failure.
    let failure = invoke_checked(&ui, "models_load", Some(json!({ "asset_id": asset_id })))
        .expect_err("no packaged llama-server in the test tree");
    // Missing executable is MODEL_UNAVAILABLE, not the old
    // `stage.local_runtime_missing`: the factory ran and named the missing
    // piece.
    assert_eq!(failure.code, ErrorCode::ModelUnavailable);

    let providers = invoke_checked(&ui, "provider_list", Some(json!({}))).expect("provider_list");
    let profile = providers["items"]
        .as_array()
        .expect("profiles")
        .iter()
        .find(|profile| profile["kind"] == "local")
        .expect("local profile");
    assert_eq!(profile["protocol"], "llama-server");
    assert_eq!(profile["model_ref"], asset_id);
    assert_eq!(profile["runtime"]["ctx_size"], 16384);
    assert_eq!(profile["runtime"]["backend"], "auto");
    assert_eq!(providers["default_profile_id"], profile["id"]);

    // 3. The row now reports the configured local runtime as stopped, not as a
    //    fake running state.
    let list = invoke_checked(&ui, "models_list", Some(json!({}))).expect("models_list");
    let row = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["catalog_id"] == CATALOG_ID)
        .expect("installed row");
    assert_eq!(row["runtime"]["state"], "stopped");

    // 4. Unload with nothing running is an honest no-op.
    let unloaded = invoke_checked(&ui, "models_unload", Some(json!({ "asset_id": asset_id })))
        .expect("models_unload");
    assert_eq!(unloaded["state"], "stopped");
}

#[test]
fn an_uninstalled_asset_cannot_be_activated() {
    let root = tempfile::tempdir().expect("root");
    let ui = host(root.path());
    let failure = invoke_checked(
        &ui,
        "models_load",
        Some(json!({ "asset_id": Uuid::now_v7().to_string() })),
    )
    .expect_err("no receipt for this id");
    assert_eq!(failure.code, ErrorCode::ModelUnavailable);
}
