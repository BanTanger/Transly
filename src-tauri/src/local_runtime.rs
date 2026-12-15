//! The product's `LocalRuntimeFactory`: turn the selected local profile and its
//! verified model asset into a started `llama-server`.
//!

use std::path::{Path, PathBuf};

use transly_core::{Asset, AssetKind, ModelFormat, Protocol, ProviderKind, ProviderProfile};
use transly_runtime::llm::{LlmError, LocalFailure, LocalLlmRuntime, LocalRuntimeSpec};
use uuid::Uuid;

/// Build the factory `JobHost` stores. The closure captures the roots, so a Job
/// never resolves a path of its own.
pub fn factory(
    models_root: PathBuf,
    socket_root: PathBuf,
    resources: PathBuf,
) -> crate::jobs::LocalRuntimeFactory {
    std::sync::Arc::new(move |profile, asset| {
        let spec = launch_spec(profile, asset, &models_root, &socket_root, &resources)?;
        LocalLlmRuntime::launch(spec)
    })
}

/// Resolve every launch input without starting a process. Split out so the
/// path rules are testable on a machine with no weights.
pub fn launch_spec(
    profile: &ProviderProfile,
    asset: &Asset,
    models_root: &Path,
    socket_root: &Path,
    resources: &Path,
) -> Result<LocalRuntimeSpec, LlmError> {
    if profile.kind != ProviderKind::Local || profile.protocol != Protocol::LlamaServer {
        return Err(LlmError::UnsupportedProtocol);
    }
    if asset.kind != AssetKind::Model {
        return Err(LlmError::Local(LocalFailure::MissingModel));
    }
    let metadata = asset
        .metadata
        .model
        .as_ref()
        .ok_or(LlmError::Local(LocalFailure::MissingModel))?;
    if !metadata.verified
        || metadata.role != transly_core::ModelRole::Translate
        || metadata.format != ModelFormat::Gguf
    {
        // llama-server reads GGUF only. An ONNX or CT2 model belongs to another
        // stage and must not be offered as a translation runtime.
        return Err(LlmError::Local(LocalFailure::MissingModel));
    }
    if profile.model_ref.as_ref() != Some(&asset.id) {
        return Err(LlmError::InvalidRequest(
            "local profile does not select this model asset",
        ));
    }
    let runtime = profile.runtime.as_ref().ok_or(LlmError::InvalidRequest(
        "local profile has no runtime parameters",
    ))?;
    let installed = models_root.join("installed").join(asset.id.as_str());
    let files_root = installed.join("files");
    let weights = weights_member(&metadata.files, &files_root)
        .ok_or(LlmError::Local(LocalFailure::MissingModel))?;
    let executable = resolve_server(models_root, Some(resources), runtime.backend.as_str())
        .ok_or(LlmError::Local(LocalFailure::MissingExecutable))?;
    let alias = profile
        .models
        .translate
        .as_ref()
        .ok_or(LlmError::InvalidRequest(
            "local profile has no translate model",
        ))?
        .as_str()
        .to_owned();
    LocalRuntimeSpec::from_profile(
        profile,
        current_exe()?,
        executable,
        files_root.join(weights),
        socket_root.join("llm-sockets"),
        alias,
        Uuid::now_v7().to_string(),
    )
}

fn llama_executable() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

fn current_exe() -> Result<PathBuf, LlmError> {
    std::env::current_exe().map_err(|_| LlmError::Local(LocalFailure::MissingExecutable))
}

/// A split model's first shard is the file llama-server opens; the remaining
/// shards are found beside it.
fn weights_member(files: &[transly_core::ModelFile], installed: &Path) -> Option<String> {
    let gguf: Vec<&str> = files
        .iter()
        .map(|file| file.path.as_str())
        .filter(|path| path.to_ascii_lowercase().ends_with(".gguf"))
        .collect();
    gguf.iter()
        .find(|path| {
            let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
            name.contains("-00001-of-") || name.contains("-0001-of-")
        })
        .or_else(|| gguf.first())
        .filter(|path| installed.join(path).is_file())
        .map(|path| (*path).to_owned())
}

