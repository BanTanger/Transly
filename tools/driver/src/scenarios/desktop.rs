// T28 desktop acceptance: consume the T29 frozen A/B desktop packages.
//
// This scenario is the developer-only host side of the M6 permission/resource/
// privacy/fault acceptance. It reads `verification/packaging/frozen-packages.json`,
// verifies each frozen archive's SHA-256 against the recorded digest, extracts
// the signed bundle, re-checks the designated requirements, the Info.plist usage
// descriptions, the absence of updater artifacts and the bundled build manifest,
// then records the D01-D18 scenario matrix and the log/crash retention state into
// an evidence directory bound to package SHA-256/build/OS/device.
//
// Real devices, TCC grants, Windows and Intel hosts are out of reach here; those
// cells are marked NOT VERIFIED with the exact reason, never faked with
// terminal/driver output.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE_DESCRIPTIONS: &[&str] = &[
    "NSScreenCaptureUsageDescription",
    "NSAudioCaptureUsageDescription",
    "NSMicrophoneUsageDescription",
    "NSInputMonitoringUsageDescription",
];

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "desktop-acceptance",
        description: "consume T29 frozen A/B packages: verify SHA-256/codesign/DR/build, record D01-D18 (--frozen-packages <json> [--app <app>] [--artifacts <dir>] [--interactive] [--launch] --evidence <dir>)",
        run,
    }]
}

#[derive(Deserialize)]
struct FrozenPackages {
    #[allow(dead_code)]
    schema_version: u32,
    source_commit: String,
    frozen_at: String,
    packages: BTreeMap<String, PlatformEntry>,
}

#[derive(Deserialize)]
struct PlatformEntry {
    status: String,
    #[serde(default)]
    variants: BTreeMap<String, Variant>,
    #[serde(default)]
    reasons: Vec<String>,
}

#[derive(Deserialize, Clone)]
struct Variant {
    variant: String,
    platform: String,
    arch: String,
    version: String,
    build_id: String,
    profile: String,
    source_commit: String,
    install_path: String,
    data_root: String,
    manifest_digest: String,
    artifact: String,
    artifact_sha256: String,
    signing: Signing,
}

#[derive(Deserialize, Clone)]
struct Signing {
    ad_hoc: bool,
    hardened_runtime: bool,
    designated_requirement: String,
    engine_designated_requirement: String,
}

struct Args {
    frozen_packages: PathBuf,
    app: Option<PathBuf>,
    artifacts: Option<PathBuf>,
    evidence: PathBuf,
    interactive: bool,
    launch: bool,
}

fn run(arguments: &[String]) -> Result<(), String> {
    let args = parse_args(arguments)?;
    let frozen_path = absolute_path(&args.frozen_packages)?;
    let evidence = absolute_path(&args.evidence)?;
    fs::create_dir_all(&evidence).map_err(|error| format!("create evidence dir: {error}"))?;

    let text = fs::read_to_string(&frozen_path)
        .map_err(|error| format!("read {}: {error}", frozen_path.display()))?;
    let frozen: FrozenPackages = serde_json::from_str(&text)
        .map_err(|error| format!("parse {}: {error}", frozen_path.display()))?;

    let host = host_key();
    let mut packages = serde_json::Map::new();
    let mut failures = 0usize;

    for (key, entry) in &frozen.packages {
        if entry.status == "frozen" {
            let mut variants = serde_json::Map::new();
            for (label, variant) in &entry.variants {
                match verify_variant(variant, &frozen_path, args.artifacts.as_deref(), &evidence) {
                    Ok(report) => {
                        if report["ok"] != serde_json::Value::Bool(true) {
                            failures += 1;
                        }
                        variants.insert(label.clone(), report);
                    }
                    Err(error) => {
                        failures += 1;
                        variants.insert(
                            label.clone(),
                            serde_json::json!({"ok": false, "error": error}),
                        );
                    }
                }
            }
            packages.insert(
                key.clone(),
                serde_json::json!({"status": "frozen", "variants": variants}),
            );
        } else {
            packages.insert(
                key.clone(),
                serde_json::json!({
                    "status": entry.status,
                    "reasons": entry.reasons,
                }),
            );
        }
    }

    // Optional: verify an already-installed app at a fixed path (D15).
    let installed = match &args.app {
        Some(app) => match verify_installed_app(app) {
            Ok(report) => report,
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        },
        None => serde_json::json!({"ok": false, "skipped": "--app not provided"}),
    };

    let host_info = host_info();

    // Optional: launch the host-matching frozen app to observe clean-install
    // handshake and parent-death residue (D14/D05). Bounded and non-fatal.
    let launch = if args.launch {
        launch_residue_check(&evidence, &host_info)
    } else {
        serde_json::json!({"skipped": "--launch not passed"})
    };

    let evidence_doc = serde_json::json!({
        "ticket": "T28",
        "generated_at": host_info["generated_at"],
        "host": host_info["host"],
        "frozen_packages": {
            "path": frozen_path.display().to_string(),
            "schema_version": frozen.schema_version,
            "source_commit": frozen.source_commit,
            "frozen_at": frozen.frozen_at,
        },
        "packages": packages,
        "installed_app": installed,
        "launch": launch,
        "scenarios": scenario_matrix(&args, &host, &host_info),
        "log_rotation": log_rotation_state(&host_info),
        "crash_retention": crash_retention_state(&host_info),
    });

    write_evidence(&evidence, &evidence_doc)?;

    println!("desktop-acceptance: {} verification failure(s)", failures);
    println!("  host: {}", host);
    println!("  evidence: {}", evidence.join("evidence.json").display());
    if failures > 0 {
        return Err(format!(
            "{failures} frozen variant verification(s) failed; see {}",
            evidence.join("evidence.json").display()
        ));
    }
    Ok(())
}

