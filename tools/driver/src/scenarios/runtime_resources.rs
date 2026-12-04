use std::sync::Arc;
use std::time::Duration;
use transly_core::{ContextMode, Id, Lang, ProviderProfile, ProvenanceKind, Quality, Validate};
use transly_runtime::hardware::{LlamaBinary, LlamaProbe, ProbeResult, SystemProcessRunner};
use transly_runtime::llm::{self, Backend, CancelToken, NoObserver, ProviderCredential, ProviderGate, TranslationRequest, TranslationSegment};
use transly_runtime::scheduler::{ManualClock, Priority, QueueRequest, Resource, RuntimeScheduler, SubmitOutcome};
use crate::scenario_registry::ScenarioDescriptor;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor { id: "runtime-resources", description: "real explicitly selected Provider plus bounded scheduler contracts", run }]
}

fn id() -> Id {
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("UUIDv7")
}

fn run(args: &[String]) -> Result<(), String> {
    let mut profile_path = None;
    let mut binary_path = None;
    let mut faults = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--provider-profile" => profile_path = Some(arguments.next().ok_or("missing profile path")?),
            "--llama-binary" => binary_path = Some(arguments.next().ok_or("missing llama binary")?),
            "--faults" if arguments.next().map(String::as_str) == Some("all") => faults = true,
            _ => return Err(format!("unknown or invalid runtime argument {argument}")),
        }
    }
    let profile_path = profile_path.ok_or("explicit --provider-profile is required; no model is downloaded")?;
    let mut profile: ProviderProfile = serde_json::from_slice(&std::fs::read(profile_path).map_err(|_| "profile unavailable")?)
        .map_err(|_| "invalid canonical ProviderProfile")?;
    profile.validate().map_err(str::to_owned)?;
    let secret = std::env::var("TRANSLY_SMOKE_PROVIDER_TOKEN").map_err(|_| "TRANSLY_SMOKE_PROVIDER_TOKEN is required")?;
    let credential = ProviderCredential::new(secret);
    let gate = ProviderGate { cloud_enabled: true, selected_profile_id: profile.id.clone() };
    let request = TranslationRequest {
        job_id: id(), generation: 1, source_lang: Lang::try_from("en").map_err(|_| "source language")?,
        target_lang: Lang::try_from("zh-Hans").map_err(|_| "target language")?, quality: Quality::Standard,
        context_mode: ContextMode::SentenceWindow,
        segments: vec![TranslationSegment { segment_id: id(), source_text: "A translation job must preserve its stable identity after restart.".into(), source_revision: 1, context: vec![] }],
        glossary: vec![],
    };
    let batch = llm::translate(&profile, &gate, Backend::Cloud { credential: Some(&credential) }, &request, &CancelToken::new(), &mut NoObserver)
        .map_err(|error| format!("real Provider translation failed: {error}"))?;
    if batch.provenance.provider_kind != ProvenanceKind::Cloud || batch.segments.len() != 1
        || batch.segments[0].segment_id != request.segments[0].segment_id
        || batch.segments[0].text.trim().is_empty() || batch.segments[0].text == request.segments[0].source_text {
        return Err("real Provider output identity or translation mismatch".into());
    }
    if let Some(binary) = binary_path {
        let binary = LlamaBinary::new(binary);
        let report = LlamaProbe::new(&binary, &SystemProcessRunner).probe();
        if report.status != ProbeResult::Available || report.version.is_none() {
            return Err("actual llama binary probe failed".into());
        }
        println!("runtime-resources: actual local binary probe passed; no local weights or inference used");
    }
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();
    let queued_request = |priority| QueueRequest { request_id: id(), job_id: id(), generation: 1, priority, resource: Resource::Gpu, model_asset_id: asset.clone() };
    let active = scheduler.submit(queued_request(Priority::Interactive)).map_err(|e| e.to_string())?;
    let active_lease = match active { SubmitOutcome::Granted { lease_id, .. } => lease_id, _ => return Err("initial lease not granted".into()) };
    let batch_request = queued_request(Priority::Batch);
    let promoted = batch_request.request_id.clone();
    scheduler.submit(batch_request).map_err(|e| e.to_string())?;
    clock.advance(Duration::from_secs(31));
    scheduler.tick();
    for _ in 0..63 { scheduler.submit(queued_request(Priority::Interactive)).map_err(|e| e.to_string())?; }
    if !matches!(scheduler.submit(queued_request(Priority::Interactive)).map_err(|e| e.to_string())?, SubmitOutcome::QueueFull { .. }) {
        return Err("65th pending stage was not refused".into());
    }
    scheduler.request_stop(active_lease.clone()).map_err(|e| e.to_string())?;
    scheduler.confirm_stopped(active_lease).map_err(|e| e.to_string())?;
    if scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id) != Some(&promoted) {
        return Err("aged batch lost original FIFO order".into());
    }
    if faults {
        profile.enabled = false;
        if !matches!(llm::ensure_route(&profile, &gate), Err(llm::LlmError::ProviderDisabled)) {
            return Err("disabled Provider was accepted".into());
        }
    }
    println!("runtime-resources: real cloud Provider translated stable segment; queue64/full65 and batch aging passed; local model lifecycle not claimed");
    Ok(())
}
