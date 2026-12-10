// Real web Job stage round trip from `docs/implementation.md` T17.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`) and sends `resolve_link`, `extract_web` and
// `fetch_images` units to the real engine over IPC. The Python dispatcher
// resolves them to the web registration, which validates the public target,
// extracts the ordered body (rendering JavaScript pages through the synthetic
// renderer seam) and downloads the body images. The seam is enabled only by the
// explicit `--test-fixtures <dir>` engine argument this driver passes; nothing
// here calls the capability directly, so a missing or duplicate route surfaces
// as a classified failure instead of a fabricated success. Real network and
// browser access are not available, so the static/SPA body is exercised through
// the fixture seam and the real-site and real-render gates are NOT VERIFIED.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use transly_app::jobs::{
    InputSubtype, ModelCallOutcome, StageCall, StageDispatch, StageFailure, StageObserver,
};
use transly_app::PipelineDispatcher;
use transly_core::{
    Digest, EmptyPayload, ErrorCode, Id, InputRef, InputWebRef, InputWebTag, JobOptions, Label,
    Lang, OutputFormat, Pipeline, Quality, Stage, UnitOutput, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario web --cases static,spa,images,blocked
           [--fixtures <dir>] [--python <command>] [--workspace <dir>]

Real web stages over the frozen Stage routing. --fixtures names the directory
holding the HTML pages and the synthetic resolver/renderer inputs (defaults to
engine/tests/web/fixtures; the engine reads them only when launched with
--test-fixtures). --python defaults to TRANSLY_TEST_PYTHON or python3.";

const CASES: &[&str] = &["static", "spa", "images", "blocked"];

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "web",
        description: "real web stages via the frozen dispatcher: public URL, ordered body, SPA render, classified failures",
        run,
    }]
}

struct Config {
    fixtures: PathBuf,
    python: String,
    workspace: Option<PathBuf>,
    cases: Vec<String>,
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

fn run(arguments: &[String]) -> Result<(), String> {
    if wants_help(arguments) {
        println!("{USAGE}");
        return Ok(());
    }
    let config = parse(arguments)?;
    execute(&config)
}

fn parse(arguments: &[String]) -> Result<Config, String> {
    let mut fixtures: Option<String> = None;
    let mut python: Option<String> = None;
    let mut workspace: Option<String> = None;
    let mut cases: Option<String> = None;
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
            "--workspace" => {
                workspace = Some(value_of(arguments, index)?);
                index += 2;
            }
            "--cases" => {
                cases = Some(value_of(arguments, index)?);
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let cases: Vec<String> = match cases {
        Some(list) => list.split(',').map(|name| name.trim().to_owned()).collect(),
        None => CASES.iter().map(|name| (*name).to_owned()).collect(),
    };
    if cases.is_empty() {
        return Err("--cases requires at least one case name".to_owned());
    }
    for case in &cases {
        if !CASES.contains(&case.as_str()) {
            return Err(format!("unknown case: {case}"));
        }
    }
    Ok(Config {
        fixtures: fixtures.map(PathBuf::from).unwrap_or_else(default_fixtures),
        python: python.unwrap_or_else(default_python),
        workspace: workspace.map(PathBuf::from),
        cases,
    })
}

fn default_fixtures() -> PathBuf {
    repo_root()
        .join("engine")
        .join("tests")
        .join("web")
        .join("fixtures")
}

fn default_python() -> String {
    if let Ok(command) = std::env::var("TRANSLY_TEST_PYTHON") {
        return command;
    }
    let relative = if cfg!(windows) {
        Path::new(".venv").join("Scripts").join("python.exe")
    } else {
        Path::new(".venv").join("bin").join("python")
    };
    let venv = repo_root().join("engine").join(relative);
    if venv.is_file() {
        return venv.display().to_string();
    }
    if cfg!(windows) {
        "python".to_owned()
    } else {
        "python3".to_owned()
    }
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

fn input_refs(url: &str) -> Vec<InputRef> {
    vec![InputRef::Web(InputWebRef {
        kind: InputWebTag::Web,
        url: url.to_owned(),
    })]
}

/// One web stage through the product dispatcher, never a direct engine call.
fn dispatch_stage(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    url: &str,
    stage: Stage,
    output_format: OutputFormat,
) -> Result<(), StageFailure> {
    let unit = unit_spec(stage);
    let refs = input_refs(url);
    let options = options(output_format);
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::WebLink,
        input_subtype: InputSubtype::Web,
        stage,
        job_id,
        generation: 1,
        unit: &unit,
        options: &options,
        input_refs: &refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: None,
    };
    match dispatcher.dispatch(call) {
        Ok(UnitOutput::Empty(_)) => Ok(()),
        Ok(_) => Err(StageFailure::new(
            ErrorCode::InternalError,
            "stage.invalid_output",
        )),
        Err(failure) => Err(failure),
    }
}

fn write_manifest(workspace: &Path, job_id: &Id, url: &str, fixture: &str) -> Result<(), String> {
    let manifest = json!({ "url": url, "fixture": fixture });
    let path = workspace.join(format!("web-{job_id}.json"));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&manifest)
            .map_err(|error| format!("encode web manifest: {error}"))?,
    )
    .map_err(|error| format!("write web manifest {}: {error}", path.display()))
}

