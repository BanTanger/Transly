
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::ui_dispatch::{invoke_checked, UiHost};
use transly_core::ErrorCode;
use transly_runtime::catalog::{Catalog, Provenance};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::model_install::receipt::{FileHash, Receipt};
use transly_runtime::secrets::MemorySecretStore;

const CATALOG_ID: &str = "qwen3-4b-q4_k_m";

fn device_uuid() -> Uuid {
    Uuid::now_v7()
}

fn installed_fixture(root: &Path) -> String {
    let catalog = Catalog::embedded().expect("embedded catalog");
    let manifest = catalog
        .manifests()
        .iter()
        .find(|manifest| manifest.id == CATALOG_ID)
        .expect("catalog entry")
        .clone();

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
        std::fs::File::create(path).expect("member").set_len(file.size_bytes).expect("size");
    }
    std::fs::write(
        directory.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("manifest");
    let receipt = Receipt {
        asset_id,
        manifest_digest: transly_runtime::model_install::digest_bytes(b"stale"),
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
        .with_local_runtime(Arc::new(|_, _| panic!("unverified model reached the factory")));
    let host = JobHost::open_hermetic(config).expect("hermetic host");
    UiHost::new(Some(host))
}

#[test]
fn an_installed_model_is_reconciled_and_a_failed_start_keeps_the_selection() {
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

    let failure = invoke_checked(
        &ui,
        "models_load",
        Some(json!({ "asset_id": asset_id })),
    )
    .expect_err("stale manifest must fail before launching");
    assert_eq!(failure.code, ErrorCode::ModelUnavailable);

    let providers = invoke_checked(&ui, "provider_list", Some(json!({}))).expect("provider_list");
    assert!(
        !providers["items"]
            .as_array()
            .expect("profiles")
            .iter()
            .any(|profile| profile["kind"] == "local"),
        "a failed start must not write a local profile"
    );

    // 3. The row therefore reports no runtime, not a stopped one behind a
    //    selected profile that does not exist.
    let list = invoke_checked(&ui, "models_list", Some(json!({}))).expect("models_list");
    let row = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["catalog_id"] == CATALOG_ID)
        .expect("installed row");
    assert!(row["runtime"].is_null());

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
