// T34: concurrent LLM + GPU ASR + LaMa under one GPU lease.
//
// `docs/implementation.md` T34. Drives the shared, unchanged scheduler lease
// contract (`crates/runtime/src/scheduler`) with the three GPU-heavy capability
// requests — the Qwen3 translate model, the whisper.cpp GPU ASR platform variant
// and LaMa inpaint — and records real device/lease/process evidence.
//
// This host has a real Metal GPU (Apple Silicon) and the `llama-server` and
// `whisper-cli` binaries; only the Qwen3/Whisper/LaMa weights are absent. This
// scenario never downloads weights and never stands CPU ASR in for GPU
// contention. With the weights absent each capability is classified
// `NOT VERIFIED` and no runtime process is spawned. When the weights are
// verified present (exact size + sha256 against the catalog entrypoint), the
// LLM and GPU ASR runtime processes (llama-server / whisper-cli) are actually
// spawned under the single lease, their PID/start/stop is recorded, and the
// lease is handed off only after the previous child is confirmed stopped. LaMa
// is never spawned as a process: the product LaMa is an in-process Python
// `onnxruntime.InferenceSession(providers=["CPUExecutionProvider"])`
// (engine/transly_engine/image/lama.py), so GPU LaMa is not delivered and is
// classified NOT VERIFIED instead of claimed as a GPU contender.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use transly_core::{Digest, Id, ProviderProfile};
use transly_runtime::catalog::{Backend, Catalog, FileMember, Manifest};
use transly_runtime::hardware::{
    probe_system, HardwareSnapshot, LlamaBinary, ProbeResult, SystemProcessRunner,
};
use transly_runtime::llm::{ensure_route, LlmError, ProviderGate};
use transly_runtime::scheduler::{
    CancelOutcome, LeaseState, ManualClock, OomDecision, OomStep, OomTracker, Priority,
    QueueRequest, Resource, RuntimeScheduler, SchedulerError, SchedulerEvent, SubmitOutcome,
};

use crate::scenario_registry::ScenarioDescriptor;

/// The three GPU-heavy capabilities, by published catalog id.
const LLM_MANIFEST: &str = "qwen3-8b-q4_k_m";
const GPU_ASR_MANIFEST: &str = "whisper-turbo-ggml";
const LAMA_MANIFEST: &str = "lama-onnx";
/// CPU SenseVoice. It must never stand in for the GPU ASR platform variant.
const CPU_ASR_MANIFEST: &str = "sensevoice-small-int8";

/// Stable per-capability asset ids. The catalog id is a name, not a canonical
/// [`Id`], so the scenario maps each capability to a fixed UUIDv7 that stands in
/// for the installed Asset the product would assign. Every request's
/// `model_asset_id` is therefore deterministic and per-capability, so the
/// lease/queue assertions name the capability that holds or waits for a slot
/// instead of matching random ids.
const LLM_ASSET_ID: &str = "019ba100-0000-7000-8000-0000000000a1";
const GPU_ASR_ASSET_ID: &str = "019ba100-0000-7000-8000-0000000000a2";
const LAMA_ASSET_ID: &str = "019ba100-0000-7000-8000-0000000000a3";
const CPU_ASR_ASSET_ID: &str = "019ba100-0000-7000-8000-0000000000a4";

/// Default runtime binary per GPU process capability, matching the catalog
/// `runtime` kind (llama.cpp -> llama-server, whisper.cpp -> whisper-cli).
/// LaMa is deliberately absent: the product LaMa is an in-process Python CPU
/// `onnxruntime` session, never a standalone binary to spawn.
const LLM_BINARY: &str = "llama-server";
const GPU_ASR_BINARY: &str = "whisper-cli";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "gpu-contention",
        description: "concurrent LLM + GPU ASR + LaMa under one GPU lease; missing weights classified NOT VERIFIED",
        run,
    }]
}

struct Spec {
    model_assets: Option<PathBuf>,
    llama_binary: Option<String>,
    asr_binary: Option<String>,
    evidence: PathBuf,
    faults: bool,
}

fn id() -> Id {
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("UUIDv7")
}

/// Map a published capability id to its stable, per-capability asset id.
fn capability_asset_id(manifest_id: &str) -> Id {
    let raw = match manifest_id {
        LLM_MANIFEST => LLM_ASSET_ID,
        GPU_ASR_MANIFEST => GPU_ASR_ASSET_ID,
        LAMA_MANIFEST => LAMA_ASSET_ID,
        CPU_ASR_MANIFEST => CPU_ASR_ASSET_ID,
        other => panic!("unknown capability manifest id: {other}"),
    };
    Id::try_from(raw.to_string()).expect("static capability asset id is a UUIDv7")
}

