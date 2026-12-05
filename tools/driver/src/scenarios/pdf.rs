// Real PDF Job stage round trip from `docs/implementation.md` T16.
//
// The scenario starts from the product Stage entry (`StageDispatch` on the
// delivered `PipelineDispatcher`) and sends a `render_pages` unit to the real
// engine over IPC. The Python dispatcher resolves it to the PDF registration,
// which classifies each page (born-digital, scanned or mixed) with pypdfium2,
// pdfplumber and pypdf — never PyMuPDF — normalizes the text layer, assembles
// cross-page sentences and, under the fixture seam, assembles a real translated
// PDF. Nothing here calls the capability directly, so a missing or duplicate
// route surfaces as a classified failure instead of a fabricated success. The
// only synthetic input is the translation map, honoured only under the explicit
// `--test-fixtures <dir>` engine argument this driver passes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use transly_app::jobs::{InputSubtype, StageCall, StageDispatch, StageFailure, StageObserver};
use transly_app::PipelineDispatcher;
use transly_core::{
    Digest, EmptyPayload, Id, InputAssetRef, InputAssetTag, InputRef, JobOptions, Label, Lang,
    OutputFormat, Pipeline, Quality, Stage, UnitOutput, UnitPayload, UnitSpec,
};
use transly_runtime::engine::{EngineLaunch, EngineSettings, EngineSupervisor};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario pdf --cases <digital,scan,mixed,rotated,cross-page>
           [--python <command>] [--model-assets <dir>] [--workspace <dir>]

