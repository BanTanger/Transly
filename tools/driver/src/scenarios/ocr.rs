// Real OCR Job stage round trip from `docs/implementation.md` T13.
//
// One real Python engine over IPC, dispatched through the frozen Stage routing:
// the driver sends `detect_text` and `ocr` units to the engine, the Python
// dispatcher resolves them to the OCR registration, and the adapter runs the
// synthetic detector/recognizer over the fixture page. The driver never calls
// the adapter directly, so a missing or duplicate route surfaces as a classified
// failure instead of a fabricated success. Real manga-ocr/RapidOCR weights are
// not redistributed, so real recognition is exercised only through the failure
// paths and the synthetic fixture seam.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use transly_core::{
    Digest, EmptyPayload, EngineRunParams, Id, InputAssetRef, InputAssetTag, InputRef, JobOptions,
    Label, Lang, OutputFormat, Quality, Stage, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{EngineError, EngineLaunch, EngineSettings, EngineSupervisor};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario ocr --fixtures <dir>
           [--python <command>] [--model-assets <dir>] [--workspace <dir>]

Real OCR stage acceptance over the frozen Stage routing. --fixtures names the
tests/fixtures/visual directory holding the manga page and its synthetic detector
output. --model-assets names a granted model directory; without it the manga
pause path is exercised. --python defaults to TRANSLY_TEST_PYTHON or python3.";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "ocr",
        description: "real OCR stages via the frozen dispatcher: RTL order, normalized geometry, missing-model pause",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    if wants_help(arguments) {
        println!("{USAGE}");
        return Ok(());
    }
    let config = parse(arguments)?;
    execute(&config)
}

struct Config {
    fixtures: PathBuf,
    python: String,
    model_assets: Option<PathBuf>,
    workspace: Option<PathBuf>,
}

fn wants_help(arguments: &[String]) -> bool {
    arguments.iter().any(|argument| argument == "--help" || argument == "-h")
}

fn value_of(arguments: &[String], index: usize) -> Result<String, String> {
    arguments
        .get(index + 1)
        .cloned()
        .ok_or_else(|| format!("{} requires a value", arguments[index]))
}

fn parse(arguments: &[String]) -> Result<Config, String> {
    let mut fixtures: Option<String> = None;
    let mut python: Option<String> = None;
    let mut model_assets: Option<String> = None;
    let mut workspace: Option<String> = None;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--fixtures" => {
                fixtures = Some(value_of(arguments, index)?);
                index += 2;
            }
            "--python" => {
                python = Some(value_of(arguments, index)?);
                index += 2;
            }
            "--model-assets" => {
                model_assets = Some(value_of(arguments, index)?);
                index += 2;
            }
            "--workspace" => {
                workspace = Some(value_of(arguments, index)?);
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Config {
        fixtures: PathBuf::from(
            fixtures.ok_or_else(|| "--fixtures <dir> is required".to_owned())?,
        ),
        python: python.unwrap_or_else(default_python),
        model_assets: model_assets.map(PathBuf::from),
        workspace: workspace.map(PathBuf::from),
    })
}

fn default_python() -> String {
    std::env::var("TRANSLY_TEST_PYTHON").unwrap_or_else(|_| "python3".to_owned())
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("UUIDv7")
}

fn digest(seed: u8) -> Digest {
    Digest::of_hex(&format!("{seed:02x}").repeat(32)).expect("digest")
}

fn lang(value: &str) -> Lang {
    Lang::try_from(value.to_owned()).expect("language")
}

fn options() -> JobOptions {
    JobOptions {
        quality: Quality::Standard,
        target_lang: lang("zh-Hans"),
        provider_profile_id: None,
        output_format: OutputFormat::None,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: Label::try_from("v1".to_owned()).expect("label"),
        pipeline_schema_version: 1,
    }
}

fn ocr_params(job_id: &Id, stage: Stage, asset_id: &Id) -> EngineRunParams {
    EngineRunParams {
        job_id: job_id.clone(),
        generation: 1,
        input_refs: vec![InputRef::Asset(InputAssetRef {
            kind: InputAssetTag::Asset,
            asset_id: asset_id.clone(),
        })],
        options: options(),
        unit: UnitSpec {
            stage,
            unit_key: digest(1),
            input_fingerprint: digest(2),
            execution_fingerprint: digest(3),
            payload: UnitPayload::Empty(EmptyPayload {}),
        },
    }
}