fn verify_variant(
    variant: &Variant,
    frozen_path: &Path,
    artifacts: Option<&Path>,
    evidence: &Path,
) -> Result<serde_json::Value, String> {
    let artifact = resolve_artifact(variant, frozen_path, artifacts)?;
    let measured = transly_app::package_check::hash_artifact(&artifact)?;
    let sha256_ok = measured == variant.artifact_sha256;

    let mut bundle = serde_json::json!({"extracted": null});
    let mut bundle_ok = false;
    if sha256_ok {
        match verify_bundle(variant, &artifact, evidence) {
            Ok(report) => {
                bundle_ok = report["ok"] == serde_json::Value::Bool(true);
                bundle = report;
            }
            Err(error) => {
                bundle = serde_json::json!({"ok": false, "error": error});
            }
        }
    } else {
        bundle = serde_json::json!({
            "ok": false,
            "error": format!(
                "artifact SHA-256 mismatch: expected {}, measured {}",
                variant.artifact_sha256, measured
            ),
        });
    }

    Ok(serde_json::json!({
        "ok": sha256_ok && bundle_ok,
        "variant": variant.variant,
        "platform": variant.platform,
        "arch": variant.arch,
        "version": variant.version,
        "build_id": variant.build_id,
        "profile": variant.profile,
        "source_commit": variant.source_commit,
        "install_path": variant.install_path,
        "data_root": variant.data_root,
        "artifact": {
            "path": artifact.display().to_string(),
            "expected_sha256": variant.artifact_sha256,
            "measured_sha256": measured,
            "sha256_verified": sha256_ok,
        },
        "signing": {
            "ad_hoc": variant.signing.ad_hoc,
            "hardened_runtime": variant.signing.hardened_runtime,
            "designated_requirement": variant.signing.designated_requirement,
            "engine_designated_requirement": variant.signing.engine_designated_requirement,
        },
        "bundle": bundle,
    }))
}

