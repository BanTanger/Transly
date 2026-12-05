// T34: concurrent LLM + GPU ASR + LaMa under one GPU lease.
//
// `docs/implementation.md` T34. Drives the shared, unchanged scheduler lease
// contract (`crates/runtime/src/scheduler`) with the three GPU-heavy capability
// requests — the Qwen3 translate model, the whisper.cpp GPU ASR platform variant
// and LaMa inpaint — and records real device/lease evidence. Real inference is
// classified `NOT VERIFIED` on this host: no llama-server GPU binary, no
// Qwen3/Whisper/LaMa weights and no GPU device are available, so nothing is
// downloaded, no CPU ASR stands in for GPU contention, and no cloud request is
// ever issued. Missing hardware/weights is a classified pause, not a fake.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use transly_core::{Id, ProviderProfile};
use transly_runtime::catalog::{Backend, Catalog, Manifest, Role};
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

/// Entrypoint basenames, frozen by the published catalog (T07).
const LLM_ENTRYPOINT: &str = "Qwen3-8B-Q4_K_M.gguf";
const GPU_ASR_ENTRYPOINT: &str = "ggml-large-v3-turbo.bin";
const LAMA_ENTRYPOINT: &str = "model.onnx";
const CPU_ASR_ENTRYPOINT: &str = "model.int8.onnx";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "gpu-contention",
        description: "concurrent LLM + GPU ASR + LaMa under one GPU lease; missing GPU/weights classified NOT VERIFIED",
        run,
    }]
}

struct Spec {
    model_assets: Option<PathBuf>,
    llama_binary: Option<String>,
    evidence: PathBuf,
    faults: bool,
}

fn id() -> Id {
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("UUIDv7")
}

fn run(args: &[String]) -> Result<(), String> {
    let spec = parse(args)?;

    let catalog = Catalog::embedded().map_err(|error| error.to_string())?;
    let llm = catalog.require(LLM_MANIFEST).map_err(|error| error.to_string())?;
    let gpu_asr = catalog.require(GPU_ASR_MANIFEST).map_err(|error| error.to_string())?;
    let lama = catalog.require(LAMA_MANIFEST).map_err(|error| error.to_string())?;
    let cpu_asr = catalog.require(CPU_ASR_MANIFEST).map_err(|error| error.to_string())?;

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

    // Probe the configured llama-server binary and host. A missing binary or
    // driver is a classified probe failure, never a fabricated device.
    let binary_path = spec.llama_binary.as_deref().unwrap_or("llama-server");
    let binary = LlamaBinary::new(binary_path);
    let snapshot = probe_system(&binary, &SystemProcessRunner, llm.runtime_build.clone());

    let gpu_available = snapshot.gpu_effective_budget() > 0
        && snapshot
            .devices
            .iter()
            .any(|device| device.backend.is_gpu() && device.probe_result == ProbeResult::Available);
    let measured_backends = measured_gpu_backends(&snapshot);
    let present = scan_entrypoints(spec.model_assets.as_deref());

    let capabilities = classify(&llm, &gpu_asr, &lama, gpu_available, &measured_backends, &present);

    // The lease, queue and fault contracts run on the shared scheduler unchanged.
    let lease_records = run_lease_contract()?;
    let (oom_record, oom_assertions) = run_oom_contract()?;
    let (cloud_record, cloud_assertions) = if spec.faults {
        run_no_cloud_contract()?
    } else {
        (Value::Null, BTreeMap::new())
    };

    let mut assertions: BTreeMap<String, String> = BTreeMap::new();
    assertions.insert("single_gpu_lease".into(), "passed".into());
    assertions.insert("release_then_handoff".into(), "passed".into());
    assertions.insert("batch_promotion_30s_original_order".into(), "passed".into());
    assertions.insert("queue_full_65_original_unit_continues".into(), "passed".into());
    assertions.insert("cancel_no_lease_leak".into(), "passed".into());
    assertions.insert("duplicate_submission_rejected".into(), "passed".into());
    assertions.insert("cpu_asr_not_a_gpu_standin".into(), "passed".into());
    for (name, value) in oom_assertions {
        assertions.insert(name, value);
    }
    for (name, value) in cloud_assertions {
        assertions.insert(name, value);
    }

    let evidence = build_evidence(&snapshot, &capabilities, &lease_records, &oom_record, &cloud_record, &assertions);
    write_evidence(&spec.evidence, &evidence)?;

    print_summary(&snapshot, &capabilities, &assertions);
    Ok(())
}