pub(crate) fn resolve_server(
    models_root: &Path,
    resources: Option<&Path>,
    declared: &str,
) -> Option<PathBuf> {
    let preferred: &[&str] = if cfg!(target_os = "macos") {
        &["metal", "cpu"]
    } else if cfg!(windows) {
        &["cuda", "vulkan", "rocm", "cpu"]
    } else {
        &["cuda", "vulkan", "rocm", "metal", "cpu"]
    };
    for root in resources.into_iter().chain(std::iter::once(models_root)) {
        let directory = root.join("runtime").join("llama");
        for &backend in preferred {
            if declared != "auto" && backend != declared {
                continue;
            }
            let executable = directory.join(backend).join(llama_executable());
            if executable.is_file() {
                return Some(executable);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use transly_core::{AssetMetadata, Id, ModelMetadata, Time};

    fn time() -> Time {
        Time::try_from("2026-12-09T00:00:00.000Z".to_owned()).expect("time")
    }

    fn local_profile(asset_id: &str) -> ProviderProfile {
        serde_json::from_value(json!({
            "id": "019ba100-0000-7000-8000-000000000010",
            "name": "本地翻译",
            "kind": "local",
            "revision": 1,
            "enabled": true,
            "protocol": "llama-server",
            "base_url": null,
            "api_key_ref": null,
            "auth_style": "none",
            "model_ref": asset_id,
            "models": {"translate": "local-qwen", "structured": null, "fast": null, "vision": null},
            "capabilities": {
                "stream": true,
                "json_object": true,
                "json_schema": false,
                "thinking_toggle": true,
                "effort_levels": [],
                "vision": false,
                "max_context": null
            },
            "pricing": {"input": null, "output": null, "cache_read": null, "currency": "USD"},
            "limits": {"rpm": null, "tpm": null, "concurrency": null, "rpd": null},
            "defaults": {
                "temperature": 0.2,
                "max_tokens": 1024,
                "thinking": false,
                "effort": "none",
                "response_format": "none"
            },
            "transport": {"timeout_ms": 120000, "max_retries": 0, "proxy_ref": null},
            "headers": {"HTTP-Referer": null, "X-Title": null},
            "runtime": {"backend": "auto", "ctx_size": 16384, "kv_type_k": "q8_0", "kv_type_v": "q8_0", "gpu_layers": -1, "parallel": 1, "runtime_version": "bundled"},
            "created_at": "2026-12-09T00:00:00.000Z",
            "updated_at": "2026-12-09T00:00:00.000Z"
        }))
        .expect("local profile")
    }

    fn model_asset(asset_id: &str, files: &[&str]) -> Asset {
        Asset {
            id: Id::try_from(asset_id.to_owned()).expect("asset id"),
            document_id: None,
            job_id: None,
            parent_asset_id: None,
            kind: AssetKind::Model,
            retention: transly_core::Retention::Persistent,
            relative_path: format!("models/installed/{asset_id}/manifest.json"),
            sha256: None,
            mime_type: "application/octet-stream".to_owned(),
            byte_size: 1,
            page_index: None,
            width_px: None,
            height_px: None,
            duration_ms: None,
            metadata: AssetMetadata {
                coordinate_space: None,
                derivation: None,
                translation_ids: Vec::new(),
                model: Some(ModelMetadata {
                    catalog_id: transly_core::Label::try_from("qwen3-4b".to_owned())
                        .expect("catalog"),
                    format: ModelFormat::Gguf,
                    role: transly_core::ModelRole::Translate,
                    verified: true,
                    manifest_hash: transly_core::Digest::of_hex(&"0".repeat(64)).expect("digest"),
                    files: files
                        .iter()
                        .map(|path| transly_core::ModelFile {
                            path: (*path).to_owned(),
                            sha256: transly_core::Digest::of_hex(&"0".repeat(64)).expect("digest"),
                            byte_size: 1,
                        })
                        .collect(),
                }),
            },
            created_at: time(),
        }
    }

    const ASSET: &str = "01a259d4-bff4-7050-be4f-f3bf06ba8683";

    #[test]
    fn resolves_the_user_installed_runtime_and_the_installed_weights() {
        let root = tempfile::tempdir().expect("root");
        let data_root = root.path().join("data");
        let resources = root.path().join("resources");
        let installed = data_root.join("models").join("installed").join(ASSET);
        std::fs::create_dir_all(installed.join("files")).expect("installed");
        std::fs::write(installed.join("files/model.gguf"), b"gguf").expect("weights");
        let backend = data_root.join("models/runtime/llama/cpu");
        std::fs::create_dir_all(&backend).expect("backend");
        std::fs::write(backend.join(llama_executable()), b"binary").expect("binary");

        let asset = model_asset(ASSET, &["model.gguf"]);
        let spec = launch_spec(
            &local_profile(ASSET),
            &asset,
            &data_root.join("models"),
            &data_root,
            &resources,
        )
        .expect("launch spec");
        assert_eq!(
            resolve_server(&data_root.join("models"), Some(&resources), "auto"),
            Some(spec.executable.clone()),
        );
        assert_eq!(spec.executable, backend.join(llama_executable()));
        assert_eq!(spec.model_path, installed.join("files/model.gguf"));
        assert_eq!(spec.model_alias, "local-qwen");
        assert_eq!(spec.ctx_size, 16384);
        assert_eq!(spec.gpu_layers, -1);
        assert_eq!(spec.socket_root, data_root.join("llm-sockets"));
    }

    #[test]
    fn packaged_runtime_precedes_the_user_models_root() {
        let root = tempfile::tempdir().expect("root");
        let resources = root.path().join("resources");
        let models_root = root.path().join("models");
        let packaged = resources.join("runtime/llama/cpu").join(llama_executable());
        let user = models_root.join("runtime/llama/cpu").join(llama_executable());
        std::fs::create_dir_all(packaged.parent().expect("packaged backend")).expect("packaged dir");
        std::fs::create_dir_all(user.parent().expect("user backend")).expect("user dir");
        std::fs::write(&packaged, b"packaged").expect("packaged runtime");
        std::fs::write(&user, b"user").expect("user runtime");

        assert_eq!(resolve_server(&models_root, Some(&resources), "auto"), Some(packaged));
    }
    #[test]
    fn a_server_without_a_backend_directory_is_not_discovered() {
        let root = tempfile::tempdir().expect("root");
        let models_root = root.path().join("models");
        let wrong_layout = models_root.join("runtime/llama").join(llama_executable());
        std::fs::create_dir_all(wrong_layout.parent().expect("llama runtime root"))
            .expect("runtime root");
        std::fs::write(&wrong_layout, b"binary").expect("binary");

        assert_eq!(resolve_server(&models_root, None, "auto"), None);
    }
    #[test]
    fn a_split_model_opens_its_first_shard() {
        let root = tempfile::tempdir().expect("root");
        let data_root = root.path().join("data");
        let resources = root.path().join("resources");
        let installed = data_root.join("models").join("installed").join(ASSET);
        std::fs::create_dir_all(installed.join("files")).expect("installed");
        std::fs::write(installed.join("files/model-00002-of-00002.gguf"), b"2").expect("second");
        std::fs::write(installed.join("files/model-00001-of-00002.gguf"), b"1").expect("first");
        let backend = resources.join("runtime").join("llama").join("cpu");
        std::fs::create_dir_all(&backend).expect("backend");
        std::fs::write(backend.join(llama_executable()), b"binary").expect("binary");

        let asset = model_asset(
            ASSET,
            &[
                "model-00002-of-00002.gguf",
                "model-00001-of-00002.gguf",
            ],
        );
        let spec = launch_spec(&local_profile(ASSET), &asset, &data_root.join("models"), &data_root, &resources)
            .expect("launch spec");
        assert_eq!(
            spec.model_path,
            installed.join("files/model-00001-of-00002.gguf")
        );
    }

    #[test]
    fn a_missing_runtime_or_weight_is_a_typed_failure() {
        let root = tempfile::tempdir().expect("root");
        let data_root = root.path().join("data");
        let resources = root.path().join("resources");
        let installed = data_root.join("models").join("installed").join(ASSET);
        std::fs::create_dir_all(installed.join("files")).expect("installed");
        std::fs::write(installed.join("files/model.gguf"), b"gguf").expect("weights");
        let asset = model_asset(ASSET, &["model.gguf"]);
        let profile = local_profile(ASSET);

        let missing_binary = launch_spec(&profile, &asset, &data_root.join("models"), &data_root, &resources).unwrap_err();
        assert!(matches!(
            missing_binary,
            LlmError::Local(LocalFailure::MissingExecutable)
        ));

        let backend = resources.join("runtime").join("llama").join("cpu");
        std::fs::create_dir_all(&backend).expect("backend");
        std::fs::write(backend.join(llama_executable()), b"binary").expect("binary");
        std::fs::remove_file(installed.join("files/model.gguf")).expect("remove");
        let missing_weights = launch_spec(&profile, &asset, &data_root.join("models"), &data_root, &resources).unwrap_err();
        assert!(matches!(
            missing_weights,
            LlmError::Local(LocalFailure::MissingModel)
        ));
    }

    #[test]
    fn a_non_gguf_asset_is_not_a_translation_runtime() {
        let root = tempfile::tempdir().expect("root");
        let mut asset = model_asset(ASSET, &["files/model.onnx"]);
        asset.metadata.model.as_mut().expect("model").format = ModelFormat::Onnx;
        let error =
            launch_spec(&local_profile(ASSET), &asset, root.path(), root.path(), root.path()).unwrap_err();
        assert!(matches!(error, LlmError::Local(LocalFailure::MissingModel)));
    }
}