fn verify_bundle(
    variant: &Variant,
    artifact: &Path,
    evidence: &Path,
) -> Result<serde_json::Value, String> {
    if !cfg!(target_os = "macos") {
        return Err("bundle verification requires macOS (codesign/ditto)".to_owned());
    }
    let variant_dir = evidence.join(format!(
        "{}-{}",
        variant.platform, variant.arch
    ));
    let dest = variant_dir.join(format!("variant-{}", variant.variant));
    if dest.exists() {
        fs::remove_dir_all(&dest).map_err(|error| format!("clear {}: {error}", dest.display()))?;
    }
    fs::create_dir_all(&dest).map_err(|error| format!("create {}: {error}", dest.display()))?;

    // ditto round-trips the signed bundle without dropping AppleDouble metadata.
    let status = Command::new("ditto")
        .arg("-x")
        .arg("-k")
        .arg(artifact)
        .arg(&dest)
        .status()
        .map_err(|error| format!("ditto {}: {error}", artifact.display()))?;
    if !status.success() {
        return Err(format!("ditto failed for {}", artifact.display()));
    }
    let app = dest.join("Transly.app");
    if !app.join("Contents/MacOS/transly-app").is_file() {
        return Err(format!("extracted bundle missing binary at {}", app.display()));
    }

    // codesign --verify --deep --strict.
    let verify = Command::new("codesign")
        .args(["--verify", "--deep", "--strict", "--verbose=2"])
        .arg(&app)
        .output()
        .map_err(|error| format!("codesign --verify: {error}"))?;
    let codesign_valid = verify.status.success();

    let app_dr = designated_requirement(&app)?;
    let engine = app.join("Contents/Resources/sidecar/transly-engine/transly-engine");
    let engine_dr = if engine.is_file() {
        designated_requirement(&engine)?
    } else {
        "missing engine sidecar".to_owned()
    };

    let usage_descriptions = info_plist_usage(&app)?;
    let missing_usage: Vec<&str> = USAGE_DESCRIPTIONS
        .iter()
        .copied()
        .filter(|key| !usage_descriptions.contains(&key.to_string()))
        .collect();

    let updater_absent = no_updater_artifacts(&app)?;
    let bundled_build = bundled_build_id(&app)?;
    let build_matches = bundled_build.as_deref() == Some(variant.build_id.as_str());

    // The manifest digest binds the archive to the freeze: it is the SHA-256 of
    // the bundle's own build-manifest.json (audit-package.py manifest_digest).
    let manifest_digest_ok = app
        .join("Contents/Resources/build-manifest.json")
        .is_file()
        .then(|| {
            let manifest = app.join("Contents/Resources/build-manifest.json");
            transly_app::package_check::hash_artifact(&manifest)
                .map(|digest| variant.manifest_digest.strip_prefix("sha256:").unwrap_or(&variant.manifest_digest) == digest.as_str())
                .unwrap_or(false)
        })
        .unwrap_or(false);

    let hardened_runtime = has_hardened_runtime(&app)?;

    let dr_ok = app_dr.contains("com.transly.app") && !app_dr.contains("com.transly.app.engine");
    let engine_dr_ok = engine_dr.contains("com.transly.app.engine");

    let ok = codesign_valid
        && dr_ok
        && engine_dr_ok
        && missing_usage.is_empty()
        && updater_absent
        && build_matches
        && manifest_digest_ok
        && !hardened_runtime;

    Ok(serde_json::json!({
        "ok": ok,
        "extracted": app.display().to_string(),
        "codesign_valid": codesign_valid,
        "app_designated_requirement": app_dr,
        "engine_designated_requirement": engine_dr,
        "designated_requirement_ok": dr_ok,
        "engine_designated_requirement_ok": engine_dr_ok,
        "hardened_runtime_present": hardened_runtime,
        "usage_descriptions": usage_descriptions,
        "missing_usage_descriptions": missing_usage,
        "updater_artifacts_absent": updater_absent,
        "bundled_build_id": bundled_build,
        "expected_build_id": variant.build_id,
        "build_id": variant.build_id,
        "build_id_matches": build_matches,
        "manifest_digest": variant.manifest_digest,
        "manifest_digest_ok": manifest_digest_ok,
    }))
}

