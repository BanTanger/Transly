// `eval-host` scenario: the local translation host the Python eval adapters call.
//
// The adapters invoke `transly-driver scenario eval-host '<request-json>'` and
// expect a single JSON object on stdout (`{"text": "...", "provider": "local",
// "local": true}`). This scenario is the offline local-translation entry point;
// it never fabricates a translation. When no local model is installed it returns
// a classified failure so the Python adapter maps it to `E_EXECUTION` instead of
// a silent empty success.
//
// The operator's T27 directive routes translation to a labelled DeepSeek cloud
// stand-in (`test_override`, `local=false`) while the local weights remain
// unavailable, so this scenario reports "local model not installed" until a real
// local runtime is granted. It is discovered automatically by `build.rs` and
// registered under the id `eval-host`.

use serde_json::{json, Value};

use crate::scenario_registry::{ScenarioDescriptor, ScenarioFn};

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "eval-host",
        description: "local translation host for the eval adapters; classifies a missing local model",
        run: run as ScenarioFn,
    }]
}

/// The frozen request shape the Python adapter sends.
const REQUIRED_FIELDS: &[&str] = &["source_text", "source_lang", "target_lang"];

fn run(arguments: &[String]) -> Result<(), String> {
    let request = match arguments.first() {
        Some(raw) => raw,
        None => return Err("eval-host requires a JSON request argument".to_owned()),
    };
    let parsed: Value = serde_json::from_str(request)
        .map_err(|error| format!("eval-host request is not valid JSON: {error}"))?;
    let object = parsed
        .as_object()
        .ok_or_else(|| "eval-host request must be a JSON object".to_owned())?;

    for field in REQUIRED_FIELDS {
        if !object.contains_key(*field) {
            return Err(format!("eval-host request missing required field: {field}"));
        }
    }
    let source_text = object
        .get("source_text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let source_lang = object
        .get("source_lang")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let target_lang = object
        .get("target_lang")
        .and_then(Value::as_str)
        .unwrap_or_default();

    if source_text.is_empty() || source_lang.is_empty() || target_lang.is_empty() {
        return Err("eval-host request has an empty required field".to_owned());
    }

    // Local translation runs through the product LLM runtime. No local model is
    // installed in this repository, so the honest answer is a classified failure;
    // the Python adapter maps this to E_EXECUTION (never an empty success).
    let model_root = std::env::var("TRANSLY_MODEL_ASSETS").unwrap_or_default();
    if model_root.is_empty() {
        return Err("local model not installed (TRANSLY_MODEL_ASSETS is unset)".to_owned());
    }
    let manifest = std::path::Path::new(&model_root).join("manifest.json");
    if !manifest.is_file() {
        return Err("local model not installed (no model manifest)".to_owned());
    }

    // With a real local runtime granted, this branch would load the selected
    // model and translate. It is unreachable until weights are installed, so it
    // reports the classification instead of pretending.
    let response = json!({
        "text": null,
        "provider": "local",
        "local": true,
        "status": "unavailable",
        "reason": "local translation runtime not wired for eval",
    });
    println!("{response}");
    Ok(())
}
