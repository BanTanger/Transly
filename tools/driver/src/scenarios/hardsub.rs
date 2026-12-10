// Real hardsub Job stage round trip from `docs/implementation.md` T35.
//
// The `hardsub` scenario drives the picture branch of the frozen Stage routing:
// it writes the user-confirmed region manifest, then sends `detect_region`,
// `sample_frames` and `ocr_hardsub` units to the real engine over IPC. The
// Python dispatcher resolves them to the hardsub registration, which validates
// the region, samples frames by PTS through the fixture seam and folds the
// recognized text into cues. The `hardsub-merge` scenario pre-writes the OCR and
// ASR artifacts and sends `merge_cues`, proving the pure dual-track merge with
// zero model calls. Real ffmpeg extraction and real OCR weights are not
// redistributed, so real inference is exercised only through the classified
// failure paths and the synthetic fixture seam.

use std::path::{Path, PathBuf};
use std::time::Duration;

use transly_app::jobs::{
    InputSubtype, ModelCallOutcome, StageCall, StageDispatch, StageFailure, StageObserver,
};
use transly_app::PipelineDispatcher;
use transly_core::{
    Browser, Digest, EmptyPayload, Id, InputRef, InputVideoRef, InputVideoTag, JobOptions, Label,
    Lang, OutputFormat, Pipeline, Quality, Stage, UnitOutput, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};

use crate::scenario_registry::ScenarioDescriptor;

const HARDSUB_USAGE: &str = "\
usage: transly-driver scenario hardsub --fixture-server <dir> [--faults all|none]
           [--python <command>] [--model-assets <dir>] [--workspace <dir>]

Real hardsub stages over the frozen Stage routing. --fixture-server names the
directory holding the media metadata and sampled frames (the driver passes it to
the engine as --test-fixtures). --faults all also exercises the invalid-region
VL_HARDSUB_REGION_INVALID rejection. --model-assets names the granted models
root (translated to TRANSLY_MODEL_ASSETS). --python defaults to
TRANSLY_TEST_PYTHON or python3.";

const MERGE_USAGE: &str = "\
usage: transly-driver scenario hardsub-merge [--faults all|none]
           [--python <command>] [--workspace <dir>]

Real merge_cues over the frozen Stage routing. The scenario pre-writes the
ocr_hardsub and transcribe artifacts and sends one merge_cues unit, proving the
pure dual-track merge with zero model calls. --faults all also exercises the
different-language and low-similarity review paths.";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![
        ScenarioDescriptor {
            id: "hardsub",
            description: "real hardsub region/sample/ocr via the frozen dispatcher with a fixture server",
            run: run_hardsub,
        },
        ScenarioDescriptor {
            id: "hardsub-merge",
            description: "real dual-track merge_cues via the frozen dispatcher",
            run: run_hardsub_merge,
        },
    ]
}

fn run_hardsub(arguments: &[String]) -> Result<(), String> {
    if wants_help(arguments) {
        println!("{HARDSUB_USAGE}");
        return Ok(());
    }
    let config = parse_hardsub(arguments)?;
    execute_hardsub(&config)
}

fn run_hardsub_merge(arguments: &[String]) -> Result<(), String> {
    if wants_help(arguments) {
        println!("{MERGE_USAGE}");
        return Ok(());
    }
    let config = parse_merge(arguments)?;
    execute_merge(&config)
}

struct HardsubConfig {
    fixture_server: PathBuf,
    python: String,
    model_assets: Option<PathBuf>,
    workspace: Option<PathBuf>,
    faults: bool,
}