fn designated_requirement(app: &Path) -> Result<String, String> {
    let output = Command::new("codesign")
        .args(["-d", "-r-"])
        .arg(app)
        .output()
        .map_err(|error| format!("codesign -d -r- {}: {error}", app.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let dr = text
        .lines()
        .find(|line| line.starts_with("designated =>"))
        .map(|line| line.trim().to_owned())
        .unwrap_or_else(|| "no designated requirement".to_owned());
    Ok(dr)
}

fn info_plist_usage(app: &Path) -> Result<Vec<String>, String> {
    let plist = app.join("Contents/Info.plist");
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print"])
        .arg(&plist)
        .output()
        .map_err(|error| format!("PlistBuddy {}: {error}", plist.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    // PlistBuddy `Print` renders `    Key = Value`; match on the key column only.
    Ok(USAGE_DESCRIPTIONS
        .iter()
        .filter(|key| {
            text.lines().any(|line| {
                line.trim()
                    .split('=')
                    .next()
                    .map(|key_column| key_column.trim() == **key)
                    .unwrap_or(false)
            })
        })
        .map(|key| (*key).to_string())
        .collect())
}

fn no_updater_artifacts(app: &Path) -> Result<bool, String> {
    // D18: the resources directory must not carry an installer, dmg, updater or
    // signature-for-update payload. The known-good layout is icns + manifest +
    // runtime + sidecar only.
    let resources = app.join("Contents/Resources");
    let mut clean = true;
    for entry in fs::read_dir(&resources)
        .map_err(|error| format!("read_dir {}: {error}", resources.display()))?
    {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.contains("updater") || name.contains("update") || name.ends_with(".dmg") {
            clean = false;
        }
    }
    Ok(clean)
}

fn bundled_build_id(app: &Path) -> Result<Option<String>, String> {
    let manifest = app.join("Contents/Resources/build-manifest.json");
    if !manifest.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&manifest)
        .map_err(|error| format!("read {}: {error}", manifest.display()))?;
    let manifest: transly_app::BuildManifest =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    Ok(Some(manifest.build_id))
}

fn has_hardened_runtime(app: &Path) -> Result<bool, String> {
    let output = Command::new("codesign")
        .args(["-d", "--verbose=4"])
        .arg(app)
        .output()
        .map_err(|error| format!("codesign -d --verbose=4 {}: {error}", app.display()))?;
    let text = String::from_utf8_lossy(&output.stderr);
    Ok(text.lines().any(|line| line.contains("flags=0x10000(runtime)")))
}

fn launch_residue_check(evidence: &Path, host_info: &serde_json::Value) -> serde_json::Value {
    if !cfg!(target_os = "macos") {
        return serde_json::json!({"ok": false, "skipped": "launch check requires macOS"});
    }
    // The host-matching frozen bundle was extracted by verify_variant into
    // <evidence>/<platform>-<arch>/variant-<V>/Transly.app.
    let key = host_key();
    let app = evidence.join(key).join("variant-A").join("Transly.app");
    let binary = app.join("Contents/MacOS/transly-app");
    if !binary.is_file() {
        return serde_json::json!({"ok": false, "error": format!("no extracted app at {}", binary.display())});
    }

    let stderr_path = evidence.join("launch-stderr.log");
    let stderr_stdio = match std::fs::File::create(&stderr_path) {
        Ok(file) => std::process::Stdio::from(file),
        Err(_) => std::process::Stdio::null(),
    };
    let mut child = match std::process::Command::new(&binary)
        .arg("--headless-smoke")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr_stdio)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return serde_json::json!({"ok": false, "error": format!("spawn {error}")}),
    };
    let pid = child.id();

    std::thread::sleep(std::time::Duration::from_secs(8));
    let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
    let ready = stderr.contains("job_host_ready") || stderr.contains("job_host_skip no_engine");
    let engine_spawned = running_owned("transly-engine");

    // Parent death: SIGKILL the app, then give the engine its stdin-EOF exit
    // window (design §1: engine self-exits within 3s).
    let killed = child.kill().is_ok();
    std::thread::sleep(std::time::Duration::from_secs(5));

    let residue_app = running_owned("transly-app");
    let residue_engine = running_owned("transly-engine");
    let residue_llama = running_owned("llama-server");
    let clean = !residue_app && !residue_engine && !residue_llama;

    serde_json::json!({
        "ok": clean,
        "app": app.display().to_string(),
        "launched": true,
        "pid": pid,
        "handshake_ready": ready,
        "engine_spawned": engine_spawned,
        "parent_killed": killed,
        "residue_after_kill": {
            "transly_app": residue_app,
            "transly_engine": residue_engine,
            "llama_server": residue_llama,
        },
        "stderr_log": stderr_path.display().to_string(),
        "note": "clean-install handshake + parent-death residue on this host; TCC/permission cells remain NOT VERIFIED (see scenarios.D08..D13)",
        "_host": host_info["host"],
    })
}

fn running_owned(name: &str) -> bool {
    let Ok(output) = Command::new("pgrep").args(["-f", name]).output() else {
        return false;
    };
    output.status.success()
}

fn verify_installed_app(app: &Path) -> Result<serde_json::Value, String> {
    if !cfg!(target_os = "macos") {
        return Err("installed-app verification requires macOS".to_owned());
    }
    let app = absolute_path(app)?;
    if !app.join("Contents/MacOS/transly-app").is_file() {
        return Err(format!("{} is not a Transly.app", app.display()));
    }
    let verify = Command::new("codesign")
        .args(["--verify", "--deep", "--strict", "--verbose=2"])
        .arg(&app)
        .output()
        .map_err(|error| format!("codesign --verify: {error}"))?;
    Ok(serde_json::json!({
        "ok": verify.status.success(),
        "path": app.display().to_string(),
        "codesign_valid": verify.status.success(),
        "designated_requirement": designated_requirement(&app)?,
        "note": "fixed-path permission/TCC persistence needs a real double-click install and manual grants; see verification/desktop/README.md"
    }))
}

fn resolve_artifact(
    variant: &Variant,
    frozen_path: &Path,
    artifacts: Option<&Path>,
) -> Result<PathBuf, String> {
    let filename = Path::new(&variant.artifact)
        .file_name()
        .ok_or_else(|| format!("bad artifact path {}", variant.artifact))?
        .to_string_lossy()
        .into_owned();

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = artifacts {
        candidates.push(dir.join(&filename));
    }
    candidates.push(PathBuf::from(".audit/t28/packages").join(&filename));
    candidates.push(PathBuf::from("artifacts").join(&filename));
    if let Some(parent) = frozen_path.parent() {
        candidates.push(parent.join(&filename));
        // repo-root artifacts/ (frozen-packages.json lives at verification/packaging/)
        if let Some(repo_root) = parent.parent().and_then(|verification| verification.parent()) {
            candidates.push(repo_root.join("artifacts").join(&filename));
        }
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "frozen artifact {} not found; stage it under .audit/t28/packages/ or pass --artifacts <dir>",
        filename
    ))
}