fn run(args: &[String]) -> Result<(), String> {
    let spec = parse(args)?;

    let catalog = Catalog::embedded().map_err(|error| error.to_string())?;
    let llm = catalog.require(LLM_MANIFEST).map_err(|error| error.to_string())?;
    let gpu_asr = catalog.require(GPU_ASR_MANIFEST).map_err(|error| error.to_string())?;
    let lama = catalog.require(LAMA_MANIFEST).map_err(|error| error.to_string())?;
    let cpu_asr = catalog.require(CPU_ASR_MANIFEST).map_err(|error| error.to_string())?;

    let mut assertions: BTreeMap<String, String> = BTreeMap::new();

    // The GPU ASR platform variant must carry GPU backends; the CPU SenseVoice
    // variant must not. A mismatch means the catalog can no longer express the
    // "GPU ASR 与 LLM 互斥" contract, so this scenario refuses rather than guess.
    if gpu_backends(gpu_asr).is_empty() {
        return Err(format!("{GPU_ASR_MANIFEST} advertises no GPU backend; catalog inconsistent"));
    }
    if !gpu_backends(cpu_asr).is_empty() {
        return Err(format!(
            "{CPU_ASR_MANIFEST} advertises a GPU backend; CPU ASR must never stand in for GPU contention"
        ));
    }
    assertions.insert(
        "cpu_asr_not_a_gpu_standin".into(),
        "GPU ASR variant advertises GPU backends; CPU SenseVoice advertises none".into(),
    );

    // Probe the configured llama-server binary and host. A missing binary or
    // driver is a classified probe failure, never a fabricated device.
    let binary_path = spec.llama_binary.as_deref().unwrap_or(LLM_BINARY);
    let binary = LlamaBinary::new(binary_path);
    let snapshot = probe_system(&binary, &SystemProcessRunner, llm.runtime_build.clone());

    let gpu_available = snapshot.gpu_effective_budget() > 0
        && snapshot
            .devices
            .iter()
            .any(|device| device.backend.is_gpu() && device.probe_result == ProbeResult::Available);
    let measured_backends = measured_gpu_backends(&snapshot);
    let assets = resolve_assets(
        spec.model_assets.as_deref(),
        &[(LLM_MANIFEST, llm), (GPU_ASR_MANIFEST, gpu_asr), (LAMA_MANIFEST, lama)],
    );

    let capabilities = classify([llm, gpu_asr, lama], gpu_available, &measured_backends, &assets);

    // The lease, queue and fault contracts run on the shared scheduler unchanged.
    let lease_assertions = run_lease_contract()?;
    assertions.extend(lease_assertions);

    // The real cross-capability path: spawn and stop actual runtimes only when
    // the weights are verified present. Otherwise the capabilities stay at
    // NOT VERIFIED and nothing is fabricated.
    let concurrency = drive_concurrency(&SystemRuntimeSpawner, &resolve_binaries(&spec), &assets)?;

    // The OOM contract re-reads the budget from a fresh probe after release,
    // never from the same immutable snapshot twice.
    let budget_before = snapshot.gpu_effective_budget();
    let oom_runtime_build = llm.runtime_build.clone();
    let (oom_record, oom_assertions) = run_oom_contract(&assets, budget_before, || {
        probe_system(&binary, &SystemProcessRunner, oom_runtime_build.clone()).gpu_effective_budget()
    })?;
    assertions.extend(oom_assertions);

    let (cloud_record, cloud_assertions) = if spec.faults {
        run_no_cloud_contract()?
    } else {
        (Value::Null, BTreeMap::new())
    };
    assertions.extend(cloud_assertions);

    let evidence = build_evidence(&snapshot, &capabilities, &concurrency, &oom_record, &cloud_record, &assertions);
    write_evidence(&spec.evidence, &evidence)?;

    print_summary(&snapshot, &capabilities, &assertions, &concurrency);
    Ok(())
}

fn parse(args: &[String]) -> Result<Spec, String> {
    let mut spec = Spec {
        model_assets: None,
        llama_binary: None,
        asr_binary: None,
        evidence: PathBuf::new(),
        faults: false,
    };
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--model-assets" => {
                spec.model_assets = Some(PathBuf::from(arguments.next().ok_or("missing --model-assets dir")?));
            }
            "--llama-binary" => {
                spec.llama_binary = Some(arguments.next().ok_or("missing --llama-binary path")?.clone());
            }
            "--asr-binary" => {
                spec.asr_binary = Some(arguments.next().ok_or("missing --asr-binary path")?.clone());
            }
            "--evidence" => {
                spec.evidence = PathBuf::from(arguments.next().ok_or("missing --evidence dir")?);
            }
            "--faults" if arguments.next().map(String::as_str) == Some("all") => {
                spec.faults = true;
            }
            _ => return Err(format!("unknown or invalid gpu-contention argument {argument}")),
        }
    }
    if spec.evidence.as_os_str().is_empty() {
        return Err("--evidence <dir> is required; nothing is recorded without it".into());
    }
    Ok(spec)
}

fn gpu_backends(manifest: &Manifest) -> Vec<String> {
    let mut backends: Vec<String> = manifest
        .minimum_hardware
        .iter()
        .filter(|requirement| matches!(requirement.backend, Backend::Metal | Backend::Cuda | Backend::Vulkan | Backend::Rocm))
        .map(|requirement| backend_str(requirement.backend).to_owned())
        .collect();
    backends.sort();
    backends.dedup();
    backends
}

fn backend_str(backend: Backend) -> &'static str {
    match backend {
        Backend::Metal => "metal",
        Backend::Cuda => "cuda",
        Backend::Vulkan => "vulkan",
        Backend::Rocm => "rocm",
        Backend::Cpu => "cpu",
    }
}

/// GPU backends actually reported by a probe that succeeded.
fn measured_gpu_backends(snapshot: &HardwareSnapshot) -> Vec<String> {
    let mut backends: Vec<String> = snapshot
        .devices
        .iter()
        .filter(|device| device.backend.is_gpu() && device.probe_result == ProbeResult::Available)
        .map(|device| device.backend.as_str().to_owned())
        .collect();
    backends.sort();
    backends.dedup();
    backends
}

// ---------------------------------------------------------------------------
// Asset resolution
// ---------------------------------------------------------------------------

/// How an entrypoint file in `--model-assets` compares to its catalog member.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AssetState {
    /// Present with the exact size and sha256 the catalog publishes.
    Verified { path: PathBuf, size_bytes: u64, sha256: Digest },
    /// No file matching the entrypoint basename was found.
    Absent,
    /// A matching file exists but is empty (0 bytes).
    Empty { path: PathBuf },
    /// A matching file exists but its size or digest differs from the catalog.
    Tampered { path: PathBuf, expected_size: u64, actual_size: u64 },
}

