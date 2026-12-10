// Real subtitle capability from `docs/implementation.md` T11.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`), sends the subtitle document through the real
// engine process and reads the sentence candidates the registered Python route
// returns. Nothing here calls a parser or a writer directly: a missing or
// bypassed route fails the run instead of producing a plausible summary.
//
// The frozen unit envelope carries opaque fingerprints; the Job layer owns the
// real ones, so this capability check uses a fixed digest. Cue identity is not
// derived from a fingerprint: it comes from the locator, which the run proves
// stable across formats and repeated dispatches.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use transly_app::jobs::{
    InputSubtype, ModelCallOutcome, StageCall, StageDispatch, StageObserver,
};
use transly_app::PipelineDispatcher;
use transly_core::{
    Digest, Id, InputAssetRef, InputAssetTag, InputRef, JobOptions, Label, Lang, OutputFormat,
    Pipeline, Quality, SegmentOutput, Stage, UnitOutput, UnitPayload, UnitSpec,
};
use transly_core::SegmentUnit;
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario subtitle [--formats srt,ass,vtt]
           [--fixtures <dir>] [--engine <packaged-engine> | --python <command>]

Real subtitle capability through the product Stage registry and the real engine.
Every fixture is parsed and aligned by the registered Python handler; each
requested export format is a distinct route request. --python defaults to
TRANSLY_TEST_PYTHON or python3 and runs engine/entry.py, --fixtures defaults to
tests/fixtures/subtitle.";

/// Fixture name and expected sentence count. A count change is a behaviour
/// change, so it fails here instead of passing silently.
const CASES: &[(&str, usize)] = &[
    ("sample.srt", 4),
    ("bom.srt", 4),
    ("sample.ass", 3),
    ("sample.vtt", 3),
    ("sample.json3", 3),
    ("sample.srv3", 3),
    ("sample.ttml", 3),
    ("container-track.vtt", 1),
    ("two-sentences.srt", 3),
];

/// Documents that must never produce a successful route result.
const REJECTED: &[(&str, &str)] = &[
    ("invalid-time.srt", "stage.engine_transport"),
    ("overlap.srt", "stage.invalid_output"),
];

const OPAQUE_DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "subtitle",
        description: "real subtitle capability via the product Stage registry: parse, cue alignment, srt/ass/vtt routes, QA rejections",
        run,
    }]
}

struct Launch {
    fixtures: PathBuf,
    formats: Vec<OutputFormat>,
    engine: EngineSource,
}

enum EngineSource {
    Packaged(PathBuf),
    Python(String),
}