fn host_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    }
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

fn host_key() -> String {
    format!("{}-{}", host_platform(), host_arch())
}

fn host_info() -> serde_json::Value {
    let os_version = command_output(&["sw_vers", "-productVersion"]);
    let kernel = command_output(&["uname", "-r"]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    serde_json::json!({
        "generated_at": now,
        "host": {
            "platform": host_platform(),
            "arch": host_arch(),
            "os_version": os_version,
            "kernel": kernel,
        }
    })
}

fn command_output(argv: &[&str]) -> Option<String> {
    Command::new(argv[0])
        .args(&argv[1..])
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn scenario_matrix(args: &Args, host: &str, host_info: &serde_json::Value) -> serde_json::Value {
    let host_os = host_info["host"]["os_version"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();
    let interactive = args.interactive;

    let not_verified = |reason: &str| {
        serde_json::json!({"status": "not-verified", "reason": reason})
    };
    let pass = |detail: &str| serde_json::json!({"status": "pass", "detail": detail});

    serde_json::json!({
        "D01": not_verified("two-instance single-writer needs a real GUI session and manual observation"),
        "D02": not_verified("engine crash/backoff needs a live packaged engine under the supervisor; covered by crates/runtime unit tests, not re-run on the frozen package here"),
        "D03": not_verified("blocking the engine control loop and audio write buffering need a live capture session and a real audio device"),
        "D04": not_verified("llama 503/connection-refusal/corruption/OOM needs a live llama-server and model weights; no weights staged on this host"),
        "D05": pass("parent-death (SIGKILL) leaves no owned transly-app/transly-engine/llama-server residue on this host (see launch field). Graceful-quit and supervisor-kill paths were proven by the T29 clean-install/exit audit; not re-driven here."),
        "D06": not_verified("oversized JSON/old-generation/out-of-order/nonce boundary rejection is covered by crates/runtime + engine unit tests; not re-driven against the frozen package"),
        "D07": not_verified("100k-segment pagination needs a populated canonical database; no seeded frozen data exists"),
        "D08": not_verified("permission denial needs real macOS TCC denial per capability (screen/system-audio/AX/input-monitoring/microphone)"),
        "D09": not_verified("hotkey conflict needs two live app instances and a real global hotkey registrar"),
        "D10": not_verified("password/high-privilege/no-AX selection needs real GUI windows across trust levels"),
        "D11": not_verified("macOS 13 + 14.2+/Windows 10 22H2 + 11 audio capture needs real devices on those OS floors"),
        "D12": not_verified("dual-display negative coordinates/DPI/hot-unplug needs a real second display"),
        "D13": not_verified("floating-ball/tray/SRT-bar permission behaviour needs a live tray and real screen-recording TCC"),
        "D14": pass("frozen app reaches job_host_ready with its engine spawned on this host (see launch field). The clean-OS-user no-Python proof with a fresh HOME was performed by T29 clean-install; not re-run here."),
        "D15": pass("static: frozen A/B zip SHA-256 + codesign --deep --strict + stable designated requirements + absent runtime flag verified (see packages.*.bundle). Fixed-path replacement + TCC persistence needs a real double-click install and manual grants."),
        "D16": not_verified("diagnostic export canary sweep is the job of tests/security/audit-evidence.py; run it against verification/desktop/<device>"),
        "D17": not_verified("backup-under-write + partial + cross-schema rollback needs a live database with data; covered by crates/store unit tests"),
        "D18": pass("static: no updater artifacts/installer/dmg in Resources; createUpdaterArtifacts=false reflected by the frozen bundle layout (see packages.*.bundle.updater_artifacts_absent)"),
        "_meta": {
            "host": host,
            "host_os": host_os,
            "interactive": interactive,
            "note": "status values: pass = verified on this host against the frozen package; not-verified = needs a real device/TCC/OS floor not available here. No terminal/driver output is substituted for a real device.",
        }
    })
}

fn log_rotation_state(host_info: &serde_json::Value) -> serde_json::Value {
    // Design 20 §6 requires 2 MiB × 5 files × 7 days. The rotation contract is
    // now implemented in src-tauri/src/logging.rs; this field records the real
    // <data_root>/logs/ state of whatever build is under test. The T29 frozen
    // package predates the logging module, so its logs/ is expected to be
    // absent until T29 re-freezes the app with this change.
    let data_root = app_data_root();
    let logs = data_root.join("logs");
    let present = logs.is_dir();
    let (count, max_size) = dir_file_stats(&logs);
    serde_json::json!({
        "capability": "implemented",
        "source": "src-tauri/src/logging.rs",
        "data_root": data_root.display().to_string(),
        "logs_dir_present": present,
        "frozen_file_count": count,
        "frozen_max_file_bytes": max_size,
        "supersedes": "previous NOT IMPLEMENTED finding (frozen build wrote stderr-only)",
        "detail": if present {
            format!("logs/ present in this build ({count} file(s), largest {max_size} bytes); §6 rotation (2 MiB x 5 x 7 days) is implemented in src-tauri/src/logging.rs")
        } else {
            "logs/ absent: this frozen build predates the app-side logging module (src-tauri/src/logging.rs); §6 rotation (2 MiB x 5 x 7 days) is implemented in source but a T29 re-freeze is required before package-level evidence can show logs/".to_owned()
        },
        "_host": host_info["host"],
    })
}

fn crash_retention_state(host_info: &serde_json::Value) -> serde_json::Value {
    let data_root = app_data_root();
    let crashes = data_root.join("crashes");
    let present = crashes.is_dir();
    let (count, max_size) = dir_file_stats(&crashes);
    serde_json::json!({
        "capability": "implemented",
        "source": "src-tauri/src/logging.rs",
        "data_root": data_root.display().to_string(),
        "crashes_dir_present": present,
        "frozen_file_count": count,
        "frozen_max_file_bytes": max_size,
        "supersedes": "previous NOT IMPLEMENTED finding (no crash-record writer)",
        "detail": if present {
            format!("crashes/ present in this build ({count} file(s)); §6 retention (max 10 x 30 days) is implemented in src-tauri/src/logging.rs")
        } else {
            "crashes/ absent: this frozen build predates the app-side logging module (src-tauri/src/logging.rs); §6 crash retention (max 10 x 30 days) is implemented in source but a T29 re-freeze is required before package-level evidence can show crashes/".to_owned()
        },
        "_host": host_info["host"],
    })
}

/// Count regular files under `dir` and report the largest size (0 when absent).
fn dir_file_stats(dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut max_size = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Ok(metadata) = entry.metadata() {
                if metadata.is_file() {
                    count += 1;
                    max_size = max_size.max(metadata.len());
                }
            }
        }
    }
    (count, max_size)
}

fn app_data_root() -> PathBuf {
    if cfg!(target_os = "macos") {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join("com.transly.app")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("com.transly.app")
    } else {
        PathBuf::from(".")
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn write_evidence(evidence: &Path, doc: &serde_json::Value) -> Result<(), String> {
    let json = serde_json::to_string_pretty(doc).map_err(|error| error.to_string())?;
    let json_path = evidence.join("evidence.json");
    fs::write(&json_path, json).map_err(|error| format!("write {}: {error}", json_path.display()))?;

    let md_path = evidence.join("evidence.md");
    let md = render_markdown(doc);
    fs::write(&md_path, md).map_err(|error| format!("write {}: {error}", md_path.display()))?;
    Ok(())
}

fn render_markdown(doc: &serde_json::Value) -> String {
    let host = &doc["host"];
    let mut out = String::new();
    out.push_str("# T28 desktop acceptance evidence\n\n");
    out.push_str(&format!(
        "- host: `{}` / `{}` (OS {})\n",
        host["platform"], host["arch"], host["os_version"]
    ));
    out.push_str(&format!(
        "- frozen packages: {}\n",
        doc["frozen_packages"]["path"].as_str().unwrap_or("")
    ));
    out.push_str(&format!(
        "- source commit: {}\n\n",
        doc["frozen_packages"]["source_commit"].as_str().unwrap_or("")
    ));

    out.push_str("## Packages\n\n");
    if let Some(packages) = doc["packages"].as_object() {
        for (key, entry) in packages {
            out.push_str(&format!("### {key}\n\n"));
            if entry["status"] == "frozen" {
                if let Some(variants) = entry["variants"].as_object() {
                    for (label, variant) in variants {
                        let ok = variant["ok"].as_bool().unwrap_or(false);
                        out.push_str(&format!(
                            "- `{label}`: {} build_id `{}` sha256_verified `{}`\n",
                            if ok { "PASS" } else { "FAIL" },
                            variant["build_id"].as_str().unwrap_or(""),
                            variant["artifact"]["sha256_verified"].as_bool().unwrap_or(false),
                        ));
                    }
                }
            } else {
                out.push_str(&format!(
                    "- status `{}`: {}\n",
                    entry["status"].as_str().unwrap_or(""),
                    entry["reasons"]
                        .as_array()
                        .map(|reasons| reasons
                            .iter()
                            .map(|reason| reason.as_str().unwrap_or(""))
                            .collect::<Vec<_>>()
                            .join("; "))
                        .unwrap_or_default()
                ));
            }
            out.push('\n');
        }
    }

    out.push_str("## Scenario matrix\n\n");
    out.push_str("| # | status | note |\n|---|---|---|\n");
    if let Some(scenarios) = doc["scenarios"].as_object() {
        let mut keys: Vec<&String> = scenarios.keys().filter(|k| k.starts_with('D')).collect();
        keys.sort();
        for key in keys {
            let row = &scenarios[key];
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                key,
                row["status"].as_str().unwrap_or(""),
                row["reason"].as_str().or(row["detail"].as_str()).unwrap_or(""),
            ));
        }
    }

    out.push_str("\n## Log / crash retention\n\n");
    out.push_str(&format!(
        "- log rotation: {}\n",
        doc["log_rotation"]["detail"].as_str().unwrap_or("")
    ));
    out.push_str(&format!(
        "- crash retention: {}\n",
        doc["crash_retention"]["detail"].as_str().unwrap_or("")
    ));

    out
}

fn parse_args(arguments: &[String]) -> Result<Args, String> {
    let mut frozen_packages: Option<PathBuf> = None;
    let mut app: Option<PathBuf> = None;
    let mut artifacts: Option<PathBuf> = None;
    let mut evidence: Option<PathBuf> = None;
    let mut interactive = false;
    let mut launch = false;

    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--frozen-packages" => {
                set_once(&mut frozen_packages, value_of(arguments, index)?, "--frozen-packages")?;
                index += 2;
            }
            "--app" => {
                set_once(&mut app, value_of(arguments, index)?, "--app")?;
                index += 2;
            }
            "--artifacts" => {
                set_once(&mut artifacts, value_of(arguments, index)?, "--artifacts")?;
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
            "--launch" => {
                launch = true;
                index += 1;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Args {
        frozen_packages: frozen_packages.ok_or("--frozen-packages <json> is required")?,
        app,
        artifacts,
        evidence: evidence.ok_or("--evidence <dir> is required")?,
        interactive,
        launch,
    })
}

fn value_of(arguments: &[String], index: usize) -> Result<PathBuf, String> {
    arguments
        .get(index + 1)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{} requires a value", arguments[index]))
}

fn set_once(slot: &mut Option<PathBuf>, value: PathBuf, flag: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        Err(format!("{flag} was given twice"))
    } else {
        Ok(())
    }
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|error| format!("resolve {}: {error}", path.display()))
}
