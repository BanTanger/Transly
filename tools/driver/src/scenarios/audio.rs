// Real ASR Job stage round trip from `docs/implementation.md` T15.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`) and sends `vad` and `transcribe` units to the
// real engine over IPC. The Python dispatcher resolves them to the ASR
// registration, which normalizes the media, runs Silero VAD and the
// language-routed adapter through the synthetic VAD/transcription seam. The seam
// is enabled only by the explicit `--test-fixtures <dir>` engine argument this
// driver passes; nothing here calls the adapter directly, so a missing or
// duplicate route surfaces as a classified failure instead of a fabricated
// success. Real SenseVoice/turbo weights are not redistributed, so real
// transcription is exercised only through the failure paths and the synthetic
// fixture seam.

use std::path::{Path, PathBuf};
use std::time::Duration;

use transly_app::jobs::{
    InputSubtype, ModelCallOutcome, StageCall, StageDispatch, StageFailure, StageObserver,
};
use transly_app::PipelineDispatcher;
use transly_core::{
    AsrCue, AsrOutput, AsrUnit, Digest, ErrorCode, Id, InputAssetRef, InputAssetTag, InputRef,
    JobOptions, Label, Lang, OutputFormat, Pipeline, Quality, Stage, UnitOutput, UnitPayload,
    UnitSpec,
};
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario audio --cases silence,zh,ja,en,resume
           [--fixtures <dir>] [--python <command>] [--model-assets <dir>]
           [--workspace <dir>]

Real ASR stages over the frozen Stage routing. --fixtures names the directory
holding the WAV media and the synthetic <stem>.asr.json transcripts (defaults to
engine/tests/asr/fixtures; the engine reads them only when launched with
--test-fixtures). --model-assets names the granted models root; without it the
missing-model pause path is exercised. --python defaults to TRANSLY_TEST_PYTHON
or python3.";

/// A case name, its source language and the expected adapter.
const CASES: &[(&str, &str, &str)] = &[
    ("silence", "zh", "sensevoice"),
    ("zh", "zh", "sensevoice"),
    ("ja", "ja", "turbo"),
    ("en", "en", "turbo"),
];

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "audio",
        description: "real ASR stages via the frozen dispatcher: VAD, language routing, silence, resume",
        run,
    }]
}

struct Config {
    fixtures: PathBuf,
    python: String,
    model_assets: Option<PathBuf>,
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
    let mut model_assets: Option<String> = None;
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
            "--model-assets" => {
                model_assets = Some(value_of(arguments, index)?);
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
        None => CASES.iter().map(|(name, _, _)| (*name).to_owned()).collect(),
    };
    if cases.is_empty() {
        return Err("--cases requires at least one case name".to_owned());
    }
    Ok(Config {
        fixtures: fixtures.map(PathBuf::from).unwrap_or_else(default_fixtures),
        python: python.unwrap_or_else(default_python),
        model_assets: model_assets.map(PathBuf::from),
        workspace: workspace.map(PathBuf::from),
        cases,
    })
}

fn default_fixtures() -> PathBuf {
    repo_root()
        .join("engine")
        .join("tests")
        .join("asr")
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

fn unit_spec(stage: Stage, media_path: &Path, source_lang: &str, resume_from_ms: u64) -> UnitSpec {
    UnitSpec {
        stage,
        unit_key: digest(1),
        input_fingerprint: digest(2),
        execution_fingerprint: digest(3),
        payload: UnitPayload::Asr(AsrUnit {
            media_path: media_path.to_string_lossy().into_owned(),
            source_lang: lang(source_lang),
            resume_from_ms,
        }),
    }
}

/// One ASR stage through the product dispatcher, never a direct engine call.
fn dispatch_asr(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    asset_id: &Id,
    media: &Path,
    source_lang: &str,
    resume_from_ms: u64,
    stage: Stage,
) -> Result<AsrOutput, StageFailure> {
    let unit = unit_spec(stage, media, source_lang, resume_from_ms);
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id: asset_id.clone(),
    })];
    let options = options();
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::Audio,
        input_subtype: InputSubtype::Audio,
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
        Ok(UnitOutput::Asr(output)) => Ok(output),
        Ok(_) => Err(StageFailure::new(
            transly_core::ErrorCode::InternalError,
            "stage.invalid_output",
        )),
        Err(failure) => Err(failure),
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
        let fixtures = std::fs::canonicalize(&config.fixtures)
            .map_err(|error| format!("resolve --fixtures: {error}"))?;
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

    let result = run_cases(&dispatcher, &supervisor, config);
    let shutdown = supervisor.shutdown(Duration::from_secs(5));
    result?;
    shutdown.map_err(|error| format!("shut the engine down: {error}"))?;

    check_missing_model_pause(config, &workspace, &dispatcher)?;

    println!("audio: {} cases routed through vad/transcribe", config.cases.len());
    Ok(())
}