fn engine_launch(config: &Config, workspace: &Path, fixtures: &Path) -> Result<EngineLaunch, String> {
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
    let fixtures = std::fs::canonicalize(fixtures)
        .map_err(|error| format!("resolve --fixtures: {error}"))?;
    launch = launch.arg("--test-fixtures").arg(&fixtures).resource(&fixtures);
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

    let fixtures = std::fs::canonicalize(&config.fixtures)
        .map_err(|error| format!("resolve --fixtures: {error}"))?;
    let supervisor = EngineSupervisor::start(
        engine_launch(config, &workspace, &fixtures)?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let result = run_cases(&dispatcher, &supervisor, &workspace, &config.cases);
    let shutdown = supervisor.shutdown(Duration::from_secs(5));
    result?;
    shutdown.map_err(|error| format!("shut the engine down: {error}"))?;

    println!("web: {} cases routed through resolve_link/extract_web/fetch_images", config.cases.len());
    Ok(())
}

fn run_cases(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
    cases: &[String],
) -> Result<(), String> {
    for case in cases {
        if let Err(error) = match case.as_str() {
            "static" => check_static(dispatcher, supervisor, workspace),
            "spa" => check_spa(dispatcher, supervisor, workspace),
            "images" => check_images(dispatcher, supervisor, workspace),
            "blocked" => check_blocked(dispatcher, supervisor, workspace),
            other => return Err(format!("unknown case: {other}")),
        } {
            return Err(format!("case {case}: {error}"));
        }
    }
    Ok(())
}

fn check_static(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let url = "https://article.test/static";
    write_manifest(workspace, &job_id, url, "static")?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::ResolveLink, OutputFormat::None)
        .map_err(|failure| format!("resolve_link refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::ExtractWeb, OutputFormat::None)
        .map_err(|failure| format!("extract_web refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::FetchImages, OutputFormat::None)
        .map_err(|failure| format!("fetch_images refused: {} ({})", failure.message_key, failure.code.as_str()))?;

    let result = read_json(&workspace.join(format!("extract_web-{job_id}.json")))?;
    assert_ordered_body(&result, &["heading", "paragraph", "image"])?;
    assert_body_has_text(&result, "opening paragraph")?;
    assert_boilerplate_excluded(&result)?;
    let images = read_json(&workspace.join(format!("fetch_images-{job_id}.json")))?;
    assert_downloaded(&images, 1)?;
    Ok(())
}

fn check_spa(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let url = "https://article.test/spa";
    write_manifest(workspace, &job_id, url, "spa")?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::ResolveLink, OutputFormat::None)
        .map_err(|failure| format!("resolve_link refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::ExtractWeb, OutputFormat::None)
        .map_err(|failure| format!("extract_web refused: {} ({})", failure.message_key, failure.code.as_str()))?;

    let result = read_json(&workspace.join(format!("extract_web-{job_id}.json")))?;
    let rendered = result
        .get("rendered")
        .and_then(Value::as_bool)
        .ok_or("extract_web result has no rendered flag")?;
    if !rendered {
        return Err("the SPA case must actually render, not reuse the static shell".to_owned());
    }
    assert_body_has_text(&result, "only exists after JavaScript")?;
    Ok(())
}

fn check_images(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let url = "https://article.test/images";
    write_manifest(workspace, &job_id, url, "images")?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::ResolveLink, OutputFormat::None)
        .map_err(|failure| format!("resolve_link refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::ExtractWeb, OutputFormat::None)
        .map_err(|failure| format!("extract_web refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    dispatch_stage(dispatcher, supervisor, &job_id, url, Stage::FetchImages, OutputFormat::None)
        .map_err(|failure| format!("fetch_images refused: {} ({})", failure.message_key, failure.code.as_str()))?;

    let result = read_json(&workspace.join(format!("extract_web-{job_id}.json")))?;
    assert_table_cells(&result)?;
    assert_ordered_lists(&result)?;
    assert_two_images_in_order(&result)?;
    let images = read_json(&workspace.join(format!("fetch_images-{job_id}.json")))?;
    assert_downloaded(&images, 2)?;
    Ok(())
}

fn check_blocked(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    // Private DNS is a deterministic refusal with its own copy, never a
    // fabricated body and never a retryable "engine not ready" pause.
    let job_id = id();
    write_manifest(workspace, &job_id, "https://private.test/article", "private")?;
    match dispatch_stage(dispatcher, supervisor, &job_id, "https://private.test/article", Stage::ResolveLink, OutputFormat::None) {
        Ok(()) => return Err("a private DNS target must be refused".to_owned()),
        Err(failure)
            if failure.code == ErrorCode::InvalidArgument
                && failure.message_key == "stage.web_private_target" => {}
        Err(failure) => return Err(format!("private target classified as {} ({})", failure.message_key, failure.code.as_str())),
    }

    // Login wall is a classified pause.
    let job_id = id();
    write_manifest(workspace, &job_id, "https://article.test/login", "login")?;
    match dispatch_stage(dispatcher, supervisor, &job_id, "https://article.test/login", Stage::ExtractWeb, OutputFormat::None) {
        Ok(()) => return Err("a login wall must be refused".to_owned()),
        Err(failure) if failure.code == ErrorCode::ModelUnavailable => {}
        Err(failure) => return Err(format!("login wall classified as {} ({})", failure.message_key, failure.code.as_str())),
    }

    // A SPA without a supported browser is a classified pause.
    let job_id = id();
    write_manifest(workspace, &job_id, "https://article.test/nobrowser", "nobrowser")?;
    match dispatch_stage(dispatcher, supervisor, &job_id, "https://article.test/nobrowser", Stage::ExtractWeb, OutputFormat::None) {
        Ok(()) => return Err("a missing browser must be refused".to_owned()),
        Err(failure) if failure.code == ErrorCode::ModelUnavailable => {}
        Err(failure) => return Err(format!("missing browser classified as {} ({})", failure.message_key, failure.code.as_str())),
    }

    // A failed image records ASSET_MISSING and the body survives.
    let job_id = id();
    write_manifest(workspace, &job_id, "https://article.test/brokenimage", "brokenimage")?;
    dispatch_stage(dispatcher, supervisor, &job_id, "https://article.test/brokenimage", Stage::ExtractWeb, OutputFormat::None)
        .map_err(|failure| format!("extract_web refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    dispatch_stage(dispatcher, supervisor, &job_id, "https://article.test/brokenimage", Stage::FetchImages, OutputFormat::None)
        .map_err(|failure| format!("fetch_images refused: {} ({})", failure.message_key, failure.code.as_str()))?;
    let images = read_json(&workspace.join(format!("fetch_images-{job_id}.json")))?;
    assert_downloaded(&images, 1)?;
    let failed = images
        .get("failed")
        .and_then(Value::as_array)
        .ok_or("fetch_images result has no failed array")?;
    if failed.len() != 1 {
        return Err(format!("expected one failed image, got {}", failed.len()));
    }
    Ok(())
}

// --- assertions --------------------------------------------------------------

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("parse {}: {error}", path.display()))
}

fn units(result: &Value) -> Result<&Vec<Value>, String> {
    result
        .get("units")
        .and_then(Value::as_array)
        .ok_or_else(|| "extract result has no units array".to_owned())
}

fn assert_ordered_body(result: &Value, expected: &[&str]) -> Result<(), String> {
    let units = units(result)?;
    let kinds: Vec<&str> = units
        .iter()
        .map(|unit| unit.get("kind").and_then(Value::as_str).unwrap_or(""))
        .collect();
    let mut position = 0;
    for want in expected {
        if let Some(found) = kinds[position..].iter().position(|kind| kind == want) {
            position += found;
        } else {
            return Err(format!("missing a {want} unit in the body"));
        }
    }
    for (index, unit) in units.iter().enumerate() {
        if unit.get("ordinal").and_then(Value::as_u64) != Some(index as u64) {
            return Err("body units are not densely ordered".to_owned());
        }
    }
    Ok(())
}

fn assert_body_has_text(result: &Value, needle: &str) -> Result<(), String> {
    let units = units(result)?;
    for unit in units {
        if let Some(text) = unit.get("text").and_then(Value::as_str) {
            if text.contains(needle) {
                return Ok(());
            }
        }
    }
    Err(format!("body does not contain {needle:?}"))
}

fn assert_boilerplate_excluded(result: &Value) -> Result<(), String> {
    let units = units(result)?;
    for unit in units {
        if let Some(text) = unit.get("text").and_then(Value::as_str) {
            if text.contains("Home") || text.contains("footer boilerplate") {
                return Err("boilerplate leaked into the body".to_owned());
            }
        }
    }
    Ok(())
}

fn assert_table_cells(result: &Value) -> Result<(), String> {
    let units = units(result)?;
    let cells: Vec<(&str, u64, u64)> = units
        .iter()
        .filter(|unit| unit.get("kind").and_then(Value::as_str) == Some("table_cell"))
        .map(|unit| {
            (
                unit.get("text").and_then(Value::as_str).unwrap_or(""),
                unit.get("row").and_then(Value::as_u64).unwrap_or(0),
                unit.get("column").and_then(Value::as_u64).unwrap_or(0),
            )
        })
        .collect();
    if cells.is_empty() {
        return Err("no table cells extracted".to_owned());
    }
    let mut previous: Option<u64> = None;
    for (_, row, column) in &cells {
        if let Some(last) = previous {
            if *row < last {
                return Err("table row order moved backwards".to_owned());
            }
        }
        previous = Some(*row);
        let _ = column;
    }
    Ok(())
}

fn assert_ordered_lists(result: &Value) -> Result<(), String> {
    let units = units(result)?;
    let items: Vec<bool> = units
        .iter()
        .filter(|unit| unit.get("kind").and_then(Value::as_str) == Some("list_item"))
        .map(|unit| unit.get("list_ordered").and_then(Value::as_bool).unwrap_or(false))
        .collect();
    if items.len() < 4 || items[..4] != [false, false, true, true] {
        return Err("expected two unordered then two ordered list items".to_owned());
    }
    Ok(())
}

fn assert_two_images_in_order(result: &Value) -> Result<(), String> {
    let units = units(result)?;
    let image_indices: Vec<usize> = units
        .iter()
        .enumerate()
        .filter(|(_, unit)| unit.get("kind").and_then(Value::as_str) == Some("image"))
        .map(|(index, _)| index)
        .collect();
    if image_indices.len() != 2 {
        return Err(format!("expected two images, got {}", image_indices.len()));
    }
    if image_indices[0] > image_indices[1] {
        return Err("image order moved backwards".to_owned());
    }
    Ok(())
}

fn assert_downloaded(result: &Value, expected: usize) -> Result<(), String> {
    let downloaded = result
        .get("downloaded")
        .and_then(Value::as_array)
        .ok_or("fetch_images result has no downloaded array")?;
    if downloaded.len() != expected {
        return Err(format!("expected {expected} downloaded images, got {}", downloaded.len()));
    }
    for image in downloaded {
        if image.get("byte_size").and_then(Value::as_u64).unwrap_or(0) == 0 {
            return Err("a downloaded image has no bytes".to_owned());
        }
    }
    Ok(())
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _stage: Stage, _ids: &[Id], _profile: &Id) {}
    fn model_request_finished(
        &mut self,
        _stage: Stage,
        _outcome: ModelCallOutcome,
        _label: Option<&str>,
    ) {
    }
}