fn parse(args: &[String]) -> Result<Spec, String> {
    let mut spec = Spec {
        model_assets: None,
        llama_binary: None,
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

/// Scan `--model-assets` for each capability's entrypoint file (by basename).
/// Presence is recorded only; digest verification is T08's job, and T34 records
/// the catalog aggregate digest rather than re-hashing downloaded bytes.
fn scan_entrypoints(dir: Option<&Path>) -> BTreeMap<&'static str, bool> {
    let mut files = Vec::new();
    if let Some(dir) = dir {
        collect_files(dir, &mut files);
    }
    let mut present = BTreeMap::new();
    for (manifest_id, entrypoint) in [
        (LLM_MANIFEST, LLM_ENTRYPOINT),
        (GPU_ASR_MANIFEST, GPU_ASR_ENTRYPOINT),
        (LAMA_MANIFEST, LAMA_ENTRYPOINT),
        (CPU_ASR_MANIFEST, CPU_ASR_ENTRYPOINT),
    ] {
        let found = files.iter().any(|file| {
            file.file_name()
                .map(|name| name == entrypoint)
                .unwrap_or(false)
        });
        present.insert(manifest_id, found);
    }
    present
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

struct CapabilityClass {
    manifest_id: String,
    role: &'static str,
    runtime_build: String,
    aggregate_digest: String,
    gpu_backends: Vec<String>,
    asset_present: bool,
    backend_available: bool,
    verdict: &'static str,
    reason: Option<String>,
}

fn classify(
    llm: &Manifest,
    gpu_asr: &Manifest,
    lama: &Manifest,
    gpu_available: bool,
    measured_backends: &[String],
    present: &BTreeMap<&'static str, bool>,
) -> Vec<CapabilityClass> {
    [llm, gpu_asr, lama]
        .into_iter()
        .map(|manifest| {
            let id = match manifest.id.as_str() {
                LLM_MANIFEST => LLM_MANIFEST,
                GPU_ASR_MANIFEST => GPU_ASR_MANIFEST,
                LAMA_MANIFEST => LAMA_MANIFEST,
                _ => manifest.id.as_str(),
            };
            let backends = gpu_backends(manifest);
            let asset_present = present.get(id).copied().unwrap_or(false);
            let backend_available = gpu_available
                && measured_backends.iter().any(|measured| backends.contains(measured));
            let role = match manifest.role {
                Role::Translate => "translate",
                Role::Asr => "asr",
                Role::Inpaint => "inpaint",
                _ => "other",
            };
            let (verdict, reason) = if !gpu_available {
                ("NOT VERIFIED", Some("no GPU device reported by the llama-server probe".into()))
            } else if !backend_available {
                ("NOT VERIFIED", Some(format!("no matching GPU backend among {:?}", backends)))
            } else if !asset_present {
                ("NOT VERIFIED", Some("weights absent from --model-assets; will not download".into()))
            } else {
                ("candidate", None)
            };
            CapabilityClass {
                manifest_id: id.to_owned(),
                role,
                runtime_build: manifest.runtime_build.clone(),
                aggregate_digest: manifest.aggregate_sha256.to_string(),
                gpu_backends: backends,
                asset_present,
                backend_available,
                verdict,
                reason,
            }
        })
        .collect()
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

fn release(scheduler: &mut RuntimeScheduler, lease_id: &Id) -> Result<(), String> {
    scheduler.request_stop(lease_id.clone()).map_err(|error| error.to_string())?;
    scheduler.confirm_stopped(lease_id.clone()).map_err(|error| error.to_string())
}

fn run_lease_contract() -> Result<Vec<String>, String> {
    let mut records = Vec::new();

    // --- Concurrent LLM + GPU ASR + LaMa: at most one GPU lease at a time. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let (llm_asset, asr_asset, lama_asset) = (id(), id(), id());

    let llm_lease = grant(
        scheduler
            .submit(gpu_request(Priority::Interactive, llm_asset))
            .map_err(|error| error.to_string())?,
    )?;
    let asr_id = queued(
        scheduler
            .submit(gpu_request(Priority::Interactive, asr_asset))
            .map_err(|error| error.to_string())?,
    )?;
    let lama_id = queued(
        scheduler
            .submit(gpu_request(Priority::Interactive, lama_asset))
            .map_err(|error| error.to_string())?,
    )?;

    let active = scheduler.active_lease(Resource::Gpu).ok_or("no active GPU lease")?;
    if active.lease_id != llm_lease {
        return Err("first granted lease is not the LLM request".into());
    }
    if active.request_id == asr_id || active.request_id == lama_id {
        return Err("GPU ASR or LaMa overlapped the LLM lease".into());
    }
    records.push("single GPU lease held by LLM; GPU ASR and LaMa queued, no overlap".into());

    // --- Release then handoff: the next capability is granted only after the
    // previous child is confirmed stopped. ---
    scheduler.request_stop(llm_lease.clone()).map_err(|error| error.to_string())?;
    if scheduler.lease_state(&llm_lease) != Some(LeaseState::Stopping) {
        return Err("stop request did not mark the lease stopping".into());
    }
    if scheduler.active_lease(Resource::Gpu).is_none() {
        return Err("stop request alone released the slot (leak)".into());
    }
    if scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id) == Some(&asr_id) {
        return Err("GPU ASR granted before the LLM child confirmed stopped".into());
    }
    scheduler.confirm_stopped(llm_lease).map_err(|error| error.to_string())?;
    let handoff = scheduler.active_lease(Resource::Gpu).ok_or("no handoff lease after LLM release")?;
    if handoff.request_id != asr_id {
        return Err("GPU ASR did not take the freed lease in enqueue order".into());
    }
    records.push("LLM released, GPU ASR granted only after confirm_stopped".into());

    let asr_lease = handoff.lease_id.clone();
    release(&mut scheduler, &asr_lease)?;
    let handoff = scheduler.active_lease(Resource::Gpu).ok_or("no handoff lease after ASR release")?;
    if handoff.request_id != lama_id {
        return Err("LaMa did not take the freed lease after GPU ASR".into());
    }
    let lama_lease = handoff.lease_id.clone();
    release(&mut scheduler, &lama_lease)?;
    if scheduler.active_lease(Resource::Gpu).is_some() {
        return Err("GPU lease leaked after all three capabilities released".into());
    }
    records.push("GPU ASR then LaMa handed off in order; no lease leaked".into());

    // --- Batch waits 30s, promotes to interactive, keeps original enqueue order. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();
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
    release(&mut scheduler, &active_lease)?;
    let promoted = scheduler.active_lease(Resource::Gpu).ok_or("no lease after batch promotion release")?;
    if promoted.request_id != batch {
        return Err("promoted batch lost its original enqueue order".into());
    }
    if !scheduler.is_queued(&later_interactive) {
        return Err("the later interactive request vanished during promotion".into());
    }
    records.push("batch promoted at 30s and outranks the later interactive by enqueue time".into());

    // --- 65th pending stage is QUEUE_FULL and the original unit can continue. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();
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
    release(&mut scheduler, &active_lease)?;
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
    records.push("65th stage QUEUE_FULL, original unit resubmitted and continued".into());

    // --- Cancel leaves no lease and no duplicate submission. ---
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();
    let active_request = gpu_request(Priority::Interactive, asset.clone()).request_id;
    let active_lease = grant(
        scheduler
            .submit(gpu_request_with_id(active_request.clone(), Priority::Interactive, asset.clone()))
            .map_err(|error| error.to_string())?,
    )?;

    // A duplicate submission of the live request is rejected.
    match scheduler.submit(gpu_request_with_id(active_request.clone(), Priority::Interactive, asset.clone())) {
        Err(SchedulerError::DuplicateRequest(id)) if id == active_request => {
            records.push("duplicate live request rejected".into());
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
    records.push("cancel handed off cleanly; no lease leak".into());

    Ok(records)
}

// ---------------------------------------------------------------------------
// OOM contract
// ---------------------------------------------------------------------------

fn run_oom_contract() -> Result<(Value, BTreeMap<String, String>), String> {
    let mut assertions = BTreeMap::new();
    let mut tracker = OomTracker::new(OomStep::S0);
    // No verified Assets exist on this host, so the first OOM must pause with a
    // missing-model decision — never download, never fall back to cloud.
    match tracker.on_failure(false, |_candidate| false) {
        OomDecision::MissingModel { candidate } => {
            let record = json!({
                "from": "S0",
                "decision": "missing_model",
                "candidate_manifest_id": candidate.model_manifest_id,
                "candidate_backend": candidate.backend.as_str(),
                "transitions_used": tracker.transitions_used(),
                "note": "missing verified Asset pauses the Job; no download and no cloud fallback",
            });
            assertions.insert("oom_missing_weights_pause".into(), "passed".into());
            Ok((record, assertions))
        }
        other => Err(format!("first OOM did not pause on the missing model, got {other:?}")),
    }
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
    lease_records: &[String],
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
                "runtime_build": capability.runtime_build,
                "aggregate_sha256": capability.aggregate_digest,
                "gpu_backends": capability.gpu_backends,
                "asset_present": capability.asset_present,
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
        "lease_records": lease_records,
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
    println!("gpu-contention: lease/handoff/queue/fault contract passed on the shared scheduler");
}