fn run(arguments: &[String]) -> Result<(), String> {
    if arguments.iter().any(|argument| argument == "--help" || argument == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let launch = parse_launch(arguments)?;
    execute(&launch)
}

fn parse_launch(arguments: &[String]) -> Result<Launch, String> {
    let mut formats: Option<String> = None;
    let mut fixtures: Option<String> = None;
    let mut engine: Option<String> = None;
    let mut python: Option<String> = None;
    let mut index = 0;
    while index < arguments.len() {
        let flag = arguments[index].as_str();
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag {
            "--formats" => set_once(&mut formats, value, flag)?,
            "--fixtures" => set_once(&mut fixtures, value, flag)?,
            "--engine" => set_once(&mut engine, value, flag)?,
            "--python" => set_once(&mut python, value, flag)?,
            other => return Err(format!("unknown argument: {other}")),
        }
        index += 2;
    }
    let formats = match formats {
        Some(list) => parse_formats(&list)?,
        None => vec![OutputFormat::Srt, OutputFormat::Ass, OutputFormat::Vtt],
    };
    let fixtures = match fixtures {
        Some(path) => PathBuf::from(path),
        None => repo_root().join("tests").join("fixtures").join("subtitle"),
    };
    let engine = match (engine, python) {
        (Some(path), None) => EngineSource::Packaged(PathBuf::from(path)),
        (None, Some(command)) => EngineSource::Python(command),
        (Some(_), Some(_)) => return Err("--engine and --python are mutually exclusive".to_owned()),
        (None, None) => EngineSource::Python(default_python()),
    };
    Ok(Launch {
        fixtures,
        formats,
        engine,
    })
}

fn set_once(slot: &mut Option<String>, value: &str, flag: &str) -> Result<(), String> {
    if slot.replace(value.to_owned()).is_some() {
        Err(format!("{flag} was given twice"))
    } else {
        Ok(())
    }
}

fn parse_formats(list: &str) -> Result<Vec<OutputFormat>, String> {
    let mut formats = Vec::new();
    for part in list.split(',') {
        let format = match part.trim() {
            "srt" => OutputFormat::Srt,
            "ass" => OutputFormat::Ass,
            "vtt" => OutputFormat::Vtt,
            other => return Err(format!("--formats does not accept {other}")),
        };
        if !formats.contains(&format) {
            formats.push(format);
        }
    }
    if formats.is_empty() {
        return Err("--formats requires at least one format".to_owned());
    }
    Ok(formats)
}

fn default_python() -> String {
    if let Ok(command) = env::var("TRANSLY_TEST_PYTHON") {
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

fn engine_launch(source: &EngineSource) -> Result<EngineLaunch, String> {
    match source {
        EngineSource::Packaged(path) => {
            if !path.is_file() {
                return Err(format!("--engine is not a file: {}", path.display()));
            }
            let directory = path
                .parent()
                .map(Path::to_path_buf)
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| PathBuf::from("."));
            Ok(EngineLaunch::new(path.clone())
                .cwd(directory)
                .resource(path.clone()))
        }
        EngineSource::Python(command) => {
            let engine = repo_root().join("engine");
            let entry = engine.join("entry.py");
            if !entry.is_file() {
                return Err(format!("engine entry is missing: {}", entry.display()));
            }
            Ok(EngineLaunch::new(command.clone())
                .arg(&entry)
                .cwd(engine.clone())
                .env("PYTHONPATH", engine)
                .resource(&entry))
        }
    }
}

fn execute(launch: &Launch) -> Result<(), String> {
    if !launch.fixtures.is_dir() {
        return Err(format!("fixtures directory is missing: {}", launch.fixtures.display()));
    }
    let dispatcher = PipelineDispatcher::builtin();
    if let Some(error) = dispatcher.registry_error() {
        return Err(format!("the delivered registry is invalid: {error}"));
    }
    let supervisor = EngineSupervisor::start(engine_launch(&launch.engine)?, EngineSettings::default())
        .map_err(|error| format!("start engine: {error}"))?;

    let result = run_cases(&dispatcher, &supervisor, launch);
    let shutdown = supervisor.shutdown(Duration::from_secs(5));
    result?;
    shutdown.map_err(|error| format!("shut the engine down: {error}"))?;
    println!(
        "subtitle: {} fixtures x {} formats, {} rejected documents",
        CASES.len(),
        launch.formats.len(),
        REJECTED.len()
    );
    Ok(())
}

fn run_cases(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    launch: &Launch,
) -> Result<(), String> {
    let mut first_pass: Option<Vec<SegmentOutput>> = None;
    for format in &launch.formats {
        let mut produced = Vec::new();
        for (name, expected) in CASES {
            let document = read_fixture(&launch.fixtures, name)?;
            let output = dispatch(dispatcher, supervisor, &document, *format)
                .map_err(|failure| {
                    format!(
                        "{name} ({}) was refused by the route: {} ({})",
                        format.as_str(),
                        failure.message_key,
                        failure.code.as_str()
                    )
                })?;
            check_candidates(name, *expected, &output)?;
            let again = dispatch(dispatcher, supervisor, &document, *format).map_err(|failure| {
                format!("{name} failed on the second dispatch: {}", failure.message_key)
            })?;
            if again.segments != output.segments {
                return Err(format!("{name} ({}) changed its source cue identity", format.as_str()));
            }
            produced.push(output);
        }
        match &first_pass {
            None => first_pass = Some(produced),
            Some(reference) => {
                if reference != &produced {
                    return Err(format!(
                        "{} changed the parsed cues compared to the first format",
                        format.as_str()
                    ));
                }
            }
        }
    }

    for (name, expected_key) in REJECTED {
        let document = read_fixture(&launch.fixtures, name)?;
        match dispatch(dispatcher, supervisor, &document, launch.formats[0]) {
            Ok(_) => return Err(format!("{name} produced a successful result")),
            Err(failure) if failure.message_key == *expected_key => {}
            Err(failure) => {
                return Err(format!(
                    "{name} was refused as {} instead of {expected_key}",
                    failure.message_key
                ))
            }
        }
    }
    Ok(())
}

fn check_candidates(name: &str, expected: usize, output: &SegmentOutput) -> Result<(), String> {
    if output.segments.len() != expected {
        return Err(format!(
            "{name} produced {} sentences, expected {expected}",
            output.segments.len()
        ));
    }
    let mut previous_end = 0u32;
    for candidate in &output.segments {
        if candidate.source_text.is_empty() {
            return Err(format!("{name} produced an empty sentence"));
        }
        if !candidate.origin_locator.starts_with("subtitle:v1:") {
            return Err(format!(
                "{name} produced a non-subtitle locator: {}",
                candidate.origin_locator
            ));
        }
        if candidate.source_start < previous_end || candidate.source_end <= candidate.source_start {
            return Err(format!(
                "{name} produced overlapping sentence ranges at {}",
                candidate.origin_locator
            ));
        }
        previous_end = candidate.source_end;
    }
    Ok(())
}

fn read_fixture(directory: &Path, name: &str) -> Result<String, String> {
    let path = directory.join(name);
    let bytes = fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{name} is not UTF-8; the driver only sends text"))
}

fn dispatch(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    document: &str,
    output_format: OutputFormat,
) -> Result<SegmentOutput, transly_app::jobs::StageFailure> {
    let job_id = Id::try_from("019ba100-0000-7000-8000-00000000c011").expect("static job id");
    let digest = Digest::of_hex(OPAQUE_DIGEST).expect("static digest");
    let asset_id = Id::try_from("019ba100-0000-7000-8000-00000000c012").expect("static asset id");
    let unit = UnitSpec {
        stage: Stage::Segment,
        unit_key: digest.clone(),
        input_fingerprint: digest.clone(),
        execution_fingerprint: digest,
        payload: UnitPayload::Segment(SegmentUnit {
            source_text: document.to_owned(),
            source_lang: Lang::try_from("ja").expect("source language"),
        }),
    };
    let input_refs = vec![InputRef::Asset(InputAssetRef {
        kind: InputAssetTag::Asset,
        asset_id,
    })];
    let options = JobOptions {
        quality: Quality::Standard,
        target_lang: Lang::try_from("zh-Hans").expect("target language"),
        provider_profile_id: None,
        source_lang: None,
        output_format,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: Label::try_from("1").expect("keyword rules version"),
        pipeline_schema_version: 1,
    };
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::Subtitle,
        input_subtype: InputSubtype::Text,
        stage: Stage::Segment,
        job_id: &job_id,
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
        Ok(UnitOutput::Segment(output)) => Ok(output),
        Ok(_) => Err(transly_app::jobs::StageFailure::new(
            transly_core::ErrorCode::InternalError,
            "stage.invalid_output",
        )),
        Err(failure) => Err(failure),
    }
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _: Stage, _: &[Id], _: &Id) {}

    fn model_request_finished(&mut self, _: Stage, _: ModelCallOutcome, _: Option<&str>) {}
}
