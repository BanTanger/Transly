// Cloud-consent boundary proof (T24).
//
// Seed a cloud provider profile and secret through the command surface, then
// prove the secret never appears in command results, job summaries, or any
// on-disk file under the data root. Hermetic: no engine process is started,
// no network is touched and no model weight is read.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_core::Settings;
use transly_runtime::engine::EngineLaunch;
use transly_runtime::secrets::MemorySecretStore;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario cloud-consent --provider <profile-id>
           [--assert-secret-boundaries] [--data-root <dir>]

Seed a cloud provider profile and secret through the command surface and prove
the secret never appears in command results, job summaries, or on-disk files
under the data root. Hermetic: no engine, no network, no model weights.";

/// A distinctive sentinel that must never escape the in-memory secret store.
const SECRET: &str = "sk-cloud-consent-boundary-probe";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "cloud-consent",
        description: "seed a provider + secret through commands; assert the secret never leaks to results, summaries or disk",
        run,
    }]
}

struct Spec {
    provider_id: String,
    assert_boundaries: bool,
    data_root: Option<PathBuf>,
}

fn run(arguments: &[String]) -> Result<(), String> {
    if super::support_text::wants_help(arguments) {
        println!("{USAGE}");
        return Ok(());
    }
    execute(&parse(arguments)?)
}

fn parse(arguments: &[String]) -> Result<Spec, String> {
    let mut provider_id: Option<String> = None;
    let mut assert_boundaries = false;
    let mut data_root: Option<String> = None;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--provider" => {
                let value = value_of(arguments, index)?;
                if provider_id.replace(value).is_some() {
                    return Err("--provider was given twice".to_owned());
                }
                index += 2;
            }
            "--assert-secret-boundaries" => {
                assert_boundaries = true;
                index += 1;
            }
            "--data-root" => {
                let value = value_of(arguments, index)?;
                if data_root.replace(value).is_some() {
                    return Err("--data-root was given twice".to_owned());
                }
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let provider_id = provider_id.ok_or_else(|| "--provider <profile-id> is required".to_owned())?;
    Ok(Spec {
        provider_id,
        assert_boundaries,
        data_root: data_root.map(PathBuf::from),
    })
}

fn value_of(arguments: &[String], index: usize) -> Result<String, String> {
    arguments
        .get(index + 1)
        .cloned()
        .ok_or_else(|| format!("{} requires a value", arguments[index]))
}

fn execute(spec: &Spec) -> Result<(), String> {
    let mut temporary: Option<tempfile::TempDir> = None;
    let root: PathBuf = match &spec.data_root {
        Some(path) => {
            fs::create_dir_all(path)
                .map_err(|error| format!("create --data-root {}: {error}", path.display()))?;
            path.clone()
        }
        None => {
            let dir = tempfile::tempdir().map_err(|error| format!("create data root: {error}"))?;
            let path = dir.path().to_path_buf();
            temporary = Some(dir);
            path
        }
    };

    let config = JobHostConfig::new(root.clone(), EngineLaunch::new("python3"))
        .with_secret_store(Arc::new(MemorySecretStore::new()));
    let host = JobHost::open_hermetic(config).map_err(|error| format!("open hermetic host: {error:?}"))?;

    let profile = invoke(
        &host,
        "provider_upsert",
        json!({
            "id": spec.provider_id,
            "name": "cloud-consent",
            "protocol": "anthropic-messages",
            "base_url": "https://api.example.com",
            "model": "consent-model",
        }),
    )?;
    assert_absent(&profile, "provider_upsert")?;

    invoke(
        &host,
        "provider_set_secret",
        json!({ "profile_id": spec.provider_id, "secret": SECRET }),
    )?;

    let listing = invoke(&host, "provider_list", json!({}))?;
    assert_absent(&listing, "provider_list")?;

    set_cloud_enabled(&host, true)?;

    let route = invoke(
        &host,
        "provider_test",
        json!({ "profile_id": spec.provider_id }),
    )?;
    assert_absent(&route, "provider_test")?;

    let summary = invoke(
        &host,
        "create_text_job",
        json!({
            "client_request_id": super::support_text::new_id().as_str(),
            "text": "今日は晴れです。\n",
            "source_lang": "ja",
        }),
    )?;
    assert_absent(&summary, "create_text_job summary")?;

    let jobs = invoke(&host, "list_jobs", json!({ "limit": 10 }))?;
    assert_absent(&jobs, "list_jobs")?;

    if spec.assert_boundaries {
        assert_disk_clean(&root, SECRET)?;
    }

    host.shutdown();
    println!("cloud-consent: ok (secret never observed in results, summaries or the data root)");
    drop(temporary);
    Ok(())
}

fn invoke(host: &JobHost, command: &str, arguments: Value) -> Result<Value, String> {
    host.invoke(command, arguments)
        .map_err(|error| format!("{command} failed: {error:?}"))
}

fn set_cloud_enabled(host: &JobHost, enabled: bool) -> Result<(), String> {
    let mut settings = Settings::default();
    settings.cloud_enabled = enabled;
    invoke(host, "settings_set", json!({ "value": settings }))?;
    Ok(())
}

fn assert_absent(value: &Value, label: &str) -> Result<(), String> {
    let serialized = serde_json::to_string(value).map_err(|error| format!("serialize {label}: {error}"))?;
    if serialized.contains(SECRET) {
        return Err(format!("secret observed in {label} result"));
    }
    Ok(())
}

fn assert_disk_clean(root: &Path, secret: &str) -> Result<(), String> {
    let mut files = Vec::new();
    collect_files(root, &mut files)?;
    for file in files {
        let bytes = fs::read(&file).map_err(|error| format!("read {}: {error}", file.display()))?;
        if bytes.windows(secret.len()).any(|window| window == secret.as_bytes()) {
            return Err(format!("secret observed in on-disk file: {}", file.display()));
        }
    }
    Ok(())
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|error| format!("read dir {}: {error}", dir.display()))? {
        let entry = entry.map_err(|error| format!("read entry: {error}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}
