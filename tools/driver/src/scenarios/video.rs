// Real video-link Job stage round trip from `docs/implementation.md` T19.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`) and sends the probe/select/download/parse
// units to the real engine over IPC. The Python dispatcher resolves them to the
// video registration, which probes a single media item, selects one allowed
// subtitle track, downloads it and parses it into cues, all through the
// fixture-server seam enabled by the explicit `--test-fixtures` argument this
// driver passes. The same seam injects the fixed fault vocabulary, so
// playlist/live/private/login/rate/timeout rejections are classified instead of
// fabricating a success.
//
// Real extractors, browsers and model weights are not redistributed, so the
// real download path and the ASR fallback are exercised only through the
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

const USAGE: &str = "\
usage: transly-driver scenario video --fixture-server <dir> [--faults all|none]
           [--python <command>] [--model-assets <dir>] [--workspace <dir>]

Real video stages over the frozen Stage routing. --fixture-server names the
directory holding the media metadata and subtitle/audio bytes (the driver passes
it to the engine as --test-fixtures). --faults all exercises the playlist/live/
private/login/rate/timeout rejections; --faults none runs only the happy path.
--model-assets names the granted models root (translated to TRANSLY_MODEL_ASSETS);
without it the graphic OCR branch is exercised only through the fixture seam.
--python defaults to TRANSLY_TEST_PYTHON or python3.";

/// The URL path key each fault case uses, and the classified failure it expects.
const FAULT_CASES: &[(&str, &str)] = &[
    ("playlist", "VL_NOT_SINGLE_MEDIA"),
    ("live", "VL_NOT_SINGLE_MEDIA"),
    ("region", "VL_NETWORK"),
    ("region_restricted", "VL_REGION_RESTRICTED"),
    ("login", "VL_LOGIN_REQUIRED"),
    ("rate_limited", "VL_RATE_LIMITED"),
    ("timeout", "VL_TIMEOUT"),
];

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "video",
        description: "real video probe/select/download/parse via the frozen dispatcher with a fixture server",
        run,
    }]
}

struct Config {
    fixture_server: PathBuf,
    python: String,
    model_assets: Option<PathBuf>,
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

fn run(arguments: &[String]) -> Result<(), String> {
    if wants_help(arguments) {
        println!("{USAGE}");
        return Ok(());
    }
    let config = parse(arguments)?;
    execute(&config)
}

fn parse(arguments: &[String]) -> Result<Config, String> {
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
                let value = value_of(arguments, index)?;
                faults = match value.as_str() {
                    "all" => true,
                    "none" => false,
                    other => return Err(format!("unknown --faults value: {other}")),
                };
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let fixture_server = fixture_server
        .map(PathBuf::from)
        .ok_or_else(|| "--fixture-server is required".to_owned())?;
    Ok(Config {
        fixture_server,
        python: python.unwrap_or_else(default_python),
        model_assets: model_assets.map(PathBuf::from),
        workspace: workspace.map(PathBuf::from),
        faults,
    })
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

fn video_refs(url: &str) -> Vec<InputRef> {
    vec![InputRef::Video(InputVideoRef {
        kind: InputVideoTag::Video,
        url: url.to_owned(),
        browser: Browser::None,
        profile_ref: Label::try_from("fixture".to_owned()).expect("label"),
        media_path: None,
    })]
}

/// One video stage through the product dispatcher, never a direct engine call.
fn dispatch_video(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    stage: Stage,
    url: &str,
) -> Result<UnitOutput, StageFailure> {
    let unit = unit_spec(stage);
    let input_refs = video_refs(url);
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

fn engine_launch(config: &Config, workspace: &Path) -> Result<EngineLaunch, String> {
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
        engine_launch(config, &workspace)?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let result = run_cases(&dispatcher, &supervisor, &workspace, config);
    let shutdown = supervisor.shutdown(Duration::from_secs(5));
    result?;
    shutdown.map_err(|error| format!("shut the engine down: {error}"))?;

    println!(
        "video: {} fault cases routed through the probe",
        if config.faults { FAULT_CASES.len() } else { 0 }
    );
    Ok(())
}

fn run_cases(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
    config: &Config,
) -> Result<(), String> {
    check_manual_subtitle_path(dispatcher, supervisor, workspace)?;
    check_no_subtitle_falls_back_to_audio(dispatcher, supervisor, workspace)?;
    check_download_reports_byte_progress(dispatcher, supervisor)?;
    if config.faults {
        check_faults(dispatcher, supervisor)?;
    }
    Ok(())
}

fn check_manual_subtitle_path(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let url = "https://fixture.test/single_manual";
    dispatch_video(dispatcher, supervisor, &job_id, Stage::ProbeMedia, url)
        .map_err(|failure| format!("probe_media was refused: {}", failure.message_key))?;
    dispatch_video(dispatcher, supervisor, &job_id, Stage::SelectSubtitle, url)
        .map_err(|failure| format!("select_subtitle was refused: {}", failure.message_key))?;
    dispatch_video(dispatcher, supervisor, &job_id, Stage::DownloadSubtitle, url)
        .map_err(|failure| format!("download_subtitle was refused: {}", failure.message_key))?;
    dispatch_video(dispatcher, supervisor, &job_id, Stage::ParseSubtitle, url)
        .map_err(|failure| format!("parse_subtitle was refused: {}", failure.message_key))?;

    let artifact = workspace.join(format!("parse_subtitle-{job_id}.json"));
    let cues: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&artifact)
            .map_err(|error| format!("read parse artifact: {error}"))?,
    )
    .map_err(|error| format!("parse artifact is not JSON: {error}"))?;
    let count = cues["cues"]
        .as_array()
        .map(|cues| cues.len())
        .ok_or_else(|| "parse artifact has no cues".to_owned())?;
    if count != 2 {
        return Err(format!("manual subtitle produced {count} cues, expected 2"));
    }

    // A manual subtitle must not download audio.
    let media_dir = workspace.join("media");
    let audio_downloaded = media_dir
        .read_dir()
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().contains(".m4a"))
        })
        .unwrap_or(false);
    if audio_downloaded {
        return Err("manual subtitle path downloaded audio".to_owned());
    }
    Ok(())
}