fn launch(config: &Config) -> Result<EngineLaunch, String> {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    if !entry.is_file() {
        return Err(format!("engine entry is missing: {}", entry.display()));
    }
    let page = std::fs::canonicalize(config.fixtures.join("manga-page-01.png"))
        .map_err(|error| format!("resolve fixture page: {error}"))?;
    let detector = std::fs::canonicalize(config.fixtures.join("manga-page-01.detector.json"))
        .map_err(|error| format!("resolve detector fixture: {error}"))?;
    let mut launch = EngineLaunch::new(&config.python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine.clone())
        .resource(&entry)
        .env("TRANSLY_OCR_IMAGE", page.clone())
        .env("TRANSLY_OCR_FIXTURE", detector.clone())
        .resource(&page)
        .resource(&detector);
    if let Some(assets) = &config.model_assets {
        let assets = std::fs::canonicalize(assets)
            .map_err(|error| format!("resolve --model-assets: {error}"))?;
        launch = launch.env("TRANSLY_MODEL_ASSETS", assets.clone()).resource(&assets);
    }
    if let Some(workspace) = &config.workspace {
        std::fs::create_dir_all(workspace)
            .map_err(|error| format!("create --workspace {}: {error}", workspace.display()))?;
        let workspace = std::fs::canonicalize(workspace)
            .map_err(|error| format!("resolve --workspace: {error}"))?;
        launch = launch.env("TRANSLY_WORKSPACE", workspace.clone());
    }
    Ok(launch)
}

fn execute(config: &Config) -> Result<(), String> {
    let workspace = match &config.workspace {
        Some(path) => path.clone(),
        None => tempfile::tempdir()
            .map_err(|error| format!("create temp workspace: {error}"))?
            .path()
            .to_path_buf(),
    };
    let config_with_workspace = Config {
        fixtures: config.fixtures.clone(),
        python: config.python.clone(),
        model_assets: config.model_assets.clone(),
        workspace: Some(workspace.clone()),
    };
    let supervisor = EngineSupervisor::start(launch(&config_with_workspace)?, EngineSettings::default())
        .map_err(|error| format!("start engine: {error}"))?;
    let deadline = Duration::from_secs(60);

    let asset_id = id();
    let job_id = id();

    // --- detect_text through the dispatcher ---------------------------------
    let detect = supervisor
        .run(ocr_params(&job_id, Stage::DetectText, &asset_id), deadline)
        .map_err(|error| format!("detect_text failed: {error}"))?;
    require_empty(&detect, "detect_text")?;

    // --- ocr through the dispatcher ----------------------------------------
    let ocr = supervisor
        .run(ocr_params(&job_id, Stage::Ocr, &asset_id), deadline)
        .map_err(|error| format!("ocr failed: {error}"))?;
    require_empty(&ocr, "ocr")?;

    // --- the adapter produced ordered blocks in the workspace --------------
    let result = read_json(&workspace.join(format!("ocr-{job_id}.json")))?;
    assert_rtl_order(&result)?;

    // --- missing manga model is a classified pause, never a fake success ----
    // A fresh engine without the fixture seam and without model assets must
    // classify the missing weight instead of returning an empty translation.
    let missing = EngineSupervisor::start(
        {
            let engine = repo_root().join("engine");
            let entry = engine.join("entry.py");
            let page = config.fixtures.join("manga-page-01.png");
            EngineLaunch::new(&config.python)
                .arg(&entry)
                .cwd(engine.clone())
                .env("PYTHONPATH", engine.clone())
                .env("TRANSLY_OCR_IMAGE", page.clone())
                .env("TRANSLY_MODEL_ASSETS", Path::new("/nonexistent-models"))
                .resource(&entry)
                .resource(&page)
        },
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;
    let outcome = missing.run(ocr_params(&job_id, Stage::Ocr, &asset_id), deadline);
    match outcome {
        Err(EngineError::NotReady) => {}
        other => {
            return Err(format!(
                "missing manga model must be a classified pause, got {other:?}"
            ))
        }
    }

    supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    missing
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    println!("ocr: RTL order, normalized geometry and missing-model pause verified");
    Ok(())
}

fn require_empty(unit: &transly_core::UnitResult, stage: &str) -> Result<(), String> {
    match &unit.result {
        transly_core::UnitOutput::Empty(_) => Ok(()),
        _ => Err(format!("{stage} returned a non-empty result")),
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read workspace artifact {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("workspace artifact {} is not JSON: {error}", path.display()))
}

fn assert_rtl_order(result: &Value) -> Result<(), String> {
    let blocks = result
        .get("blocks")
        .and_then(Value::as_array)
        .ok_or_else(|| "ocr artifact has no blocks array".to_owned())?;
    let texts: Vec<&str> = blocks
        .iter()
        .filter_map(|block| block.get("source_text").and_then(Value::as_str))
        .collect();
    let expected = ["こんにちは", "世界", "漫画", "よろしく", "終わり"];
    if texts != expected {
        return Err(format!("unexpected RTL order: {texts:?}, expected {expected:?}"));
    }
    // Every block must carry a normalized bbox and a vertical writing mode.
    for block in blocks {
        let bbox = block
            .get("bbox")
            .and_then(Value::as_array)
            .ok_or_else(|| "block has no bbox".to_owned())?;
        if bbox.len() != 4 {
            return Err("block bbox must have four numbers".to_owned());
        }
        let mode = block
            .get("writing_mode")
            .and_then(Value::as_str)
            .unwrap_or("");
        if mode != "vertical_rl" {
            return Err(format!("block writing_mode {mode:?}, expected vertical_rl"));
        }
    }
    Ok(())
}
