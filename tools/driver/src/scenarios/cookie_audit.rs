// Canary-leak audit for the video cookie reading adapters.
//
// The four terminal paths (success, failure, cancel, crash) are exercised by
// the Python `transly_engine.video.cookies.audit` module against fixture
// browser databases seeded with a unique canary. This scenario is the
// independent host side: it runs that audit, then re-scans the app directory,
// logs, IPC transcript, export directory and evidence report for the canary
// from a second process, and checks the recorded file accesses show no Cookie
// DB or Local State copy was created.
//
// The canary value is read from `--canary-file` and is never written by this
// scenario either.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::scenario_registry::ScenarioDescriptor;

const SCENARIO_ID: &str = "cookie-audit";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: SCENARIO_ID,
        description: "scan app dir/logs/ipc/exports for a cookie canary across the four terminal paths",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    let args = parse_args(arguments)?;
    if args.interactive {
        // The interactive OS-authorization cells (macOS Keychain, Safari Full
        // Disk Access, Windows DPAPI/ABE) are NOT VERIFIED in this PR: they
        // need a real signed app on real macOS/Windows. The host canary audit
        // below still runs and its result is unchanged.
        println!(
            "cookie-audit: interactive OS-authorization cells remain NOT VERIFIED \
             (needs real macOS Keychain / Safari Full Disk Access / Windows)"
        );
    }
    // The Python audit runs with cwd=engine, so resolve user-relative paths to
    // absolute before handing them over.
    let canary_file = absolute_path(&args.canary_file)?;
    let evidence = absolute_path(&args.evidence)?;
    let canary = read_canary(&canary_file)?;
    let canary_bytes = canary.as_bytes();

    let app_root = tempfile::tempdir()
        .map_err(|error| format!("create app root: {error}"))?;
    let browser_home = tempfile::tempdir()
        .map_err(|error| format!("create browser home: {error}"))?;

    let python = resolve_python()?;
    let engine = repo_root().join("engine");
    let status = Command::new(&python)
        .arg("-m")
        .arg("transly_engine.video.cookies.audit")
        .arg("--canary-file")
        .arg(&canary_file)
        .arg("--app-root")
        .arg(app_root.path())
        .arg("--browser-home")
        .arg(browser_home.path())
        .arg("--evidence")
        .arg(&evidence)
        .arg("--label")
        .arg("host")
        .env("PYTHONPATH", &engine)
        .current_dir(&engine)
        .status()
        .map_err(|error| format!("spawn {python}: {error}"))?;
    if !status.success() {
        return Err(format!(
            "Python cookie audit exited with {status}; run it directly for the trace"
        ));
    }

    // Independent re-scan from this second process.
    let app_hits = scan_for_canary(app_root.path(), canary_bytes)?;
    let evidence_hits = scan_for_canary(&evidence, canary_bytes)?;
    if !app_hits.is_empty() || !evidence_hits.is_empty() {
        return Err(format!(
            "canary leaked: app dir hits {app_hits:?}, evidence hits {evidence_hits:?}"
        ));
    }

    verify_evidence(&evidence, canary)?;

    println!("cookie-audit: PASS");
    println!("  canary scanned from {}", canary_file.display());
    println!("  app-root + evidence canary hits: 0");
    println!("  evidence: {}", evidence.join("host.json").display());
    Ok(())
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|error| format!("resolve {}: {error}", path.display()))
}

struct Args {
    canary_file: PathBuf,
    evidence: PathBuf,
    interactive: bool,
}

fn parse_args(arguments: &[String]) -> Result<Args, String> {
    let mut canary_file: Option<PathBuf> = None;
    let mut evidence: Option<PathBuf> = None;
    let mut interactive = false;

    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--canary-file" => {
                set_once(&mut canary_file, value_of(arguments, index)?, "--canary-file")?;
                index += 2;
            }
            "--evidence" => {
                set_once(&mut evidence, value_of(arguments, index)?, "--evidence")?;
                index += 2;
            }
            "--interactive" => {
                interactive = true;
                index += 1;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Args {
        canary_file: canary_file.ok_or("--canary-file <file> is required")?,
        evidence: evidence.ok_or("--evidence <dir> is required")?,
        interactive,
    })
}

fn value_of(arguments: &[String], index: usize) -> Result<PathBuf, String> {
    arguments
        .get(index + 1)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{} requires a value", arguments[index]))
}

fn set_once(
    slot: &mut Option<PathBuf>,
    value: PathBuf,
    flag: &str,
) -> Result<(), String> {
    if slot.replace(value).is_some() {
        Err(format!("{flag} was given twice"))
    } else {
        Ok(())
    }
}

fn read_canary(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|text| text.trim_end().to_owned())
        .map_err(|error| format!("read --canary-file {}: {error}", path.display()))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn resolve_python() -> Result<String, String> {
    if let Ok(command) = env::var("TRANSLY_TEST_PYTHON") {
        if !command.trim().is_empty() {
            return Ok(command);
        }
    }
    let venv = if cfg!(windows) {
        repo_root().join("engine").join(".venv").join("Scripts").join("python.exe")
    } else {
        repo_root().join("engine").join(".venv").join("bin").join("python")
    };
    if venv.is_file() {
        return Ok(venv.to_string_lossy().into_owned());
    }
    Ok(if cfg!(windows) { "python".to_owned() } else { "python3".to_owned() })
}

fn scan_for_canary(root: &Path, canary: &[u8]) -> Result<Vec<PathBuf>, String> {
    let mut hits = Vec::new();
    if !root.exists() {
        return Ok(hits);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|error| format!("read_dir {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if file_contains(&path, canary)? {
                hits.push(path);
            }
        }
    }
    Ok(hits)
}

fn file_contains(path: &Path, needle: &[u8]) -> Result<bool, String> {
    let bytes = fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    Ok(bytes.windows(needle.len()).any(|window| window == needle))
}

fn verify_evidence(evidence_dir: &Path, canary: String) -> Result<(), String> {
    let report_path = evidence_dir.join("host.json");
    let text = fs::read_to_string(&report_path)
        .map_err(|error| format!("read evidence {}: {error}", report_path.display()))?;
    if text.contains(&canary) {
        return Err("canary appeared in the evidence report".to_owned());
    }
    let report: Value = serde_json::from_str(&text)
        .map_err(|error| format!("evidence is not valid JSON: {error}"))?;

    let hits = report["canary_hits"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(usize::MAX);
    if hits != 0 {
        return Err(format!("evidence reports {hits} canary hits"));
    }

    let paths = report["paths"].as_array().ok_or("evidence has no paths")?;
    if paths.len() != 4 {
        return Err(format!("expected 4 terminal paths, got {}", paths.len()));
    }
    if report["paths"][1]["error"] != "VL_COOKIE_SNAPSHOT_BUSY" {
        return Err("failure path did not classify the non-empty WAL".to_owned());
    }

    if report["manifest_before"] != report["manifest_after"] {
        return Err("a file was created or changed in the app directory".to_owned());
    }
    let accesses = report["file_accesses"]
        .as_array()
        .ok_or("evidence has no file accesses")?;
    if accesses.iter().any(|access| access["mode"] != "read") {
        return Err("an adapter opened a file for writing".to_owned());
    }
    Ok(())
}