fn check_no_subtitle_falls_back_to_audio(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    workspace: &Path,
) -> Result<(), String> {
    let job_id = id();
    let url = "https://fixture.test/no_subtitle";
    dispatch_video(dispatcher, supervisor, &job_id, Stage::ProbeMedia, url)
        .map_err(|failure| format!("probe_media was refused: {}", failure.message_key))?;
    dispatch_video(dispatcher, supervisor, &job_id, Stage::SelectSubtitle, url)
        .map_err(|failure| format!("select_subtitle was refused: {}", failure.message_key))?;
    // No subtitle exists, so the audio fallback must download audio.
    dispatch_video(dispatcher, supervisor, &job_id, Stage::DownloadAudio, url)
        .map_err(|failure| format!("download_audio was refused: {}", failure.message_key))?;
    let media_dir = workspace.join("media");
    let audio_present = media_dir
        .read_dir()
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().contains(".wav"))
        })
        .unwrap_or(false);
    if !audio_present {
        return Err("no-subtitle fallback did not download audio".to_owned());
    }
    Ok(())
}

/// #127: a download stage must surface its byte count before it returns.
fn check_download_reports_byte_progress(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
) -> Result<(), String> {
    let job_id = id();
    let url = "https://fixture.test/no_subtitle";
    dispatch_video(dispatcher, supervisor, &job_id, Stage::ProbeMedia, url)
        .map_err(|failure| format!("probe_media was refused: {}", failure.message_key))?;

    let unit = unit_spec(Stage::DownloadAudio);
    let input_refs = video_refs(url);
    let options = options();
    let mut observer = QuietObserver;
    let mut seen: Vec<(Stage, u64, Option<u64>)> = Vec::new();
    let mut sink = |stage: Stage, completed: u64, total: Option<u64>| {
        seen.push((stage, completed, total));
    };
    let call = StageCall {
        pipeline: Pipeline::VideoLink,
        input_subtype: InputSubtype::Video,
        stage: Stage::DownloadAudio,
        job_id: &job_id,
        generation: 1,
        unit: &unit,
        options: &options,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
        progress: Some(&mut sink),
    };
    dispatcher
        .dispatch(call)
        .map_err(|failure| format!("download_audio was refused: {}", failure.message_key))?;

    let reported = seen.iter().any(|(stage, completed, total)| {
        *stage == Stage::DownloadAudio && *completed > 0 && total.is_some_and(|total| total > 0)
    });
    if !reported {
        return Err(format!(
            "download_audio returned without a byte-progress event: {seen:?}"
        ));
    }
    Ok(())
}

fn check_faults(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
) -> Result<(), String> {
    for (name, expected) in FAULT_CASES {
        let job_id = id();
        let url = format!("https://fixture.test/{name}");
        let result = dispatch_video(dispatcher, supervisor, &job_id, Stage::ProbeMedia, &url);
        let failure = match result {
            Ok(_) => return Err(format!("{name} probe fabricated a success")),
            Err(failure) => failure,
        };
        let expected_code = domain_code(expected);
        if failure.domain_code != Some(expected_code) {
            return Err(format!(
                "{name} probe classified {:?}, expected {expected}",
                failure.domain_code
            ));
        }
    }
    Ok(())
}

/// Parse one closed ``VL_*`` literal back into its core enum variant.
fn domain_code(expected: &str) -> transly_core::DomainCode {
    serde_json::from_str(&format!("\"{expected}\""))
        .unwrap_or_else(|_| panic!("not a domain code value: {expected}"))
}

struct QuietObserver;

impl StageObserver for QuietObserver {
    fn model_request_started(&mut self, _: Stage, _: &[Id], _: &Id) {}

    fn model_request_finished(&mut self, _: Stage, _: ModelCallOutcome, _: Option<&str>) {}
}