struct MergeConfig {
    python: String,
    workspace: Option<PathBuf>,
    faults: bool,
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

fn parse_hardsub(arguments: &[String]) -> Result<HardsubConfig, String> {
    let mut fixture_server: Option<String> = None;
    let mut python: Option<String> = None;
    let mut model_assets: Option<String> = None;
    let mut workspace: Option<String> = None;
    let mut faults = true;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--fixture-server" => {
                fixture_server = Some(value_of(arguments, index)?);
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
            "--faults" => {
                faults = parse_faults(value_of(arguments, index)?)?;
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let fixture_server = fixture_server
        .map(PathBuf::from)
        .ok_or_else(|| "--fixture-server is required".to_owned())?;
    Ok(HardsubConfig {
        fixture_server,
        python: python.unwrap_or_else(default_python),
        model_assets: model_assets.map(PathBuf::from),
        workspace: workspace.map(PathBuf::from),
        faults,
    })
}

fn parse_merge(arguments: &[String]) -> Result<MergeConfig, String> {
    let mut python: Option<String> = None;
    let mut workspace: Option<String> = None;
    let mut faults = true;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--python" => {
                python = Some(value_of(arguments, index)?);
                index += 2;
            }
            "--workspace" => {
                workspace = Some(value_of(arguments, index)?);
                index += 2;
            }
            "--faults" => {
                faults = parse_faults(value_of(arguments, index)?)?;
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(MergeConfig {
        python: python.unwrap_or_else(default_python),
        workspace: workspace.map(PathBuf::from),
        faults,
    })
}

fn parse_faults(value: String) -> Result<bool, String> {
    match value.as_str() {
        "all" => Ok(true),
        "none" => Ok(false),
        other => Err(format!("unknown --faults value: {other}")),
    }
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
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("UUIDv7")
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

fn unit_spec(stage: Stage) -> UnitSpec {
    UnitSpec {
        stage,
        unit_key: digest(1),
        input_fingerprint: digest(2),
        execution_fingerprint: digest(3),
        payload: UnitPayload::Empty(EmptyPayload {}),
    }
}

fn local_video_refs(media_path: &str) -> Vec<InputRef> {
    vec![InputRef::Video(InputVideoRef {
        kind: InputVideoTag::Video,
        url: String::new(),
        browser: Browser::None,
        profile_ref: Label::try_from("fixture".to_owned()).expect("label"),
        media_path: Some(media_path.to_owned()),
    })]
}

fn dispatch_video(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    stage: Stage,
    media_path: &str,
) -> Result<UnitOutput, StageFailure> {
    let unit = unit_spec(stage);
    let input_refs = local_video_refs(media_path);
    let options = options();
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::VideoLink,
        input_subtype: InputSubtype::Video,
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
    dispatcher.dispatch(call)
}

fn engine_launch(config: &HardsubConfig, workspace: &Path) -> Result<EngineLaunch, String> {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    if !entry.is_file() {
        return Err(format!("engine entry is missing: {}", entry.display()));
    }
    let fixtures = std::fs::canonicalize(&config.fixture_server)
        .map_err(|error| format!("resolve --fixture-server: {error}"))?;
    let mut launch = EngineLaunch::new(&config.python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine.clone())
        .env("TRANSLY_WORKSPACE", workspace)
        .resource(&entry)
        .arg("--test-fixtures")
        .arg(&fixtures)
        .resource(&fixtures);
    if let Some(assets) = &config.model_assets {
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

fn merge_engine_launch(config: &MergeConfig, workspace: &Path) -> Result<EngineLaunch, String> {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    if !entry.is_file() {
        return Err(format!("engine entry is missing: {}", entry.display()));
    }
    Ok(EngineLaunch::new(&config.python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine.clone())
        .env("TRANSLY_WORKSPACE", workspace)
        .resource(&entry))
}

fn prepare_workspace(workspace: Option<&PathBuf>) -> Result<PathBuf, String> {
    let workspace = match workspace {
        Some(path) => path.clone(),
        None => tempfile::tempdir()
            .map_err(|error| format!("create temp workspace: {error}"))?
            .path()
            .to_path_buf(),
    };
    std::fs::create_dir_all(&workspace)
        .map_err(|error| format!("create --workspace {}: {error}", workspace.display()))?;
    std::fs::canonicalize(&workspace)
        .map_err(|error| format!("resolve --workspace {}: {error}", workspace.display()))
}

fn write_region(workspace: &Path, job_id: &Id, region: serde_json::Value) -> Result<(), String> {
    let path = workspace.join(format!("region-{job_id}.json"));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&region).map_err(|error| format!("encode region: {error}"))?,
    )
    .map_err(|error| format!("write region manifest: {error}"))
}

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("read {path:?}: {error}"))?;
    serde_json::from_str(&text).map_err(|error| format!("parse {path:?}: {error}"))
}

fn execute_hardsub(config: &HardsubConfig) -> Result<(), String> {
    let workspace = prepare_workspace(config.workspace.as_ref())?;

    let dispatcher = PipelineDispatcher::builtin();
    if let Some(error) = dispatcher.registry_error() {
        return Err(format!("the delivered registry is invalid: {error}"));
    }

    let supervisor = EngineSupervisor::start(
        engine_launch(config, &workspace)?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let result = run_hardsub_cases(&dispatcher, &supervisor, &workspace, config);
    let shutdown = supervisor.shutdown(Duration::from_secs(5));
    result?;
    shutdown.map_err(|error| format!("shut the engine down: {error}"))?;

    println!("hardsub: region/sample/ocr round trip through the frozen dispatcher");
    Ok(())
}

fn run_hardsub_cases(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
    config: &HardsubConfig,
) -> Result<(), String> {
    check_happy_path(dispatcher, supervisor, workspace)?;
    if config.faults {
        check_invalid_region(dispatcher, supervisor, workspace)?;
    }
    Ok(())
}

fn check_happy_path(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let media_path = "hardsub_local.mp4";
    let region = serde_json::json!({"x0": 0.1, "y0": 0.8, "x1": 0.9, "y1": 0.95});
    write_region(workspace, &job_id, region)?;

    dispatch_video(dispatcher, supervisor, &job_id, Stage::DetectRegion, media_path)
        .map_err(|failure| format!("detect_region was refused: {}", failure.message_key))?;
    dispatch_video(dispatcher, supervisor, &job_id, Stage::SampleFrames, media_path)
        .map_err(|failure| format!("sample_frames was refused: {}", failure.message_key))?;
    dispatch_video(dispatcher, supervisor, &job_id, Stage::OcrHardsub, media_path)
        .map_err(|failure| format!("ocr_hardsub was refused: {}", failure.message_key))?;

    let artifact = read_json(&workspace.join(format!("ocr_hardsub-{job_id}.json")))?;
    let cues = artifact["cues"]
        .as_array()
        .ok_or_else(|| "ocr_hardsub artifact has no cues".to_owned())?;
    if cues.len() != 2 {
        return Err(format!("hardsub produced {} cues, expected 2", cues.len()));
    }
    let first = &cues[0];
    if first["source"].as_str() != Some("hardsub") {
        return Err("hardsub cue lost its source marker".to_owned());
    }
    if first["start_ms"].as_i64() != Some(500) {
        return Err("hardsub cue start is not taken from PTS".to_owned());
    }
    let report = artifact["report"].as_object();
    if report.and_then(|r| r.get("ocr_count")).and_then(|c| c.as_i64()).unwrap_or(0) == 0 {
        return Err("hardsub report recorded no OCR count".to_owned());
    }
    Ok(())
}

fn check_invalid_region(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let media_path = "hardsub_local.mp4";
    let region = serde_json::json!({"x0": 1.2, "y0": 0.8, "x1": 1.5, "y1": 0.95});
    write_region(workspace, &job_id, region)?;

    let failure = match dispatch_video(
        dispatcher,
        supervisor,
        &job_id,
        Stage::DetectRegion,
        media_path,
    ) {
        Ok(_) => return Err("an invalid region fabricated a success".to_owned()),
        Err(failure) => failure,
    };
    let expected = domain_code("VL_HARDSUB_REGION_INVALID");
    if failure.domain_code != Some(expected) {
        return Err(format!(
            "invalid region classified {:?}, expected {expected:?}",
            failure.domain_code
        ));
    }
    Ok(())
}

fn execute_merge(config: &MergeConfig) -> Result<(), String> {
    let workspace = prepare_workspace(config.workspace.as_ref())?;

    let dispatcher = PipelineDispatcher::builtin();
    if let Some(error) = dispatcher.registry_error() {
        return Err(format!("the delivered registry is invalid: {error}"));
    }

    let supervisor = EngineSupervisor::start(
        merge_engine_launch(config, &workspace)?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let result = run_merge_cases(&dispatcher, &supervisor, &workspace, config);
    let shutdown = supervisor.shutdown(Duration::from_secs(5));
    result?;
    shutdown.map_err(|error| format!("shut the engine down: {error}"))?;

    println!("hardsub-merge: dual-track merge through the frozen dispatcher");
    Ok(())
}

fn run_merge_cases(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
    config: &MergeConfig,
) -> Result<(), String> {
    check_same_sentence_merge(dispatcher, supervisor, workspace)?;
    if config.faults {
        check_review_band(dispatcher, supervisor, workspace)?;
    }
    Ok(())
}

fn write_cues(
    workspace: &Path,
    stage: &str,
    job_id: &Id,
    cues: serde_json::Value,
) -> Result<(), String> {
    let path = workspace.join(format!("{stage}-{job_id}.json"));
    let body = serde_json::json!({"cues": cues});
    std::fs::write(&path, serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?)
        .map_err(|error| format!("write {stage} artifact: {error}"))
}

fn check_same_sentence_merge(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    write_cues(
        workspace,
        "ocr_hardsub",
        &job_id,
        serde_json::json!([
            {"text": "Hello world", "start_ms": 1000, "end_ms": 2000, "source": "hardsub"}
        ]),
    )?;
    write_cues(
        workspace,
        "transcribe",
        &job_id,
        serde_json::json!([
            {"text": "Hello world", "start_ms": 1200, "end_ms": 2200, "locator": "asr:v1:1200-2200"}
        ]),
    )?;

    dispatch_video(dispatcher, supervisor, &job_id, Stage::MergeCues, "hardsub_local.mp4")
        .map_err(|failure| format!("merge_cues was refused: {}", failure.message_key))?;

    let artifact = read_json(&workspace.join(format!("merge_cues-{job_id}.json")))?;
    let cues = artifact["cues"]
        .as_array()
        .ok_or_else(|| "merge_cues artifact has no cues".to_owned())?;
    if cues.len() != 1 {
        return Err(format!("merge produced {} cues, expected 1", cues.len()));
    }
    if cues[0]["source"].as_str() != Some("both") {
        return Err("merged cue lost the source=both marker".to_owned());
    }
    if cues[0]["start_ms"].as_i64() != Some(1200) {
        return Err("merged cue time is not the ASR time".to_owned());
    }
    Ok(())
}

fn check_review_band(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    write_cues(
        workspace,
        "ocr_hardsub",
        &job_id,
        serde_json::json!([
            {"text": "Hello world", "start_ms": 1000, "end_ms": 2000, "source": "hardsub"}
        ]),
    )?;
    write_cues(
        workspace,
        "transcribe",
        &job_id,
        serde_json::json!([
            {"text": "Hello wrold", "start_ms": 1200, "end_ms": 2200, "locator": "asr:v1:1200-2200"}
        ]),
    )?;

    dispatch_video(dispatcher, supervisor, &job_id, Stage::MergeCues, "hardsub_local.mp4")
        .map_err(|failure| format!("merge_cues was refused: {}", failure.message_key))?;

    let artifact = read_json(&workspace.join(format!("merge_cues-{job_id}.json")))?;
    let cues = artifact["cues"]
        .as_array()
        .ok_or_else(|| "merge_cues artifact has no cues".to_owned())?;
    let needs_review = cues[0]["needs_review"].as_bool().unwrap_or(false);
    if !needs_review {
        return Err("a 0.6-0.9 similarity cue was not flagged needs_review".to_owned());
    }
    Ok(())
}

fn domain_code(expected: &str) -> transly_core::DomainCode {
    serde_json::from_str(&format!("\"{expected}\""))
        .unwrap_or_else(|_| panic!("not a domain code value: {expected}"))
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _: Stage, _: &[Id], _: &Id) {}

    fn model_request_finished(&mut self, _: Stage, _: ModelCallOutcome, _: Option<&str>) {}
}
