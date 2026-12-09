// Real PDF Job stage round trip from `docs/implementation.md` T16.
//
// The scenario starts from the product Job entry: it opens the real `JobHost`
// and creates a `DocumentKind::Pdf` Job through the `create_pdf_job` command,
// so the single Job worker runs `render_pages` — it resolves the granted
// source, materializes the `pdf-<job>.json` manifest through
// `produce_pdf_manifest` and forwards the empty unit through the fixed
// dispatcher to the real Python engine. Nothing here calls the capability
// directly and nothing here writes the product manifest; a missing or duplicate
// route surfaces as a classified Job failure instead of a fabricated success.
// The only synthetic inputs are the translation map (written to the workspace
// fixture file and honoured by the engine only under `--test-fixtures`) and the
// deterministic OCR detector the engine writes itself under the same seam.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_core::{Id, JobState, JobSummary};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::secrets::default_store;
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario pdf --cases <digital,scan,mixed,rotated,cross-page>
           [--python <command>] [--workspace <dir>]

Real PDF render_pages acceptance through the product Job entry. --cases names
which fixtures to exercise. The PDF fixtures live under
engine/tests/pdf/fixtures; the translation map is the only synthetic seam and is
honoured only under the explicit --test-fixtures engine argument. --python
defaults to TRANSLY_TEST_PYTHON or python3.";

const TERMINAL_TIMEOUT: Duration = Duration::from_secs(300);

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "pdf",
        description: "real PDF render_pages through the product Job entry: classification, rotation, cross-page assembly, translated PDF",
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

/// Write the current case's translation map into the workspace fixture file the
/// manifest producer merges. A case without translations writes `null` so the
/// engine skips assembly instead of assembling an empty overlay.
fn write_translations(workspace: &Path, case: &str) -> Result<(), String> {
    let map = translations_for(case);
    let value = if map.is_empty() {
        serde_json::Value::Null
    } else {
        let map: BTreeMap<String, String> = map
            .into_iter()
            .map(|(locator, text)| (locator.to_owned(), text.to_owned()))
            .collect();
        serde_json::to_value(map).map_err(|error| format!("encode translations: {error}"))?
    };
    let path = workspace.join("pdf-translations.json");
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&value)
            .map_err(|error| format!("encode translations {}: {error}", path.display()))?,
    )
    .map_err(|error| format!("write translations {}: {error}", path.display()))
}

/// The engine launch for the PDF Job: the granted workspace and the explicit
/// `--test-fixtures` seam the developer driver alone passes.
fn engine_launch(config: &Config, workspace: &Path) -> Result<EngineLaunch, String> {
    let engine = repo_root().join("engine");
    let entry = engine.join("entry.py");
    if !entry.is_file() {
        return Err(format!("engine entry is missing: {}", entry.display()));
    }
    let fixtures = workspace.join("fixtures");
    std::fs::create_dir_all(&fixtures)
        .map_err(|error| format!("create fixtures dir: {error}"))?;
    Ok(EngineLaunch::new(&config.python)
        .arg(&entry)
        .cwd(engine.clone())
        .env("PYTHONPATH", engine.clone())
        .env("TRANSLY_WORKSPACE", workspace)
        .arg("--test-fixtures")
        .arg(&fixtures)
        .resource(&entry)
        .resource(&fixtures))
}

fn create_pdf_job(host: &JobHost, pdf_path: &Path) -> Result<JobSummary, String> {
    let value = host
        .invoke(
            "create_pdf_job",
            json!({
                "client_request_id": id().as_str(),
                "pdf_path": pdf_path.to_string_lossy(),
                "source_lang": "en",
                "target_lang": "zh-Hans",
                "options": {},
            }),
        )
        .map_err(|error| format!("create_pdf_job failed: {error:?}"))?;
    serde_json::from_value(value)
        .map_err(|error| format!("create_pdf_job: unexpected JobSummary: {error}"))
}

fn get_job(host: &JobHost, job_id: &Id) -> Result<JobSummary, String> {
    let value = host
        .invoke("get_job", json!({ "job_id": job_id.as_str() }))
        .map_err(|error| format!("get_job failed: {error:?}"))?;
    serde_json::from_value(value).map_err(|error| format!("get_job: unexpected JobSummary: {error}"))
}

fn is_terminal(state: JobState) -> bool {
    matches!(
        state,
        JobState::Succeeded | JobState::Failed | JobState::Cancelled
    )
}

fn wait_terminal(host: &JobHost, job_id: &Id) -> Result<JobSummary, String> {
    let deadline = Instant::now() + TERMINAL_TIMEOUT;
    loop {
        let summary = get_job(host, job_id)?;
        if is_terminal(summary.state) {
            return Ok(summary);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "job {} did not reach a terminal state (state {}, stage {})",
                job_id.as_str(),
                summary.state.as_str(),
                summary.stage.as_str()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn require_succeeded(summary: &JobSummary) -> Result<(), String> {
    if summary.state == JobState::Succeeded {
        Ok(())
    } else {
        Err(format!(
            "PDF Job ended {} instead of succeeded: {:?}",
            summary.state.as_str(),
            summary.error
        ))
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read workspace artifact {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("workspace artifact {} is not JSON: {error}", path.display()))
}

fn execute(config: &Config) -> Result<(), String> {
    let root = match &config.workspace {
        Some(path) => path.clone(),
        None => tempfile::tempdir()
            .map_err(|error| format!("create temp workspace: {error}"))?
            .path()
            .to_path_buf(),
    };
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("create --workspace {}: {error}", root.display()))?;
    let root = std::fs::canonicalize(&root)
        .map_err(|error| format!("resolve --workspace: {error}"))?;

    let host = JobHost::open(JobHostConfig {
        data_root: root.clone(),
        engine: engine_launch(config, &root)?,
        provider_profile: None,
        provider_credential: None,
        cloud_enabled: false,
        local_runtime: None,
        dispatcher: None,
        supervisor: None,
        secrets: Arc::from(default_store()),
        capture: Arc::new(transly_capture::FakePlatform::new()),
        workspace: Some(root.clone()),
        worker: true,
        resources: None,
        models_root: None,
        model_installer: None,
    })
    .map_err(|error| format!("open job host: {error:?}"))?;

    for case in &config.cases {
        let pdf_path = fixture_pdf(case)?;
        write_translations(&root, case)?;
        let created = create_pdf_job(&host, &pdf_path)?;
        let summary = wait_terminal(&host, &created.id)?;
        require_succeeded(&summary)?;
        let result = read_json(&root.join(format!("render_pages-{}.json", created.id)))?;
        assert_case(case, &result)?;
    }

    host.shutdown();
    println!("pdf: born-digital, scanned, mixed, rotated and cross-page render_pages verified");
    Ok(())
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