Real PDF render_pages acceptance over the frozen Stage routing. --cases names
which fixtures to exercise. The PDF fixtures live under
engine/tests/pdf/fixtures; the translation map is the only synthetic seam and is
honoured only under the explicit --test-fixtures engine argument. --python
defaults to TRANSLY_TEST_PYTHON or python3.";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "pdf",
        description: "real PDF render_pages via the frozen dispatcher: classification, rotation, cross-page assembly, translated PDF",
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
    cases: Vec<String>,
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
    let mut cases: Option<String> = None;
    let mut python: Option<String> = None;
    let mut model_assets: Option<String> = None;
    let mut workspace: Option<String> = None;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--cases" => {
                cases = Some(value_of(arguments, index)?);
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
    let cases = cases
        .ok_or_else(|| "--cases <digital,scan,mixed,rotated,cross-page> is required".to_owned())?
        .split(',')
        .map(|case| case.trim().to_owned())
        .filter(|case| !case.is_empty())
        .collect::<Vec<_>>();
    let known = ["digital", "scan", "mixed", "rotated", "cross-page"];
    for case in &cases {
        if !known.contains(&case.as_str()) {
            return Err(format!("unknown case {case:?} (one of digital, scan, mixed, rotated, cross-page)"));
        }
    }
    Ok(Config {
        cases,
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

/// The fixture translation map, keyed by the deterministic block locators the
/// text extractor and the OCR seam assign to the committed fixtures.
fn translations_for(case: &str) -> Vec<(&'static str, &'static str)> {
    match case {
        "digital" => vec![
            ("pdf:page:0:line:0", "Translated hello."),
            ("pdf:page:0:line:1", "Translated page."),
        ],
        "mixed" => vec![
            ("pdf:page:0:line:0", "Translated caption."),
            ("pdf:page:0:ocr:0", "Scanned one."),
            ("pdf:page:0:ocr:1", "Scanned two."),
        ],
        "scan" => vec![
            ("pdf:page:0:ocr:0", "Scanned one."),
            ("pdf:page:0:ocr:1", "Scanned two."),
        ],
        _ => Vec::new(),
    }
}

fn fixture_pdf(case: &str) -> Result<PathBuf, String> {
    let filename = match case {
        "digital" => "born-digital.pdf",
        "scan" => "scanned.pdf",
        "mixed" => "mixed.pdf",
        "rotated" => "rotated.pdf",
        "cross-page" => "cross-page.pdf",
        other => other,
    };
    let path = repo_root()
        .join("engine/tests/pdf/fixtures")
        .join(filename);
    std::fs::canonicalize(&path).map_err(|error| format!("resolve fixture PDF {case}: {error}"))
}

/// One render_pages stage through the product dispatcher, never a direct call.
fn dispatch_render_pages(
    dispatcher: &PipelineDispatcher,
    supervisor: &EngineSupervisor,
    job_id: &Id,
    asset_id: &Id,
) -> Result<(), String> {
    let unit = unit_spec(Stage::RenderPages);
    let input_refs = input_refs(asset_id);
    let options = options();
    let mut observer = QuietObserver;
    let call = StageCall {
        pipeline: Pipeline::Capture,
        input_subtype: InputSubtype::Page,
        stage: Stage::RenderPages,
        job_id,
        generation: 1,
        unit: &unit,
        options: &options,
        input_refs: &input_refs,
        supervisor,
        translation: None,
        observer: &mut observer,
    };
    match dispatcher.dispatch(call) {
        Ok(UnitOutput::Empty(_)) => Ok(()),
        Ok(_) => Err("render_pages returned a non-empty result".to_owned()),
        Err(failure) => Err(format!(
            "render_pages was refused: {} ({})",
            failure.message_key,
            failure.code.as_str()
        )),
    }
}

fn engine_launch(
    config: &Config,
    workspace: &Path,
    pdf_path: &Path,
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
        .resource(pdf_path);
    if with_fixtures {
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

fn write_manifest(workspace: &Path, job_id: &Id, pdf_path: &Path, case: &str) -> Result<(), String> {
    let translations: serde_json::Map<String, Value> = translations_for(case)
        .into_iter()
        .map(|(locator, text)| (locator.to_owned(), json!(text)))
        .collect();
    let manifest = json!({
        "pdf_path": pdf_path.to_string_lossy(),
        "translations": translations,
    });
    let path = workspace.join(format!("pdf-{job_id}.json"));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&manifest)
            .map_err(|error| format!("encode pdf manifest: {error}"))?,
    )
    .map_err(|error| format!("write pdf manifest {}: {error}", path.display()))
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

    // One engine with the fixture seam serves every case; the granted fixture
    // PDF path is resolved once per case before the manifest is written.
    let supervisor = EngineSupervisor::start(
        engine_launch(
            config,
            &workspace,
            &fixture_pdf("digital")?,
            true,
            config.model_assets.as_deref(),
        )?,
        EngineSettings::default(),
    )
    .map_err(|error| format!("start engine: {error}"))?;

    let asset_id = id();
    for case in &config.cases {
        let pdf_path = fixture_pdf(case)?;
        let job_id = id();
        write_manifest(&workspace, &job_id, &pdf_path, case)?;
        dispatch_render_pages(&dispatcher, &supervisor, &job_id, &asset_id)?;
        let result = read_json(&workspace.join(format!("render_pages-{job_id}.json")))?;
        assert_case(case, &result)?;
    }

    supervisor
        .shutdown(Duration::from_secs(3))
        .map_err(|error| format!("shutdown: {error}"))?;
    println!("pdf: born-digital, scanned, mixed, rotated and cross-page render_pages verified");
    Ok(())
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read workspace artifact {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("workspace artifact {} is not JSON: {error}", path.display()))
}

fn assert_case(case: &str, result: &Value) -> Result<(), String> {
    let pages = result
        .get("pages")
        .and_then(Value::as_array)
        .ok_or_else(|| "render_pages artifact has no pages array".to_owned())?;
    match case {
        "digital" => {
            assert_page_class(pages, 0, "born_digital")?;
            assert_translated_pdf(result)?;
        }
        "scan" => {
            assert_page_class(pages, 0, "scanned")?;
            let page = &pages[0];
            if page.get("needs_ocr").and_then(Value::as_bool) != Some(true) {
                return Err("scanned page was not marked needs_ocr".to_owned());
            }
            let blocks = page
                .get("text_blocks")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if blocks.len() != 2 {
                return Err(format!(
                    "scanned page must carry two OCR text blocks, got {}",
                    blocks.len()
                ));
            }
            for block in blocks {
                let locator = block.get("locator").and_then(Value::as_str).unwrap_or("");
                if !locator.starts_with("pdf:page:0:ocr:") {
                    return Err(format!("scanned block has an unexpected locator {locator:?}"));
                }
            }
            assert_translated_pdf(result)?;
        }
        "mixed" => {
            assert_page_class(pages, 0, "mixed")?;
            assert_translated_pdf(result)?;
        }
        "rotated" => {
            let page = &pages[0];
            if page.get("rotation").and_then(Value::as_i64) != Some(90) {
                return Err("rotated page must report rotation 90".to_owned());
            }
            if page.get("upright_width").and_then(Value::as_f64) != Some(792.0) {
                return Err("rotated page must swap to an upright width of 792".to_owned());
            }
            if page.get("upright_height").and_then(Value::as_f64) != Some(612.0) {
                return Err("rotated page must swap to an upright height of 612".to_owned());
            }
        }
        "cross-page" => {
            if pages.len() != 2 {
                return Err(format!("cross-page fixture must have 2 pages, got {}", pages.len()));
            }
            let segments = result
                .get("segments")
                .and_then(Value::as_array)
                .ok_or_else(|| "render_pages artifact has no segments array".to_owned())?;
            if segments.len() != 1 {
                return Err(format!("cross-page sentence must be one segment, got {}", segments.len()));
            }
            let blocks = segments[0]
                .get("blocks")
                .and_then(Value::as_array)
                .ok_or_else(|| "segment has no blocks array".to_owned())?;
            if blocks.len() != 2 {
                return Err(format!("cross-page segment must have 2 blocks, got {}", blocks.len()));
            }
            let page_set: std::collections::BTreeSet<i64> = blocks
                .iter()
                .filter_map(|block| block.get("page_index").and_then(Value::as_i64))
                .collect();
            if page_set != std::collections::BTreeSet::from([0, 1]) {
                return Err("cross-page blocks must span pages 0 and 1".to_owned());
            }
        }
        other => return Err(format!("unexpected case {other}")),
    }
    Ok(())
}

fn assert_page_class(pages: &[Value], index: usize, expected: &str) -> Result<(), String> {
    let page = pages
        .get(index)
        .ok_or_else(|| format!("page {index} is missing from the result"))?;
    let class = page
        .get("page_class")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("page {index} has no page_class"))?;
    if class != expected {
        return Err(format!("page {index} classified {class:?}, expected {expected:?}"));
    }
    Ok(())
}

fn assert_translated_pdf(result: &Value) -> Result<(), String> {
    let path = result
        .get("translated_pdf")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "render_pages artifact has no translated_pdf".to_owned())?;
    let path = Path::new(path);
    if !path.is_file() || path.metadata().map(|m| m.len()).unwrap_or(0) == 0 {
        return Err(format!("translated PDF was not written at {}", path.display()));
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