/// A fresh engine without the fixture seam and without model assets must
/// classify the missing weight as a `ModelUnavailable` pause, never return a
/// fabricated success. This proves `--model-assets` is not inert: the fixture
/// seam is disabled, so the real adapter verifies the granted root and pauses.
fn check_missing_model_pause(
    config: &Config,
    workspace: &Path,
    dispatcher: &PipelineDispatcher,
) -> Result<(), String> {
    let missing_supervisor = EngineSupervisor::start(
        engine_launch(
            config,
            workspace,
            false,
            Some(Path::new("/nonexistent-models")),
        )?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start missing-model engine: {error}"))?;

    let media = std::fs::canonicalize(config.fixtures.join("zh.wav"))
        .map_err(|error| format!("resolve fixture media zh: {error}"))?;
    let asset_id = id();
    let job_id = id();
    let missing = dispatch_asr(
        dispatcher,
        &missing_supervisor,
        &job_id,
        &asset_id,
        &media,
        "zh",
        0,
        Stage::Transcribe,
    );
    match missing {
        Err(StageFailure {
            code: ErrorCode::ModelUnavailable,
            ..
        }) => {}
        Err(failure) => {
            return Err(format!(
                "missing ASR model must be a classified pause, got {} ({})",
                failure.message_key,
                failure.code.as_str()
            ))
        }
        Ok(_) => return Err("missing ASR model produced a successful result".to_owned()),
    }

    missing_supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown missing-model engine: {error}"))?;
    Ok(())
}

fn run_cases(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    config: &Config,
) -> Result<(), String> {
    let asset_id = id();
    let job_id = id();
    for case in &config.cases {
        let (name, source_lang, expected_adapter) = match case.as_str() {
            "silence" => ("silence", "zh", "sensevoice"),
            "zh" => ("zh", "zh", "sensevoice"),
            "ja" => ("ja", "ja", "turbo"),
            "en" => ("en", "en", "turbo"),
            "resume" => ("zh", "zh", "sensevoice"),
            other => return Err(format!("unknown --cases entry: {other}")),
        };
        let media = std::fs::canonicalize(config.fixtures.join(format!("{name}.wav")))
            .map_err(|error| format!("resolve fixture media {name}: {error}"))?;

        // The vad route must normalize + VAD without error.
        dispatch_asr(
            dispatcher, supervisor, &job_id, &asset_id, &media, source_lang, 0, Stage::Vad,
        )
        .map_err(|failure| format!("vad ({name}) was refused: {}", failure.message_key))?;

        if case == "resume" {
            check_resume(dispatcher, supervisor, &job_id, &asset_id, &media, source_lang)?;
        } else {
            let output = dispatch_asr(
                dispatcher, supervisor, &job_id, &asset_id, &media, source_lang, 0,
                Stage::Transcribe,
            )
            .map_err(|failure| format!("transcribe ({name}) was refused: {}", failure.message_key))?;
            check_cues(name, source_lang, expected_adapter, &output)?;
        }
    }
    Ok(())
}

fn check_cues(
    name: &str,
    _source_lang: &str,
    expected_adapter: &str,
    output: &AsrOutput,
) -> Result<(), String> {
    if name == "silence" {
        if !output.cues.is_empty() {
            return Err(format!("silence produced {} cues", output.cues.len()));
        }
        return Ok(());
    }
    if output.cues.len() != 2 {
        return Err(format!("{name} produced {} cues, expected 2", output.cues.len()));
    }
    for cue in &output.cues {
        if cue.adapter != expected_adapter {
            return Err(format!(
                "{name} cue {} was routed to {} instead of {expected_adapter}",
                cue.locator, cue.adapter
            ));
        }
    }
    check_ordered_cues(&output.cues)
}

fn check_resume(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    asset_id: &Id,
    media: &Path,
    source_lang: &str,
) -> Result<(), String> {
    let full = dispatch_asr(
        dispatcher, supervisor, job_id, asset_id, media, source_lang, 0, Stage::Transcribe,
    )
    .map_err(|failure| format!("resume (full) was refused: {}", failure.message_key))?;
    if full.cues.len() != 2 {
        return Err(format!("resume produced {} full cues, expected 2", full.cues.len()));
    }
    check_ordered_cues(&full.cues)?;
    let boundary = full.cues[0].end_ms;
    let resumed = dispatch_asr(
        dispatcher, supervisor, job_id, asset_id, media, source_lang, boundary, Stage::Transcribe,
    )
    .map_err(|failure| format!("resume (resumed) was refused: {}", failure.message_key))?;
    if resumed.cues.len() != 1 {
        return Err(format!(
            "resume produced {} resumed cues, expected 1",
            resumed.cues.len()
        ));
    }
    // The resumed run must only re-emit the chunk after the committed boundary;
    // the first chunk's locator must not reappear.
    if resumed.cues[0].locator != full.cues[1].locator {
        return Err(format!(
            "resume emitted {} instead of {}",
            resumed.cues[0].locator, full.cues[1].locator
        ));
    }
    if resumed.cues[0].locator == full.cues[0].locator {
        return Err("resume re-emitted the committed first chunk".to_owned());
    }
    Ok(())
}

fn check_ordered_cues(cues: &[AsrCue]) -> Result<(), String> {
    let mut previous_end = 0u64;
    for cue in cues {
        if !cue.locator.starts_with("asr:v1:") {
            return Err(format!("cue carries a non-ASR locator: {}", cue.locator));
        }
        if cue.start_ms < previous_end || cue.end_ms <= cue.start_ms {
            return Err(format!("cue {} overlaps or inverts time", cue.locator));
        }
        previous_end = cue.end_ms;
    }
    Ok(())
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _: Stage, _: &[Id], _: &Id) {}

    fn model_request_finished(&mut self, _: Stage, _: ModelCallOutcome, _: Option<&str>) {}
}
