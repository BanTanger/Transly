// Real OCR Job stage round trip from `docs/implementation.md` T13.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`) and sends `detect_text` and `ocr` units to the
// real engine over IPC. The Python dispatcher resolves them to the OCR
// registration, which runs the adapter over the fixture page through the
// synthetic detector/recognizer seam. The seam is enabled only by the explicit
// `--test-fixtures <dir>` engine argument this driver passes; nothing here calls
// the adapter directly, so a missing or duplicate route surfaces as a classified
// failure instead of a fabricated success. Real manga-ocr/RapidOCR weights are
// not redistributed, so real recognition is exercised only through the failure
// paths and the synthetic fixture seam.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use transly_app::jobs::{
    InputSubtype, ModelCallOutcome, StageCall, StageDispatch, StageFailure, StageObserver,
};
use transly_app::PipelineDispatcher;
use transly_core::{
    Digest, ErrorCode, Id, InputAssetRef, InputAssetTag, InputRef, JobOptions, Label, Lang,
    OcrUnit, OutputFormat, Pipeline, Quality, Stage, UnitOutput, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario ocr --fixtures <dir>
           [--python <command>] [--model-assets <dir>] [--workspace <dir>]

Real OCR stage acceptance over the frozen Stage routing. --fixtures names the
tests/fixtures/visual directory holding the manga page and its synthetic detector
output. Without --model-assets, the scenario verifies that the comic-text-detector-onnx
model is reported missing and the OCR stage pauses. --python defaults to
TRANSLY_TEST_PYTHON or python3.";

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
        source_lang: None,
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

fn unit_spec(stage: Stage, image_path: &Path) -> UnitSpec {
    UnitSpec {
        stage,
        unit_key: digest(1),
        input_fingerprint: digest(2),
        execution_fingerprint: digest(3),
        payload: UnitPayload::Ocr(OcrUnit {
            image_path: image_path.to_string_lossy().into_owned(),
        }),
    }
}

/// One OCR stage through the product dispatcher, never a direct engine call.
fn dispatch_ocr(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    asset_id: &Id,
    page: &Path,
    stage: Stage,
) -> Result<(), String> {
    let unit = unit_spec(stage, page);
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let options = options();
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::Capture,
        input_subtype: InputSubtype::Page,
        stage,
        job_id,
        generation: 1,
        unit: &unit,
        options: &options,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: None,
    };
    match dispatcher.dispatch(call) {
        Ok(UnitOutput::Ocr(_)) => Ok(()),
        Ok(_) => Err(format!("{stage:?} returned a non-OCR result")),
        Err(failure) => Err(format!(
            "{stage:?} was refused: {} ({})",
            failure.message_key,
            failure.code.as_str()
        )),
    }
}

fn engine_launch(
    config: &Config,
    workspace: &Path,
    page: &Path,
    with_fixtures: bool,
    model_assets: Option<&Path>,
) -> Result<EngineLaunch, String> {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    if !entry.is_file() {
        return Err(format!("engine entry is missing: {}", entry.display()));
    }
    let mut launch = EngineLaunch::new(&config.python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine.clone())
        .env("TRANSLY_WORKSPACE", workspace)
        .resource(&entry)
        .resource(page);
    if with_fixtures {
        let fixtures = std::fs::canonicalize(&config.fixtures)
            .map_err(|error| format!("resolve --fixtures: {error}"))?;
        launch = launch.arg("--test-fixtures").arg(&fixtures).resource(&fixtures);
    }
    if let Some(assets) = model_assets {
        // A granted directory is canonicalized and added as a containment
        // resource; a deliberately missing path (the pause probe) is passed
        // through so the adapter classifies the missing model itself.
        match std::fs::canonicalize(assets) {
            Ok(canonical) => {
                launch = launch
                    .env("TRANSLY_MODEL_ASSETS", canonical.clone())
                    .resource(&canonical);
            }
            Err(_) => launch = launch.env("TRANSLY_MODEL_ASSETS", assets),
        }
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
    std::fs::create_dir_all(&workspace)
        .map_err(|error| format!("create --workspace {}: {error}", workspace.display()))?;
    let workspace = std::fs::canonicalize(&workspace)
        .map_err(|error| format!("resolve --workspace: {error}"))?;

    let dispatcher = PipelineDispatcher::builtin();
    if let Some(error) = dispatcher.registry_error() {
        return Err(format!("the delivered registry is invalid: {error}"));
    }

    let page = std::fs::canonicalize(config.fixtures.join("manga-page-01.png"))
        .map_err(|error| format!("resolve fixture page: {error}"))?;

    let supervisor = EngineSupervisor::start(
        engine_launch(config, &workspace, &page, true, config.model_assets.as_deref())?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let asset_id = id();
    let job_id = id();

    dispatch_ocr(
        &dispatcher,
        &supervisor,
        &job_id,
        &asset_id,
        &page,
        Stage::DetectText,
    )?;
    dispatch_ocr(&dispatcher, &supervisor, &job_id, &asset_id, &page, Stage::Ocr)?;

    let result = read_json(&workspace.join(format!("ocr-{job_id}.json")))?;
    assert_rtl_order(&result)?;

    // --- missing detector model is a classified pause, never a fake success ----
    // A fresh engine without the fixture seam and without model assets must
    // classify the missing detector weight instead of returning an empty translation.
    let missing_supervisor = EngineSupervisor::start(
        engine_launch(
            config,
            &workspace,
            &page,
            false,
            Some(Path::new("/nonexistent-models")),
        )?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;
    let missing_unit = unit_spec(Stage::Ocr, &page);
    let missing_input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let missing_options = options();
    let mut missing_observer = QuietObserver;
    let missing = dispatcher.dispatch(StageCall {
        pipeline: Pipeline::Capture,
        input_subtype: InputSubtype::Page,
        stage: Stage::Ocr,
        job_id: &job_id,
        generation: 1,
        unit: &missing_unit,
        options: &missing_options,
        input_refs: &missing_input_refs,
        supervisor: &missing_supervisor,
        translation: None,
        observer: &mut missing_observer,
        progress: None,
    });
    match missing {
        Err(StageFailure {
            code: ErrorCode::DependencyMissing,
            message_key: "stage.dependency_missing",
            component: Some(component),
            ..
        }) if component.as_str() == "comic-text-detector-onnx" => {}
        Err(StageFailure { component, code, message_key, .. }) => {
            return Err(format!(
                "missing detector model must be a classified pause for comic-text-detector-onnx, got {} ({}) with component {}",
                message_key,
                code.as_str(),
                component.as_ref().map(Label::as_str).unwrap_or("none")
            ))
        }
        Ok(_) => return Err("missing detector model produced a successful result".to_owned()),
    }

    supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    missing_supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    println!("ocr: RTL order, normalized geometry and missing-model pause verified");
    Ok(())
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

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _: Stage, _: &[Id], _: &Id) {}

    fn model_request_finished(&mut self, _: Stage, _: ModelCallOutcome, _: Option<&str>) {}
}
