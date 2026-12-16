// Real image Job stage round trip from `docs/implementation.md` T14.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`) and sends `repair_image`, `typeset` and
// `export` units to the real engine over IPC. The Python dispatcher resolves
// them to the image registration, which erases translated text (color sampling
// for a flat bubble, LaMa tiles for a textured one), typesets CJK text with
// kinsoku and font fitting, and writes png/webp/pdf. The synthetic page and
// inpainter seam is enabled only by the explicit `--test-fixtures <dir>` engine
// argument this driver passes; nothing here calls the capability directly, so a
// missing or duplicate route surfaces as a classified failure instead of a
// fabricated success. Real LaMa weights are not redistributed: the `lama` route
// proves the textured page is classified to LaMa through the tile algorithm via
// the synthetic inpainter, and a separate real-path probe classifies the
// missing weight as a pause instead of a color-fill fallback.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use transly_app::jobs::{
    InputSubtype, StageCall, StageDispatch, StageFailure, StageObserver,
};
use transly_app::{produce_page_manifest, PipelineDispatcher};
use transly_core::{
    Digest, EmptyPayload, ErrorCode, Id, InputAssetRef, InputAssetTag, InputRef, JobOptions,
    Label, Lang, OutputFormat, Pipeline, Quality, Stage, UnitOutput, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario comic --routes <color,lama>
           [--python <command>] [--model-assets <dir>] [--workspace <dir>]

Real image stage acceptance over the frozen Stage routing. --routes names which
repair strategies to exercise: color (flat bubble -> color sampling), lama
(textured bubble -> LaMa tiles via the synthetic inpainter seam, plus the real
path's missing-weight pause). --python defaults to TRANSLY_TEST_PYTHON or python3.";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "comic",
        description: "real image stages via the frozen dispatcher: color sampling, LaMa tiles, CJK typeset QA, export",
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
    routes: Vec<String>,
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
    let mut routes: Option<String> = None;
    let mut python: Option<String> = None;
    let mut model_assets: Option<String> = None;
    let mut workspace: Option<String> = None;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--routes" => {
                routes = Some(value_of(arguments, index)?);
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
    let routes = routes
        .ok_or_else(|| "--routes <color,lama> is required".to_owned())?
        .split(',')
        .map(|route| route.trim().to_owned())
        .filter(|route| !route.is_empty())
        .collect::<Vec<_>>();
    if routes.is_empty() {
        return Err("--routes must name at least one strategy".to_owned());
    }
    for route in &routes {
        if route != "color" && route != "lama" {
            return Err(format!("unknown repair route {route:?} (color or lama)"));
        }
    }
    Ok(Config {
        routes,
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

fn options(output_format: OutputFormat) -> JobOptions {
    JobOptions {
        quality: Quality::Standard,
        target_lang: lang("zh-Hans"),
        provider_profile_id: None,
        source_lang: None,
        output_format,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: Label::try_from("v1".to_owned()).expect("label"),
        pipeline_schema_version: 1,
    }
}

fn unit_spec(stage: Stage) -> UnitSpec {
    UnitSpec {
        stage,
        unit_key: digest(1),
        input_fingerprint: digest(2),
        execution_fingerprint: digest(3),
        payload: UnitPayload::Empty(EmptyPayload {}),
    }
}

fn input_refs(asset_id: &Id) -> Vec<InputRef> {
    vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })]
}

/// One image stage through the product dispatcher, never a direct engine call.
fn dispatch_stage(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    asset_id: &Id,
    stage: Stage,
    output_format: OutputFormat,
) -> Result<(), String> {
    let unit = unit_spec(stage);
    let input_refs = input_refs(asset_id);
    let options = options(output_format);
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
        Ok(UnitOutput::Empty(_)) => Ok(()),
        Ok(_) => Err(format!("{stage:?} returned a non-empty result")),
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
        .resource(&entry);
    if with_fixtures {
        // The seam gate only needs an explicit directory argument; the synthetic
        // page is written to the workspace, not here.
        let fixtures = workspace.join("fixtures");
        std::fs::create_dir_all(&fixtures)
            .map_err(|error| format!("create fixtures dir: {error}"))?;
        launch = launch.arg("--test-fixtures").arg(&fixtures).resource(&fixtures);
    }
    if let Some(assets) = model_assets {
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

fn write_manifest(workspace: &Path, job_id: &Id, kind: &str) -> Result<(), String> {
    let manifest = json!({ "kind": kind });
    let path = workspace.join(format!("page-{job_id}.json"));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&manifest)
            .map_err(|error| format!("encode page manifest: {error}"))?,
    )
    .map_err(|error| format!("write page manifest {}: {error}", path.display()))
}

/// Write a real 64x64 checkerboard page the engine reads as a textured bubble.
fn write_textured_probe_image(workspace: &Path) -> Result<PathBuf, String> {
    let path = workspace.join("probe-textured.ppm");
    let (width, height) = (64usize, 64usize);
    let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
    for y in 0..height {
        for x in 0..width {
            let value = if ((x / 8) + (y / 8)) % 2 == 0 {
                200u8
            } else {
                60u8
            };
            bytes.extend_from_slice(&[value, value, value]);
        }
    }
    std::fs::write(&path, bytes)
        .map_err(|error| format!("write textured probe image: {error}"))?;
    Ok(path)
}

/// Materialize a valid product manifest for one textured block from T13 OCR
/// output, so a missing LaMa weight is the only pause (never a manifest error).
fn write_probe_manifest(workspace: &Path, job_id: &Id) -> Result<(), String> {
    let image = write_textured_probe_image(workspace)?;
    let ocr = json!({
        "width": 64,
        "height": 64,
        "blocks": [
            {
                "locator": "image:v1:block:0",
                "source_text": "こんにちは",
                "polygon": [[0.125, 0.125], [0.875, 0.125], [0.875, 0.875], [0.125, 0.875]],
                "bbox": [0.125, 0.125, 0.875, 0.875],
                "writing_mode": "horizontal_ltr"
            }
        ]
    });
    let ocr_path = workspace.join(format!("ocr-{job_id}.json"));
    std::fs::write(
        &ocr_path,
        serde_json::to_vec_pretty(&ocr)
            .map_err(|error| format!("encode probe OCR output: {error}"))?,
    )
    .map_err(|error| format!("write probe OCR output: {error}"))?;
    produce_page_manifest(
        workspace,
        job_id,
        &image.to_string_lossy(),
        &[("image:v1:block:0".to_owned(), "你好".to_owned())],
        &[],
    )
    .map_err(|error| format!("produce the probe page manifest: {error}"))?;
    Ok(())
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

    let supervisor = EngineSupervisor::start(
        engine_launch(config, &workspace, true, config.model_assets.as_deref())?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let asset_id = id();

    for route in &config.routes {
        let kind = if route == "color" { "solid" } else { "textured" };
        let route_job = id();
        write_manifest(&workspace, &route_job, kind)?;
        dispatch_stage(
            &dispatcher,
            &supervisor,
            &route_job,
            &asset_id,
            Stage::RepairImage,
            OutputFormat::None,
        )?;
        let repair = read_json(&workspace.join(format!("repair_image-{route_job}.json")))?;
        assert_strategies(&repair, route)?;

        // Typeset on the repaired page and locate the QA diagnostics.
        dispatch_stage(
            &dispatcher,
            &supervisor,
            &route_job,
            &asset_id,
            Stage::Typeset,
            OutputFormat::None,
        )?;
        let typeset = read_json(&workspace.join(format!("typeset-{route_job}.json")))?;
        assert_qa(&typeset)?;

        // Export every delivered image format.
        for format in ["png", "webp", "pdf"] {
            dispatch_stage(
                &dispatcher,
                &supervisor,
                &route_job,
                &asset_id,
                Stage::Export,
                format_of(format),
            )?;
        }
        for artifact in ["comic.png", "comic.webp", "comic.pdf"] {
            let path = workspace.join(artifact);
            if !path.is_file() || path.metadata().map(|m| m.len()).unwrap_or(0) == 0 {
                return Err(format!("export artifact {artifact} was not written"));
            }
        }
    }

    // --- missing LaMa weight is a classified pause, never a color-fill -----
    // A fresh engine without the fixture seam and without model assets must
    // classify the missing weight instead of faking a clean plate.
    let missing_supervisor = EngineSupervisor::start(
        engine_launch(
            config,
            &workspace,
            false,
            Some(Path::new("/nonexistent-models")),
        )?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;
    let missing_job = id();
    write_probe_manifest(&workspace, &missing_job)?;
    let missing_unit = unit_spec(Stage::RepairImage);
    let missing_refs = input_refs(&asset_id);
    let missing_options = options(OutputFormat::None);
    let mut missing_observer = QuietObserver;
    let missing = dispatcher.dispatch(StageCall {
        pipeline: Pipeline::Capture,
        input_subtype: InputSubtype::Page,
        stage: Stage::RepairImage,
        job_id: &missing_job,
        generation: 1,
        unit: &missing_unit,
        options: &missing_options,
        input_refs: &missing_refs,
        supervisor: &missing_supervisor,
        translation: None,
        observer: &mut missing_observer,
        progress: None,
    });
    match missing {
        Err(StageFailure { code: ErrorCode::ModelUnavailable, .. }) => {}
        Err(failure) => {
            return Err(format!(
                "missing LaMa weight must be a classified pause, got {} ({})",
                failure.message_key,
                failure.code.as_str()
            ))
        }
        Ok(_) => return Err("missing LaMa weight produced a successful result".to_owned()),
    }

    supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    missing_supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    println!("comic: color sampling, LaMa tiles, CJK typeset QA and export verified");
    Ok(())
}

fn format_of(format: &str) -> OutputFormat {
    match format {
        "png" => OutputFormat::Png,
        "webp" => OutputFormat::Webp,
        "pdf" => OutputFormat::Pdf,
        _ => OutputFormat::None,
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read workspace artifact {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("workspace artifact {} is not JSON: {error}", path.display()))
}

fn assert_strategies(result: &Value, route: &str) -> Result<(), String> {
    let decisions = result
        .get("decisions")
        .and_then(Value::as_array)
        .ok_or_else(|| "repair artifact has no decisions array".to_owned())?;
    if decisions.is_empty() {
        return Err("repair artifact has no decisions".to_owned());
    }
    let expected = if route == "color" { "color" } else { "lama" };
    let mut protected = 0usize;
    let mut erased = 0usize;
    for decision in decisions {
        let is_protected = decision
            .get("protected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_protected {
            protected += 1;
            continue;
        }
        let strategy = decision.get("strategy").and_then(Value::as_str).unwrap_or("");
        if strategy != expected {
            return Err(format!(
                "unexpected repair strategy {strategy:?}, expected {expected:?}"
            ));
        }
        erased += 1;
    }
    if erased == 0 {
        return Err("no erasable block was repaired".to_owned());
    }
    if protected == 0 {
        return Err("no protected block survived repair".to_owned());
    }
    Ok(())
}

fn assert_qa(result: &Value) -> Result<(), String> {
    let issues = result
        .get("issues")
        .and_then(Value::as_array)
        .ok_or_else(|| "typeset artifact has no issues array".to_owned())?;
    let codes: Vec<&str> = issues
        .iter()
        .filter_map(|issue| issue.get("code").and_then(Value::as_str))
        .collect();
    for expected in ["OVERFLOW", "VERTICAL_PUNCTUATION", "MISSING_GLYPH"] {
        if !codes.contains(&expected) {
            return Err(format!("expected a {expected} diagnostic, got {codes:?}"));
        }
    }
    // Rendered-pixel presence: the uncropped glyph mask must have recorded ink,
    // so a blank synthetic-font success (tofu) cannot pass.
    let ink_pixels = result
        .get("ink_pixels")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if ink_pixels == 0 {
        return Err("typeset drew no ink; rendered-pixel presence is missing".to_owned());
    }
    // The uncropped glyph mask artifact itself must exist and be non-empty.
    let mask_path = result
        .get("mask_path")
        .and_then(Value::as_str)
        .ok_or_else(|| "typeset artifact has no mask_path".to_owned())?;
    let path = Path::new(mask_path);
    if !path.is_file() || path.metadata().map(|m| m.len()).unwrap_or(0) == 0 {
        return Err(format!("uncropped glyph mask was not written at {mask_path}"));
    }
    Ok(())
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _stage: Stage, _segment_ids: &[Id], _profile_id: &Id) {}
    fn model_request_finished(
        &mut self,
        _stage: Stage,
        _outcome: transly_app::jobs::ModelCallOutcome,
        _model_label: Option<&str>,
    ) {
    }
}