/// Resolve each capability's entrypoint against `--model-assets`. Presence alone
/// is not enough: the file must match the catalog member's exact size and
/// sha256. Empty or tampered files are rejected so a zero-byte placeholder can
/// never flip a capability to a fabricated "ready".
fn resolve_assets(
    dir: Option<&Path>,
    manifests: &[(&'static str, &Manifest)],
) -> BTreeMap<String, AssetState> {
    let mut files = Vec::new();
    if let Some(dir) = dir {
        collect_files(dir, &mut files);
    }
    let mut resolved = BTreeMap::new();
    for (key, manifest) in manifests {
        let state = match manifest.entrypoint_file() {
            None => AssetState::Absent,
            Some(member) => {
                let entrypoint = manifest.entrypoint.as_str();
                match files
                    .iter()
                    .find(|file| file.file_name().map(|name| name == entrypoint).unwrap_or(false))
                {
                    None => AssetState::Absent,
                    Some(path) => file_asset_state(path, member),
                }
            }
        };
        resolved.insert((*key).to_string(), state);
    }
    resolved
}

fn file_asset_state(path: &Path, member: &FileMember) -> AssetState {
    let actual_size = std::fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0);
    if actual_size == 0 {
        return AssetState::Empty { path: path.to_path_buf() };
    }
    if actual_size != member.size_bytes {
        return AssetState::Tampered {
            path: path.to_path_buf(),
            expected_size: member.size_bytes,
            actual_size,
        };
    }
    match sha256_of_file(path) {
        Ok((size, digest)) if size == member.size_bytes && digest == member.sha256 => AssetState::Verified {
            path: path.to_path_buf(),
            size_bytes: size,
            sha256: digest,
        },
        _ => AssetState::Tampered {
            path: path.to_path_buf(),
            expected_size: member.size_bytes,
            actual_size,
        },
    }
}

fn sha256_of_file(path: &Path) -> Result<(u64, Digest), String> {
    let mut file = std::fs::File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        hasher.update(&buffer[..read]);
    }
    let hex: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    let digest = Digest::of_hex(&hex).map_err(|error| error.to_string())?;
    Ok((total, digest))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_files(&path, out);
            } else {
                out.push(path);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Capability classification
// ---------------------------------------------------------------------------

struct CapabilityClass {
    manifest_id: String,
    role: String,
    runtime: String,
    runtime_build: String,
    gpu_backends: Vec<String>,
    asset_state: String,
    asset_size_bytes: Option<u64>,
    asset_sha256: Option<String>,
    expected_sha256: String,
    backend_available: bool,
    verdict: &'static str,
    reason: Option<String>,
}

fn classify(
    manifests: [&Manifest; 3],
    gpu_available: bool,
    measured_backends: &[String],
    assets: &BTreeMap<String, AssetState>,
) -> Vec<CapabilityClass> {
    manifests
        .into_iter()
        .map(|manifest| {
            let backends = gpu_backends(manifest);
            let backend_available = gpu_available
                && measured_backends.iter().any(|measured| backends.contains(measured));
            let asset = assets.get(&manifest.id);
            let (asset_state, asset_size_bytes, asset_sha256) = match asset {
                Some(AssetState::Verified { size_bytes, sha256, .. }) => {
                    ("verified", Some(*size_bytes), Some(sha256.to_string()))
                }
                Some(AssetState::Empty { .. }) => ("empty", Some(0), None),
                Some(AssetState::Tampered { actual_size, .. }) => ("tampered", Some(*actual_size), None),
                _ => ("absent", None, None),
            };
            // LaMa is CPU-only in the product (in-process Python onnxruntime
            // with CPUExecutionProvider). It never contends for the GPU lease,
            // so it is always classified NOT VERIFIED as a GPU capability,
            // regardless of the catalog's advertised backends or weight state.
            let (verdict, reason) = if manifest.id == LAMA_MANIFEST {
                (
                    "NOT VERIFIED",
                    Some("product LaMa is in-process CPU onnxruntime; GPU LaMa not delivered".into()),
                )
            } else if !gpu_available {
                ("NOT VERIFIED", Some("no GPU device reported by the runtime probe".into()))
            } else if !backend_available {
                ("NOT VERIFIED", Some(format!("no matching GPU backend among {:?}", backends)))
            } else {
                match asset {
                    Some(AssetState::Verified { .. }) => ("candidate", None),
                    Some(AssetState::Empty { .. }) => {
                        ("NOT VERIFIED", Some(format!("empty {} weights", manifest.id)))
                    }
                    Some(AssetState::Tampered { .. }) => {
                        ("NOT VERIFIED", Some(format!("{} weights size/hash mismatch", manifest.id)))
                    }
                    _ => ("NOT VERIFIED", Some(format!("no {} weights", manifest.id))),
                }
            };
            CapabilityClass {
                manifest_id: manifest.id.clone(),
                role: manifest.role.as_str().to_owned(),
                runtime: manifest.runtime.as_str().to_owned(),
                runtime_build: manifest.runtime_build.clone(),
                gpu_backends: backends,
                asset_state: asset_state.to_owned(),
                asset_size_bytes,
                asset_sha256,
                expected_sha256: manifest
                    .entrypoint_file()
                    .map(|member| member.sha256.to_string())
                    .unwrap_or_default(),
                backend_available,
                verdict,
                reason,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Runtime process (real path)
// ---------------------------------------------------------------------------

fn resolve_binaries(spec: &Spec) -> BTreeMap<String, PathBuf> {
    BTreeMap::from([
        (LLM_MANIFEST.to_string(), PathBuf::from(spec.llama_binary.as_deref().unwrap_or(LLM_BINARY))),
        (GPU_ASR_MANIFEST.to_string(), PathBuf::from(spec.asr_binary.as_deref().unwrap_or(GPU_ASR_BINARY))),
    ])
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

/// A spawned runtime child, abstracted so tests can inject a fake and observe
/// the spawn/stop/handoff ordering without real binaries or weights.
trait RuntimeChild {
    fn pid(&self) -> u32;
    /// Terminate and wait for exit; returns (stopped_at_ms, exit_code). On `Ok`
    /// the child is confirmed gone, so the caller may honestly confirm the
    /// scheduler stop.
    fn stop(&mut self) -> Result<(u128, Option<i32>), String>;
}

/// Spawns a runtime child for one capability. Production uses
/// [`SystemRuntimeSpawner`]; tests inject a fake to record the ordering.
trait RuntimeSpawner {
    fn spawn(&self, binary: &Path, model: &Path) -> Result<Box<dyn RuntimeChild>, String>;
}

/// Production spawner: a real OS child (kill + wait on stop).
struct SystemRuntimeSpawner;

impl RuntimeSpawner for SystemRuntimeSpawner {
    fn spawn(&self, binary: &Path, model: &Path) -> Result<Box<dyn RuntimeChild>, String> {
        RuntimeProcess::spawn(binary, model).map(|process| Box::new(process) as Box<dyn RuntimeChild>)
    }
}

/// A spawned GPU runtime child with its observed lifecycle.
struct RuntimeProcess {
    pid: u32,
    child: Child,
}

impl RuntimeProcess {
    fn spawn(binary: &Path, model: &Path) -> Result<Self, String> {
        let child = Command::new(binary)
            .arg("-m")
            .arg(model)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("spawn {} -m {}: {error}", binary.display(), model.display()))?;
        let pid = child.id();
        Ok(Self { pid, child })
    }
}

impl RuntimeChild for RuntimeProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn stop(&mut self) -> Result<(u128, Option<i32>), String> {
        self.child
            .kill()
            .map_err(|error| format!("kill pid {}: {error}", self.pid))?;
        let status = self
            .child
            .wait()
            .map_err(|error| format!("wait pid {}: {error}", self.pid))?;
        Ok((unix_ms(), status.code()))
    }
}

/// The real cross-capability path. When the LLM and GPU ASR weights are
/// verified present, spawn each runtime under the single GPU lease, record
/// PID/start/stop, and hand off only after the previous child is confirmed
/// stopped. LaMa is CPU-only in the product and is recorded as such, never
/// spawned. Otherwise no process is spawned and the run stays at the
/// NOT VERIFIED classification.
fn drive_concurrency(
    spawner: &dyn RuntimeSpawner,
    binaries: &BTreeMap<String, PathBuf>,
    assets: &BTreeMap<String, AssetState>,
) -> Result<Value, String> {
    let caps: Vec<(&'static str, Id)> = vec![
        (LLM_MANIFEST, capability_asset_id(LLM_MANIFEST)),
        (GPU_ASR_MANIFEST, capability_asset_id(GPU_ASR_MANIFEST)),
    ];
    let all_verified = caps
        .iter()
        .all(|(manifest_id, _)| matches!(assets.get(*manifest_id), Some(AssetState::Verified { .. })));
    let lama = json!({
        "gpu_process": false,
        "reason": "product LaMa is in-process CPU onnxruntime; GPU LaMa not delivered",
    });
    if !all_verified {
        return Ok(json!({
            "run": false,
            "reason": "weights not verified present; no runtime process spawned",
            "lama": lama,
            "records": [],
        }));
    }

    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);

    // Submit both GPU capabilities concurrently; the scheduler grants a single
    // GPU lease and queues the other in submission order.
    for (_, asset) in &caps {
        match scheduler.submit(gpu_request(Priority::Interactive, asset.clone())).map_err(|error| error.to_string())? {
            SubmitOutcome::Granted { .. } | SubmitOutcome::Queued { .. } => {}
            other => return Err(format!("unexpected submit outcome {other:?}")),
        }
    }

    let mut records = Vec::new();
    for (manifest_id, asset) in &caps {
        let lease_id = {
            let lease = scheduler.active_lease(Resource::Gpu).ok_or("no active GPU lease during handoff")?;
            if &lease.model_asset_id != asset {
                return Err(format!(
                    "expected {manifest_id} to hold the lease, got asset {}",
                    lease.model_asset_id
                ));
            }
            lease.lease_id.clone()
        };
        let binary = binaries
            .get(*manifest_id)
            .ok_or_else(|| format!("no runtime binary for {manifest_id}"))?;
        let model = match assets.get(*manifest_id) {
            Some(AssetState::Verified { path, .. }) => path,
            _ => return Err(format!("{manifest_id} weights not verified")),
        };
        let mut process = spawner.spawn(binary, model)?;
        let start = unix_ms();
        let pid = process.pid();

        // Honest release: mark stopping, actually kill + wait for the child,
        // then confirm only after the OS process is gone.
        scheduler.request_stop(lease_id.clone()).map_err(|error| error.to_string())?;
        let (stop, exit) = process.stop()?;
        scheduler.confirm_stopped(lease_id).map_err(|error| error.to_string())?;

        records.push(json!({
            "manifest_id": *manifest_id,
            "pid": pid,
            "started_at_ms": start,
            "stopped_at_ms": stop,
            "exit_code": exit,
        }));
    }

    if scheduler.active_lease(Resource::Gpu).is_some() {
        return Err("GPU lease leaked after all runtimes stopped".into());
    }
    Ok(json!({ "run": true, "lama": lama, "records": records }))
}

// ---------------------------------------------------------------------------
// Lease contract
// ---------------------------------------------------------------------------

fn gpu_request(priority: Priority, asset: Id) -> QueueRequest {
    QueueRequest {
        request_id: id(),
        job_id: id(),
        generation: 1,
        priority,
        resource: Resource::Gpu,
        model_asset_id: asset,
    }
}

fn gpu_request_with_id(request_id: Id, priority: Priority, asset: Id) -> QueueRequest {
    QueueRequest {
        request_id,
        job_id: id(),
        generation: 1,
        priority,
        resource: Resource::Gpu,
        model_asset_id: asset,
    }
}

fn grant(outcome: SubmitOutcome) -> Result<Id, String> {
    match outcome {
        SubmitOutcome::Granted { lease_id, .. } => Ok(lease_id),
        other => Err(format!("expected a granted lease, got {other:?}")),
    }
}

fn queued(outcome: SubmitOutcome) -> Result<Id, String> {
    match outcome {
        SubmitOutcome::Queued { request_id, .. } => Ok(request_id),
        other => Err(format!("expected a queued request, got {other:?}")),
    }
}

/// Drive the shared scheduler lease contract with the three capabilities, using
/// stable per-capability asset ids so every assertion names the capability that
/// holds or waits for a slot. Each assertion is recorded at the point that
/// produced it.
fn run_lease_contract() -> Result<BTreeMap<String, String>, String> {
    let mut assertions = BTreeMap::new();

    // --- Concurrent LLM + GPU ASR + LaMa: at most one GPU lease at a time. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let llm_asset = capability_asset_id(LLM_MANIFEST);
    let asr_asset = capability_asset_id(GPU_ASR_MANIFEST);
    let lama_asset = capability_asset_id(LAMA_MANIFEST);

    let llm_lease = grant(
        scheduler
            .submit(gpu_request(Priority::Interactive, llm_asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    let asr_id = queued(
        scheduler
            .submit(gpu_request(Priority::Interactive, asr_asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    let lama_id = queued(
        scheduler
            .submit(gpu_request(Priority::Interactive, lama_asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;

    let active = scheduler.active_lease(Resource::Gpu).ok_or("no active GPU lease")?;
    if active.lease_id != llm_lease || active.model_asset_id != llm_asset {
        return Err("first granted lease is not the LLM capability".into());
    }
    if scheduler.lease_for_request(&asr_id).is_some() || scheduler.lease_for_request(&lama_id).is_some() {
        return Err("GPU ASR or LaMa overlapped the LLM lease".into());
    }
    if !scheduler.is_queued(&asr_id) || !scheduler.is_queued(&lama_id) {
        return Err("GPU ASR or LaMa was not queued behind the LLM".into());
    }
    assertions.insert(
        "single_gpu_lease".into(),
        "LLM held the only GPU lease; GPU ASR and LaMa queued without overlap".into(),
    );

    // --- Release then handoff: the next capability is granted only after the
    // previous child is confirmed stopped. This is the scheduler bookkeeping
    // contract; no child is spawned here (the real process path is
    // `drive_concurrency`), so confirm_stopped is the honest "child gone"
    // signal for a lease that never started a child. ---
    scheduler.request_stop(llm_lease.clone()).map_err(|error| error.to_string())?;
    if scheduler.lease_state(&llm_lease) != Some(LeaseState::Stopping) {
        return Err("stop request did not mark the lease stopping".into());
    }
    if scheduler.active_lease(Resource::Gpu).is_none() {
        return Err("stop request alone released the slot (leak)".into());
    }
    if scheduler.active_lease(Resource::Gpu).map(|lease| &lease.model_asset_id) == Some(&asr_asset) {
        return Err("GPU ASR granted before the LLM confirmed stopped".into());
    }
    scheduler.confirm_stopped(llm_lease).map_err(|error| error.to_string())?;
    let handoff = scheduler.active_lease(Resource::Gpu).ok_or("no handoff lease after LLM release")?;
    if handoff.model_asset_id != asr_asset {
        return Err("GPU ASR did not take the freed lease in enqueue order".into());
    }

    let asr_lease = handoff.lease_id.clone();
    scheduler.request_stop(asr_lease.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(asr_lease).map_err(|error| error.to_string())?;
    let handoff = scheduler.active_lease(Resource::Gpu).ok_or("no handoff lease after ASR release")?;
    if handoff.model_asset_id != lama_asset {
        return Err("LaMa did not take the freed lease after GPU ASR".into());
    }
    let lama_lease = handoff.lease_id.clone();
    scheduler.request_stop(lama_lease.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(lama_lease).map_err(|error| error.to_string())?;
    if scheduler.active_lease(Resource::Gpu).is_some() {
        return Err("GPU lease leaked after all three capabilities released".into());
    }
    assertions.insert(
        "release_then_handoff".into(),
        "LLM -> GPU ASR -> LaMa handed off in enqueue order; no lease leaked".into(),
    );

    // --- Batch waits 30s, promotes to interactive, keeps original enqueue order. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = capability_asset_id(LLM_MANIFEST);
    let active_lease = grant(
        scheduler
            .submit(gpu_request(Priority::Interactive, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    let batch = queued(
        scheduler
            .submit(gpu_request(Priority::Batch, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    clock.advance(Duration::from_secs(20));
    let later_interactive = queued(
        scheduler
            .submit(gpu_request(Priority::Interactive, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    clock.advance(Duration::from_secs(9));
    scheduler.tick();
    clock.advance(Duration::from_secs(1));
    let events = scheduler.tick();
    if !events.iter().any(|event| {
        matches!(event, SchedulerEvent::BatchPromoted { request_id, .. } if request_id == &batch)
    }) {
        return Err("batch was not promoted after 30 seconds".into());
    }
    scheduler.request_stop(active_lease.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(active_lease).map_err(|error| error.to_string())?;
    let promoted = scheduler.active_lease(Resource::Gpu).ok_or("no lease after batch promotion release")?;
    if promoted.request_id != batch {
        return Err("promoted batch lost its original enqueue order".into());
    }
    if !scheduler.is_queued(&later_interactive) {
        return Err("the later interactive request vanished during promotion".into());
    }
    assertions.insert(
        "batch_promotion_30s_original_order".into(),
        "batch promoted at 30s and outranks the later interactive by enqueue time".into(),
    );

    // --- 65th pending stage is QUEUE_FULL and the original unit can continue. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = capability_asset_id(LLM_MANIFEST);
    let active_lease = grant(
        scheduler
            .submit(gpu_request(Priority::Interactive, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    for _ in 0..64 {
        queued(
            scheduler
                .submit(gpu_request(Priority::Realtime, asset.clone()))
                .map_err(|error| error.to_string())?,
        )?;
    }
    let rejected_id = gpu_request(Priority::Interactive, asset.clone()).request_id;
    match scheduler
        .submit(gpu_request_with_id(rejected_id.clone(), Priority::Interactive, asset.clone()))
        .map_err(|error| error.to_string())?
    {
        SubmitOutcome::QueueFull { request_id } if request_id == rejected_id => {}
        other => return Err(format!("65th pending stage was not QUEUE_FULL, got {other:?}")),
    }
    if scheduler.pending_len() != 64 || scheduler.is_queued(&rejected_id) {
        return Err("QUEUE_FULL changed the queue or dropped the original unit".into());
    }
    scheduler.request_stop(active_lease.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(active_lease).map_err(|error| error.to_string())?;
    // The original unit, resubmitted with the same request id, is accepted back
    // into the queue (not dropped, not refused again) and can continue.
    match scheduler
        .submit(gpu_request_with_id(rejected_id.clone(), Priority::Interactive, asset.clone()))
        .map_err(|error| error.to_string())?
    {
        SubmitOutcome::Queued { request_id, .. } if request_id == rejected_id => {}
        other => return Err(format!("resubmitted original unit was not accepted, got {other:?}")),
    }
    if !scheduler.is_queued(&rejected_id) {
        return Err("resubmitted original unit was dropped instead of queued".into());
    }
    assertions.insert(
        "queue_full_65_original_unit_continues".into(),
        "65th stage QUEUE_FULL, original unit resubmitted and continued".into(),
    );

    // --- Cancel leaves no lease and no duplicate submission. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = capability_asset_id(LLM_MANIFEST);
    let active_request = gpu_request(Priority::Interactive, asset.clone()).request_id;
    let active_lease = grant(
        scheduler
            .submit(gpu_request_with_id(active_request.clone(), Priority::Interactive, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;

    // A duplicate submission of the live request is rejected.
    match scheduler.submit(gpu_request_with_id(active_request.clone(), Priority::Interactive, asset.clone())) {
        Err(SchedulerError::DuplicateRequest(id)) if id == active_request => {
            assertions.insert(
                "duplicate_submission_rejected".into(),
                "duplicate live request rejected".into(),
            );
        }
        other => return Err(format!("duplicate live request was not rejected, got {other:?}")),
    }

    let next = queued(
        scheduler
            .submit(gpu_request(Priority::Realtime, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;
    match scheduler.cancel(active_request.clone()) {
        CancelOutcome::Active { lease, .. } if lease.lease_id == active_lease => {}
        other => return Err(format!("active cancel did not mark stopping, got {other:?}")),
    }
    if scheduler.active_lease(Resource::Gpu).is_none() {
        return Err("active cancel released the slot before confirm_stopped".into());
    }
    scheduler.confirm_stopped(active_lease).map_err(|error| error.to_string())?;
    if scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id) != Some(&next) {
        return Err("cancelled active request did not hand off to the queued one".into());
    }
    assertions.insert(
        "cancel_no_lease_leak".into(),
        "cancel handed off cleanly; no lease leak".into(),
    );

    Ok(assertions)
}

// ---------------------------------------------------------------------------
// OOM contract
// ---------------------------------------------------------------------------

/// Exercise the OOM conversion on a real leased scheduler. OOM stops the
/// runtime, waits, releases the lease, re-reads the budget and grants the next
/// request, asserting no lease leak and no duplicate submission. The fixed chain
/// either pauses on a missing verified Asset or lowers the config and hands off;
/// both branches release cleanly. `budget_reader` re-reads the budget from a
/// fresh source (a new hardware probe in production), never the same immutable
/// snapshot twice.
fn run_oom_contract(
    assets: &BTreeMap<String, AssetState>,
    budget_before: u64,
    budget_reader: impl Fn() -> u64,
) -> Result<(Value, BTreeMap<String, String>), String> {
    let mut assertions = BTreeMap::new();

    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let llm_asset = capability_asset_id(LLM_MANIFEST);
    let llm_lease = grant(
        scheduler
            .submit(gpu_request(Priority::Interactive, llm_asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;

    // The runtime reports OOM. The fixed chain asks whether the next candidate's
    // verified Asset is present. Both outcomes release the lease cleanly; they
    // differ only in the decision recorded.
    let mut tracker = OomTracker::new(OomStep::S0);
    let decision = tracker.on_failure(false, |candidate| {
        matches!(assets.get(candidate.model_manifest_id), Some(AssetState::Verified { .. }))
    });
    let oom_record = match decision {
        OomDecision::MissingModel { candidate } => {
            assertions.insert(
                "oom_missing_weights_pause".into(),
                format!("first OOM paused on missing verified Asset {}", candidate.model_manifest_id),
            );
            json!({
                "from": tracker.current_step().as_str(),
                "decision": "missing_model",
                "candidate_manifest_id": candidate.model_manifest_id,
                "candidate_backend": candidate.backend.as_str(),
                "transitions_used": tracker.transitions_used(),
            })
        }
        OomDecision::Lowered { from, to, candidate, transitions_used } => {
            assertions.insert(
                "oom_lowered_budget_handoff".into(),
                format!(
                    "OOM lowered {} -> {} ({}); the lease is released and the lower config re-admitted",
                    from.as_str(),
                    to.as_str(),
                    candidate.model_manifest_id,
                ),
            );
            json!({
                "from": from.as_str(),
                "to": to.as_str(),
                "decision": "lowered",
                "candidate_manifest_id": candidate.model_manifest_id,
                "candidate_backend": candidate.backend.as_str(),
                "transitions_used": transitions_used,
            })
        }
        other => return Err(format!("unexpected first OOM decision {other:?}")),
    };

    // OOM stops the runtime, waits, releases the lease.
    scheduler.request_stop(llm_lease.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(llm_lease).map_err(|error| error.to_string())?;
    if scheduler.active_lease(Resource::Gpu).is_some() {
        return Err("OOM left a GPU lease behind".into());
    }
    assertions.insert(
        "oom_releases_lease_without_leak".into(),
        "OOM stop + confirm freed the GPU lease with no leak".into(),
    );

    // Re-read the budget from a fresh source and grant the next request.
    let budget_after = budget_reader();
    let next_asset = capability_asset_id(GPU_ASR_MANIFEST);
    let next_request = gpu_request(Priority::Interactive, next_asset.clone());
    let next_id = next_request.request_id.clone();
    let next_lease = grant(
        scheduler
            .submit(next_request)
            .map_err(|error| error.to_string())?,
    )?;
    if scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id) != Some(&next_id) {
        return Err("the next request was not granted after OOM".into());
    }
    assertions.insert(
        "oom_next_request_granted".into(),
        format!("after OOM and budget re-read ({budget_before} -> {budget_after} bytes) the next request was granted"),
    );

    // No duplicate submission of the granted request.
    match scheduler.submit(gpu_request_with_id(next_id.clone(), Priority::Interactive, next_asset)) {
        Err(SchedulerError::DuplicateRequest(id)) if id == next_id => {
            assertions.insert(
                "oom_no_duplicate_submission".into(),
                "resubmitting the granted request was rejected as duplicate".into(),
            );
        }
        other => return Err(format!("duplicate after OOM was not rejected, got {other:?}")),
    }

    // Leave the scheduler clean (not part of the asserted contract).
    scheduler.request_stop(next_lease.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(next_lease).map_err(|error| error.to_string())?;

    Ok((oom_record, assertions))
}

// ---------------------------------------------------------------------------
// No-cloud boundary
// ---------------------------------------------------------------------------

fn run_no_cloud_contract() -> Result<(Value, BTreeMap<String, String>), String> {
    let mut assertions = BTreeMap::new();
    let profile = cloud_profile();

    // Cloud is disabled at the gate: the request must be refused before any
    // socket is created.
    let gate = ProviderGate {
        cloud_enabled: false,
        selected_profile_id: profile.id.clone(),
    };
    match ensure_route(&profile, &gate) {
        Err(LlmError::ProviderDisabled) => {
            assertions.insert("cloud_off_rejected_before_network".into(), "passed".into());
        }
        other => return Err(format!("cloud-off request was not rejected before network, got {other:?}")),
    }

    // A disabled profile is refused even when cloud would otherwise be on.
    let mut disabled = profile.clone();
    disabled.enabled = false;
    let gate = ProviderGate {
        cloud_enabled: true,
        selected_profile_id: disabled.id.clone(),
    };
    match ensure_route(&disabled, &gate) {
        Err(LlmError::ProviderDisabled) => {
            assertions.insert("disabled_profile_rejected".into(), "passed".into());
        }
        other => return Err(format!("disabled profile was not rejected, got {other:?}")),
    }

    Ok((
        json!({
            "asserted": ["cloud_off_rejected_before_network", "disabled_profile_rejected"],
            "note": "no Backend::Cloud is ever constructed by this scenario; no request left the process",
        }),
        assertions,
    ))
}

fn cloud_profile() -> ProviderProfile {
    serde_json::from_value(serde_json::json!({
        "id": "019ba100-0000-7000-8000-000000000034",
        "name": "t34-cloud-probe",
        "kind": "cloud",
        "revision": 1,
        "enabled": true,
        "protocol": "anthropic-messages",
        "base_url": "https://example.com",
        "api_key_ref": "provider/019ba100-0000-7000-8000-000000000034",
        "auth_style": "x-api-key",
        "model_ref": null,
        "models": {"translate": "m", "structured": null, "fast": null, "vision": null},
        "capabilities": {
            "stream": true,
            "json_object": true,
            "json_schema": true,
            "thinking_toggle": true,
            "effort_levels": [],
            "vision": false,
            "max_context": null
        },
        "pricing": {"input": 0.0, "output": 0.0, "cache_read": null, "currency": "USD"},
        "limits": {"rpm": null, "tpm": null, "concurrency": null, "rpd": null},
        "defaults": {
            "temperature": 0.2,
            "max_tokens": 1024,
            "thinking": false,
            "effort": "none",
            "response_format": "none"
        },
        "transport": {"timeout_ms": 60000, "max_retries": 2, "proxy_ref": null},
        "headers": {"HTTP-Referer": null, "X-Title": null},
        "runtime": null,
        "created_at": "2026-12-05T00:00:00.000Z",
        "updated_at": "2026-12-05T00:00:00.000Z"
    }))
    .expect("canonical cloud profile")
}

// ---------------------------------------------------------------------------
// Evidence
// ---------------------------------------------------------------------------

fn build_evidence(
    snapshot: &HardwareSnapshot,
    capabilities: &[CapabilityClass],
    concurrency: &Value,
    oom_record: &Value,
    cloud_record: &Value,
    assertions: &BTreeMap<String, String>,
) -> Value {
    let devices: Vec<Value> = snapshot
        .devices
        .iter()
        .map(|device| {
            json!({
                "name": device.name,
                "backend": device.backend.as_str(),
                "probe": device.probe_result.as_str(),
                "effective_budget_bytes": device.effective_budget_bytes,
            })
        })
        .collect();

    let capabilities: Vec<Value> = capabilities
        .iter()
        .map(|capability| {
            json!({
                "manifest_id": capability.manifest_id,
                "role": capability.role,
                "runtime": capability.runtime,
                "runtime_build": capability.runtime_build,
                "gpu_backends": capability.gpu_backends,
                "asset_state": capability.asset_state,
                "asset_size_bytes": capability.asset_size_bytes,
                "asset_sha256": capability.asset_sha256,
                "expected_sha256": capability.expected_sha256,
                "backend_available": capability.backend_available,
                "verdict": capability.verdict,
                "reason": capability.reason,
            })
        })
        .collect();

    json!({
        "ticket": "T34",
        "scenario": "gpu-contention",
        "platform": {
            "os": snapshot.os,
            "arch": snapshot.arch,
            "target": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        },
        "probed_at": snapshot.probed_at,
        "hardware": {
            "probe": snapshot.probe.as_str(),
            "gpu_effective_budget_bytes": snapshot.gpu_effective_budget(),
            "devices": devices,
            "diagnostics": snapshot.diagnostics,
            "fingerprint": snapshot.fingerprint,
        },
        "capabilities": capabilities,
        "concurrency": concurrency,
        "oom": oom_record,
        "cloud_boundary": cloud_record,
        "assertions": assertions,
    })
}

fn write_evidence(dir: &Path, evidence: &Value) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("creating evidence dir: {error}"))?;
    let path = dir.join("gpu-contention.json");
    let text = serde_json::to_string_pretty(evidence).map_err(|error| error.to_string())?;
    std::fs::write(&path, text).map_err(|error| format!("writing evidence: {error}"))?;
    println!("gpu-contention: evidence written to {}", path.display());
    Ok(())
}

fn print_summary(
    snapshot: &HardwareSnapshot,
    capabilities: &[CapabilityClass],
    assertions: &BTreeMap<String, String>,
    concurrency: &Value,
) {
    println!(
        "gpu-contention: platform {}-{}; probe {}; {} device(s)",
        snapshot.os,
        snapshot.arch,
        snapshot.probe.as_str(),
        snapshot.devices.len(),
    );
    for capability in capabilities {
        match &capability.reason {
            Some(reason) => println!(
                "gpu-contention: {} ({}, {}) {} — {}",
                capability.manifest_id, capability.role, capability.runtime_build, capability.verdict, reason
            ),
            None => println!(
                "gpu-contention: {} ({}, {}) {}",
                capability.manifest_id, capability.role, capability.runtime_build, capability.verdict
            ),
        }
    }
    for (name, value) in assertions {
        println!("gpu-contention: assert {name}: {value}");
    }
    if concurrency["run"] == true {
        println!("gpu-contention: real runtimes spawned and stopped under the single GPU lease");
    } else {
        println!("gpu-contention: no real runtime spawned (weights not verified present)");
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[test]
    fn lease_contract_holds_single_lease_and_hands_off_in_order() {
        let assertions = run_lease_contract().expect("lease contract");
        for name in [
            "single_gpu_lease",
            "release_then_handoff",
            "batch_promotion_30s_original_order",
            "queue_full_65_original_unit_continues",
            "duplicate_submission_rejected",
            "cancel_no_lease_leak",
        ] {
            assert!(assertions.contains_key(name), "missing assertion {name}");
        }
    }

    #[test]
    fn missing_weights_classify_not_verified() {
        let catalog = Catalog::embedded().expect("embedded catalog");
        let llm = catalog.require(LLM_MANIFEST).unwrap();
        let gpu_asr = catalog.require(GPU_ASR_MANIFEST).unwrap();
        let lama = catalog.require(LAMA_MANIFEST).unwrap();

        let classes = classify(
            [llm, gpu_asr, lama],
            true,
            &["metal".to_string()],
            &BTreeMap::new(),
        );
        assert_eq!(classes.len(), 3);
        for class in classes {
            assert_eq!(class.verdict, "NOT VERIFIED");
            assert_eq!(class.asset_state, "absent");
            if class.manifest_id == LAMA_MANIFEST {
                assert!(
                    class.reason.as_deref().unwrap_or("").contains("GPU LaMa not delivered"),
                    "unexpected LaMa reason: {:?}",
                    class.reason
                );
            } else {
                assert!(
                    class.reason.as_deref().unwrap_or("").contains("weights"),
                    "unexpected reason: {:?}",
                    class.reason
                );
            }
        }
    }

    #[test]
    fn empty_and_tampered_weights_are_rejected() {
        let catalog = Catalog::embedded().expect("embedded catalog");
        let llm = catalog.require(LLM_MANIFEST).unwrap();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(llm.entrypoint.as_str());

        std::fs::write(&path, b"").expect("empty file");
        let assets = resolve_assets(Some(dir.path()), &[(LLM_MANIFEST, llm)]);
        assert!(matches!(assets.get(LLM_MANIFEST), Some(AssetState::Empty { .. })));

        std::fs::write(&path, b"not the real weights").expect("tampered file");
        let assets = resolve_assets(Some(dir.path()), &[(LLM_MANIFEST, llm)]);
        assert!(matches!(assets.get(LLM_MANIFEST), Some(AssetState::Tampered { .. })));
    }

    fn verified_asset(manifest_id: &'static str) -> (String, AssetState) {
        (
            manifest_id.to_string(),
            AssetState::Verified {
                path: PathBuf::from(format!("{manifest_id}.bin")),
                size_bytes: 1,
                sha256: Digest::of_hex(&"0".repeat(64)).unwrap(),
            },
        )
    }

    struct FakeChild {
        pid: u32,
        events: Rc<RefCell<Vec<String>>>,
        running: Rc<Cell<bool>>,
    }

    impl RuntimeChild for FakeChild {
        fn pid(&self) -> u32 {
            self.pid
        }

        fn stop(&mut self) -> Result<(u128, Option<i32>), String> {
            assert!(
                self.running.get(),
                "child pid={} was stopped twice or never started",
                self.pid
            );
            self.running.set(false);
            self.events.borrow_mut().push(format!("stop:pid={}", self.pid));
            Ok((100, Some(0)))
        }
    }

    /// Records spawn/stop and enforces that at most one child runs at a time:
    /// a spawn while the previous child is still running, or a double stop,
    /// panics. This makes the handoff ordering observable without real binaries.
    struct FakeSpawner {
        events: Rc<RefCell<Vec<String>>>,
        running: Rc<Cell<bool>>,
        next_pid: Cell<u32>,
    }

    impl Default for FakeSpawner {
        fn default() -> Self {
            Self {
                events: Rc::new(RefCell::new(Vec::new())),
                running: Rc::new(Cell::new(false)),
                next_pid: Cell::new(0),
            }
        }
    }

    impl RuntimeSpawner for FakeSpawner {
        fn spawn(&self, binary: &Path, model: &Path) -> Result<Box<dyn RuntimeChild>, String> {
            assert!(
                !self.running.get(),
                "a runtime was spawned before the previous one stopped"
            );
            self.running.set(true);
            let pid = self.next_pid.get();
            self.next_pid.set(pid + 1);
            self.events.borrow_mut().push(format!(
                "spawn:{} -m {} -> pid={}",
                binary.display(),
                model.display(),
                pid
            ));
            Ok(Box::new(FakeChild {
                pid,
                events: self.events.clone(),
                running: self.running.clone(),
            }))
        }
    }

    #[test]
    fn oom_missing_model_releases_the_lease_and_grants_the_next_request() {
        let assets = BTreeMap::new();
        let (record, assertions) = run_oom_contract(&assets, 1000, || 900).expect("oom contract");
        assert_eq!(record["decision"], "missing_model");
        assert_eq!(record["from"], "S0");
        for name in [
            "oom_missing_weights_pause",
            "oom_releases_lease_without_leak",
            "oom_next_request_granted",
            "oom_no_duplicate_submission",
        ] {
            assert!(assertions.contains_key(name), "missing {name}");
        }
        assert!(
            assertions["oom_next_request_granted"].contains("1000 -> 900"),
            "fresh budget re-read not reflected: {}",
            assertions["oom_next_request_granted"]
        );
    }

    #[test]
    fn oom_lowered_budget_releases_and_hands_off() {
        // With the LLM weights verified, the fixed chain lowers the config
        // instead of pausing on a missing model.
        let assets = BTreeMap::from([verified_asset(LLM_MANIFEST)]);
        let (record, assertions) = run_oom_contract(&assets, 1000, || 900).expect("oom contract");
        assert_eq!(record["decision"], "lowered");
        assert_eq!(record["from"], "S0");
        assert_eq!(record["to"], "S1");
        for name in [
            "oom_lowered_budget_handoff",
            "oom_releases_lease_without_leak",
            "oom_next_request_granted",
            "oom_no_duplicate_submission",
        ] {
            assert!(assertions.contains_key(name), "missing {name}");
        }
        assert!(
            assertions["oom_next_request_granted"].contains("1000 -> 900"),
            "fresh budget re-read not reflected: {}",
            assertions["oom_next_request_granted"]
        );
    }

    #[test]
    fn drive_concurrency_spawns_stops_and_hands_off_in_order() {
        let binaries = BTreeMap::from([
            (LLM_MANIFEST.to_string(), PathBuf::from("/fake/llama-server")),
            (GPU_ASR_MANIFEST.to_string(), PathBuf::from("/fake/whisper-cli")),
        ]);
        let mut assets = BTreeMap::from([verified_asset(LLM_MANIFEST), verified_asset(GPU_ASR_MANIFEST)]);
        // A verified LaMa weight must still never spawn a process (CPU-only).
        assets.insert(
            LAMA_MANIFEST.to_string(),
            AssetState::Verified {
                path: PathBuf::from("model.onnx"),
                size_bytes: 1,
                sha256: Digest::of_hex(&"0".repeat(64)).unwrap(),
            },
        );

        let spawner = FakeSpawner::default();
        let result = drive_concurrency(&spawner, &binaries, &assets).expect("drive concurrency");

        assert_eq!(result["run"], json!(true));
        assert_eq!(result["lama"]["gpu_process"], json!(false));
        let records = result["records"].as_array().expect("records array");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["manifest_id"], LLM_MANIFEST);
        assert_eq!(records[0]["pid"], 0);
        assert_eq!(records[0]["exit_code"], 0);
        assert_eq!(records[1]["manifest_id"], GPU_ASR_MANIFEST);
        assert_eq!(records[1]["pid"], 1);
        assert_eq!(records[1]["exit_code"], 0);

        // Each child is spawned then stopped before the next is spawned
        // (request_stop -> kill+wait -> confirm_stopped -> next grant), so no
        // two runtimes overlap and the lease never leaks.
        assert_eq!(
            *spawner.events.borrow(),
            vec![
                "spawn:/fake/llama-server -m qwen3-8b-q4_k_m.bin -> pid=0".to_string(),
                "stop:pid=0".to_string(),
                "spawn:/fake/whisper-cli -m whisper-turbo-ggml.bin -> pid=1".to_string(),
                "stop:pid=1".to_string(),
            ]
        );
        assert!(!spawner.running.get(), "a runtime was left running after handoff");
    }

    #[test]
    fn drive_concurrency_all_verified_gate_blocks_spawn() {
        let binaries = BTreeMap::from([
            (LLM_MANIFEST.to_string(), PathBuf::from("/fake/llama-server")),
            (GPU_ASR_MANIFEST.to_string(), PathBuf::from("/fake/whisper-cli")),
        ]);
        // LLM verified but GPU ASR absent -> not all verified -> no spawn.
        let assets = BTreeMap::from([verified_asset(LLM_MANIFEST)]);

        let spawner = FakeSpawner::default();
        let result = drive_concurrency(&spawner, &binaries, &assets).expect("drive concurrency");

        assert_eq!(result["run"], json!(false));
        assert!(result["records"].as_array().expect("records array").is_empty());
        assert!(
            spawner.events.borrow().is_empty(),
            "no runtime may be spawned when the weights are not all verified"
        );
    }
}
