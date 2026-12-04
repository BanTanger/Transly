//! T09 acceptance: scheduler policy, bounded recovery, the fixed OOM chain and
//! the real hardware/binary probe.
//!
//! Policy tests drive an injected [`ManualClock`] and never sleep for 900
//! seconds. Hardware tests use a fake process runner for parsing, plus one real
//! child-process run to prove the deadline kills a stuck process. No cloud
//! provider and no fake Windows device numbers exist in these paths. A remote
//! DeepSeek ProviderProfile is real translation evidence but never proof of the
//! local llama lifecycle asserted here.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use transly_core::Id;
use transly_runtime::hardware::{
    effective_budget_bytes, parse_device_listing, parse_sysctl_u64, parse_version, parse_vm_stat,
    probe_system, select_translation_tier, BackendKind, CommandOutput, DeviceInfo, HardwareProbe,
    HardwareSnapshot, HostFacts, HostInspector, LlamaBinary, ProcessError, ProcessRunner,
    ProbeResult, SystemHost, SystemProcessRunner, TierError, PROBE_DEADLINE,
};
use transly_runtime::scheduler::{
    CancelOutcome, ComputeBackend, FailureClass, IdleOutcome, KvCacheKind, Lease, LeaseState,
    ManualClock, OomDecision, OomFamily, OomStep, OomTracker, Priority, QueueRequest, Resource,
    RestartBudget,
    RestartDecision, RuntimeControl, RuntimeScheduler, SchedulerError, SchedulerEvent, StopError,
    SubmitOutcome, BATCH_PROMOTION, IDLE_TTL, MAX_COMPAT_PROBES_PER_BACKEND, MAX_TRANSITIONS,
    PENDING_STAGE_LIMIT,
};
use uuid::Uuid;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("uuid v7")
}

fn request(priority: Priority, resource: Resource, asset: &Id) -> QueueRequest {
    QueueRequest {
        request_id: id(),
        job_id: id(),
        generation: 1,
        priority,
        resource,
        model_asset_id: asset.clone(),
    }
}

fn granted(outcome: SubmitOutcome) -> (Id, Id) {
    match outcome {
        SubmitOutcome::Granted {
            lease_id,
            request_id,
        } => (lease_id, request_id),
        other => panic!("expected a granted lease, got {other:?}"),
    }
}

fn queued(outcome: SubmitOutcome) -> (Id, usize) {
    match outcome {
        SubmitOutcome::Queued {
            request_id,
            position,
        } => (request_id, position),
        other => panic!("expected a queued request, got {other:?}"),
    }
}

fn release(scheduler: &mut RuntimeScheduler, lease_id: &Id) {
    scheduler.request_stop(lease_id.clone()).expect("known lease");
    scheduler
        .confirm_stopped(lease_id.clone())
        .expect("confirmed stop releases");
}

#[derive(Default)]
struct RecordingControl {
    calls: Vec<Lease>,
    fail: bool,
}

impl RuntimeControl for RecordingControl {
    fn stop_and_wait(&mut self, lease: &Lease) -> Result<(), StopError> {
        self.calls.push(lease.clone());
        if self.fail {
            Err(StopError::StillRunning)
        } else {
            Ok(())
        }
    }
}

fn fake_runner(entries: Vec<(&str, Vec<&str>, CommandOutput)>) -> FakeRunner {
    let mut responses = HashMap::new();
    for (program, args, output) in entries {
        responses.insert(command_key(program, &args), output);
    }
    FakeRunner { responses }
}

fn command_key(program: &str, args: &[&str]) -> String {
    format!("{program} {}", args.join(" "))
}

struct FakeRunner {
    responses: HashMap<String, CommandOutput>,
}

impl ProcessRunner for FakeRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        _deadline: Duration,
    ) -> Result<CommandOutput, ProcessError> {
        let key = command_key(&program.display().to_string(), args);
        self.responses
            .get(&key)
            .cloned()
            .ok_or_else(|| ProcessError::Spawn(format!("no fake response for {key}")))
    }
}

fn output(stdout: &str, stderr: &str) -> CommandOutput {
    CommandOutput {
        status: Some(0),
        timed_out: false,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

fn timed_out_output() -> CommandOutput {
    CommandOutput {
        status: None,
        timed_out: true,
        stdout: String::new(),
        stderr: String::new(),
    }
}

struct FixedHost {
    physical_ram_bytes: Option<u64>,
    available_ram_bytes: Option<u64>,
    cpu_features: Vec<String>,
}

impl HostInspector for FixedHost {
    fn inspect(&self) -> HostFacts {
        HostFacts {
            os: "macos".to_owned(),
            arch: "aarch64".to_owned(),
            physical_ram_bytes: self.physical_ram_bytes,
            available_ram_bytes: self.available_ram_bytes,
            cpu_features: self.cpu_features.clone(),
            diagnostics: Vec::new(),
        }
    }
}

fn device(backend: BackendKind, dedicated: Option<u64>, effective: u64) -> DeviceInfo {
    DeviceInfo {
        stable_device_id: format!("{}:test", backend.as_str()),
        name: "test device".to_owned(),
        vendor: None,
        driver_version: None,
        backend,
        dedicated_bytes: dedicated,
        budget_bytes: Some(effective),
        usage_bytes: None,
        recommended_working_set_bytes: None,
        effective_budget_bytes: effective,
        probe_result: ProbeResult::Available,
    }
}

fn metal_snapshot(runner: &FakeRunner, host: &FixedHost, binary: &LlamaBinary) -> HardwareSnapshot {
    HardwareProbe::new(binary, runner, host, "build-1").snapshot()
}

// ---------------------------------------------------------------------------
// Queue admission and ordering
// ---------------------------------------------------------------------------

#[test]
fn defaults_match_the_frozen_policy() {
    let clock = Arc::new(ManualClock::new());
    let scheduler = RuntimeScheduler::with_defaults(clock);
    assert_eq!(scheduler.config().queue_capacity, PENDING_STAGE_LIMIT);
    assert_eq!(scheduler.config().batch_promotion, BATCH_PROMOTION);
    assert_eq!(scheduler.config().idle_ttl, IDLE_TTL);
    assert_eq!(PENDING_STAGE_LIMIT, 64);
    assert_eq!(BATCH_PROMOTION, Duration::from_secs(30));
    assert_eq!(IDLE_TTL, Duration::from_secs(900));
    assert_eq!(scheduler.pending_capacity(), 64);
}

#[test]
fn one_gpu_slot_and_one_cpu_heavy_slot_grant_together() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (gpu_lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (cpu_lease, _) = granted(
        scheduler
            .submit(request(
                Priority::Interactive,
                Resource::CpuHeavy,
                &asset,
            ))
            .expect("submit"),
    );
    assert_ne!(gpu_lease, cpu_lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| lease.resource),
        Some(Resource::Gpu)
    );
    assert_eq!(
        scheduler
            .active_lease(Resource::CpuHeavy)
            .map(|lease| lease.resource),
        Some(Resource::CpuHeavy)
    );

    let (third, _) = queued(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    assert_eq!(scheduler.pending_len(), 1);
    assert!(scheduler.is_queued(&third));
}

#[test]
fn sixty_fifth_pending_stage_is_queue_full_without_dropping_the_unit() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (active_lease, active_request) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    assert_eq!(scheduler.pending_len(), 0);

    let mut queued_ids = Vec::new();
    for _ in 0..64 {
        let (request_id, _) = queued(
            scheduler
                .submit(request(Priority::Realtime, Resource::Gpu, &asset))
                .expect("submit"),
        );
        queued_ids.push(request_id);
    }
    assert_eq!(scheduler.pending_len(), 64);

    let rejected = request(Priority::Interactive, Resource::Gpu, &asset);
    let rejected_id = rejected.request_id.clone();
    assert_eq!(
        scheduler.submit(rejected).expect("submit"),
        SubmitOutcome::QueueFull {
            request_id: rejected_id.clone()
        }
    );

    // The rejection changed nothing: the active lease and every queued unit
    // survive, and the caller may resubmit the same Segment later.
    assert_eq!(scheduler.pending_len(), 64);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.lease_id),
        Some(&active_lease)
    );
    assert_eq!(
        scheduler.active_request_ids(),
        vec![active_request]
    );
    assert!(!scheduler.is_queued(&rejected_id));
    for request_id in &queued_ids {
        assert!(scheduler.is_queued(request_id));
    }

    release(&mut scheduler, &active_lease);
    assert_eq!(scheduler.pending_len(), 63);
    let (accepted, _) = queued(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    assert!(scheduler.is_queued(&accepted));
}

#[test]
fn same_priority_is_first_in_first_out() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (first, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (second, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );

    release(&mut scheduler, &lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&first)
    );

    let first_lease = scheduler
        .active_lease(Resource::Gpu)
        .expect("granted")
        .lease_id
        .clone();
    release(&mut scheduler, &first_lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&second)
    );
}

#[test]
fn interactive_outranks_realtime_batch_and_prewarm() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (batch, _) = queued(
        scheduler
            .submit(request(Priority::Batch, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (realtime, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (prewarm, _) = queued(
        scheduler
            .submit(request(Priority::Prewarm, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (interactive, _) = queued(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );

    release(&mut scheduler, &lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&interactive)
    );
    let lease = scheduler.active_lease(Resource::Gpu).expect("granted").lease_id.clone();
    release(&mut scheduler, &lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&realtime)
    );
    let lease = scheduler.active_lease(Resource::Gpu).expect("granted").lease_id.clone();
    release(&mut scheduler, &lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&batch)
    );
    let lease = scheduler.active_lease(Resource::Gpu).expect("granted").lease_id.clone();
    release(&mut scheduler, &lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&prewarm)
    );
}

#[test]
fn prewarm_never_preempts_an_active_request() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (active_lease, active_request) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (prewarm, _) = queued(
        scheduler
            .submit(request(Priority::Prewarm, Resource::Gpu, &asset))
            .expect("submit"),
    );

    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&active_request)
    );
    assert_eq!(
        scheduler.lease_state(&active_lease),
        Some(LeaseState::Starting)
    );

    let (realtime, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );

    release(&mut scheduler, &active_lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&realtime),
        "prewarm must lose to pending realtime work"
    );
    assert!(scheduler.is_queued(&prewarm));
}

#[test]
fn batch_waiting_thirty_seconds_is_promoted_and_keeps_enqueue_order() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();

    let (active_lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (batch, _) = queued(
        scheduler
            .submit(request(Priority::Batch, Resource::Gpu, &asset))
            .expect("submit"),
    );

    clock.advance(Duration::from_secs(20));
    let (interactive, _) = queued(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );

    clock.advance(Duration::from_secs(9));
    let events = scheduler.tick();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SchedulerEvent::BatchPromoted { .. })),
        "29 seconds is not enough aging"
    );

    clock.advance(Duration::from_secs(1));
    let events = scheduler.tick();
    assert!(events.iter().any(|event| matches!(
        event,
        SchedulerEvent::BatchPromoted { request_id, waited }
            if *request_id == batch && *waited >= Duration::from_secs(30)
    )));

    release(&mut scheduler, &active_lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&batch),
        "promoted batch keeps its original enqueue time and now outranks the later interactive request"
    );
    assert!(scheduler.is_queued(&interactive));
}

#[test]
fn batch_below_thirty_seconds_stays_behind_interactive() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();

    let (active_lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (batch, _) = queued(
        scheduler
            .submit(request(Priority::Batch, Resource::Gpu, &asset))
            .expect("submit"),
    );
    clock.advance(Duration::from_secs(20));
    let (interactive, _) = queued(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    clock.advance(Duration::from_secs(9));

    release(&mut scheduler, &active_lease);
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&interactive)
    );
    assert!(scheduler.is_queued(&batch));
}

#[test]
fn cancelling_a_queued_request_removes_only_that_request() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (active_lease, active_request) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (first, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (second, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (third, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );

    assert_eq!(
        scheduler.cancel(second.clone()),
        CancelOutcome::Queued {
            request_id: second.clone()
        }
    );
    assert_eq!(scheduler.pending_len(), 2);
    assert!(scheduler.is_queued(&first));
    assert!(!scheduler.is_queued(&second));
    assert!(scheduler.is_queued(&third));
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&active_request)
    );
    assert_eq!(scheduler.lease_state(&active_lease), Some(LeaseState::Starting));

    let missing = id();
    assert_eq!(
        scheduler.cancel(missing.clone()),
        CancelOutcome::NotFound {
            request_id: missing
        }
    );
}

#[test]
fn cancelling_active_keeps_the_slot_until_the_child_is_confirmed_stopped() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (active_lease, active_request) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (next, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );

    match scheduler.cancel(active_request.clone()) {
        CancelOutcome::Active { request_id, lease } => {
            assert_eq!(request_id, active_request);
            assert_eq!(lease.lease_id, active_lease);
        }
        other => panic!("expected active cancellation, got {other:?}"),
    }
    assert_eq!(
        scheduler.lease_state(&active_lease),
        Some(LeaseState::Stopping)
    );
    assert!(
        scheduler.active_lease(Resource::Gpu).is_some(),
        "the slot is still held before confirmation"
    );
    assert!(scheduler.is_queued(&next));

    scheduler
        .confirm_stopped(active_lease)
        .expect("confirmed stop releases");
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&next)
    );
}

#[test]
fn stop_request_alone_does_not_release_the_slot() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock);
    let asset = id();

    let (lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    let (queued_request, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );

    assert_eq!(
        scheduler.confirm_stopped(lease.clone()),
        Err(SchedulerError::StopNotRequested(lease.clone())),
        "an active lease cannot be released before a stop request"
    );

    scheduler.request_stop(lease.clone()).expect("known lease");
    assert_eq!(scheduler.lease_state(&lease), Some(LeaseState::Stopping));
    assert!(scheduler.active_lease(Resource::Gpu).is_some());
    assert!(scheduler.is_queued(&queued_request));

    let unknown = id();
    assert_eq!(
        scheduler.confirm_stopped(unknown.clone()),
        Err(SchedulerError::UnknownLease(unknown))
    );
    scheduler.confirm_stopped(lease).expect("confirmed");
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.request_id),
        Some(&queued_request)
    );
}

// ---------------------------------------------------------------------------
// Idle TTL
// ---------------------------------------------------------------------------

#[test]
fn idle_ttl_invokes_the_stop_and_wait_callback_before_releasing() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();
    let mut control = RecordingControl::default();

    let (lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    scheduler.mark_active(lease.clone()).expect("active");

    clock.advance(Duration::from_secs(899));
    assert!(scheduler.expire_idle(&mut control).is_empty());
    assert!(control.calls.is_empty());
    assert!(scheduler.active_lease(Resource::Gpu).is_some());

    clock.advance(Duration::from_secs(1));
    assert_eq!(
        scheduler.expire_idle(&mut control),
        vec![IdleOutcome::Stopped {
            lease_id: lease.clone()
        }]
    );
    assert_eq!(control.calls.len(), 1);
    assert_eq!(control.calls[0].lease_id, lease);
    assert!(
        scheduler.active_lease(Resource::Gpu).is_none(),
        "the lease is released only after the callback confirmed the stop"
    );
    let events = scheduler.take_events();
    assert!(events
        .iter()
        .any(|event| matches!(event, SchedulerEvent::IdleExpired { .. })));
    assert!(events
        .iter()
        .any(|event| matches!(event, SchedulerEvent::Released { .. })));
}

#[test]
fn idle_stop_failure_keeps_the_lease_and_does_not_fake_release() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();
    let mut control = RecordingControl {
        calls: Vec::new(),
        fail: true,
    };

    let (lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    scheduler.mark_active(lease.clone()).expect("active");
    clock.advance(Duration::from_secs(900));

    match scheduler.expire_idle(&mut control).as_slice() {
        [IdleOutcome::StopFailed { lease_id, .. }] => assert_eq!(lease_id, &lease),
        other => panic!("expected a stop failure, got {other:?}"),
    }
    assert_eq!(scheduler.lease_state(&lease), Some(LeaseState::Stopping));
    assert!(scheduler.active_lease(Resource::Gpu).is_some());
    assert_eq!(
        scheduler.active_lease(Resource::Gpu).map(|lease| &lease.lease_id),
        Some(&lease)
    );
}

#[test]
fn activity_and_pending_work_prevent_idle_expiry() {
    let clock = Arc::new(ManualClock::new());
    let mut scheduler = RuntimeScheduler::with_defaults(clock.clone());
    let asset = id();
    let mut control = RecordingControl::default();

    let (lease, _) = granted(
        scheduler
            .submit(request(Priority::Interactive, Resource::Gpu, &asset))
            .expect("submit"),
    );
    scheduler.mark_active(lease.clone()).expect("active");

    clock.advance(Duration::from_secs(800));
    scheduler.touch(lease.clone()).expect("known lease");
    clock.advance(Duration::from_secs(100));
    assert!(scheduler.expire_idle(&mut control).is_empty());

    // A queued stage keeps the runtime alive even after the TTL elapses.
    let (queued_request, _) = queued(
        scheduler
            .submit(request(Priority::Realtime, Resource::Gpu, &asset))
            .expect("submit"),
    );
    clock.advance(Duration::from_secs(900));
    assert!(scheduler.expire_idle(&mut control).is_empty());
    assert!(scheduler.is_queued(&queued_request));
    assert!(control.calls.is_empty());
}

// ---------------------------------------------------------------------------
// Crash budget
// ---------------------------------------------------------------------------

#[test]
fn ordinary_crash_restarts_twice_then_trips_the_breaker() {
    let mut budget = RestartBudget::with_defaults();
    let key = "qwen3-8b-q4_k_m";

    assert_eq!(
        budget.record_failure(key, Duration::ZERO, FailureClass::Ordinary),
        RestartDecision::Restart {
            attempt: 1,
            delay: Duration::from_secs(1)
        }
    );
    assert_eq!(
        budget.record_failure(
            key,
            Duration::from_secs(1),
            FailureClass::Ordinary
        ),
        RestartDecision::Restart {
            attempt: 2,
            delay: Duration::from_secs(2)
        }
    );
    assert_eq!(
        budget.record_failure(
            key,
            Duration::from_secs(3),
            FailureClass::Ordinary
        ),
        RestartDecision::Exhausted { failures: 3 }
    );
}

#[test]
fn deterministic_failures_never_restart_and_do_not_consume_budget() {
    let mut budget = RestartBudget::with_defaults();
    let key = "manual-import";
    assert_eq!(
        budget.record_failure(key, Duration::ZERO, FailureClass::Deterministic),
        RestartDecision::Fatal
    );
    assert_eq!(budget.failures_in_window(key, Duration::ZERO), 0);
    assert_eq!(
        budget.record_failure(key, Duration::ZERO, FailureClass::Ordinary),
        RestartDecision::Restart {
            attempt: 1,
            delay: Duration::from_secs(1)
        }
    );
}

#[test]
fn rolling_window_and_stable_survival_clear_old_failures() {
    let mut budget = RestartBudget::with_defaults();
    let key = "qwen3-4b-q4_k_m";

    assert!(matches!(
        budget.record_failure(key, Duration::ZERO, FailureClass::Ordinary),
        RestartDecision::Restart { attempt: 1, .. }
    ));
    assert!(matches!(
        budget.record_failure(
            key,
            Duration::from_secs(301),
            FailureClass::Ordinary
        ),
        RestartDecision::Restart { attempt: 1, .. }
    ));

    budget.record_survival(key, Duration::from_secs(299));
    assert_eq!(
        budget.failures_in_window(key, Duration::from_secs(301)),
        1,
        "survival below five minutes changes nothing"
    );
    budget.record_survival(key, Duration::from_secs(300));
    assert_eq!(
        budget.failures_in_window(key, Duration::from_secs(301)),
        0
    );
}

// ---------------------------------------------------------------------------
// OOM chain
// ---------------------------------------------------------------------------

#[test]
fn oom_chain_tries_each_config_once_and_stops_after_five_transitions() {
    let mut tracker = OomTracker::new(OomStep::S0);
    let mut seen = Vec::new();

    for expected in [OomStep::S1, OomStep::S2, OomStep::S3, OomStep::S4, OomStep::S5] {
        let decision = tracker.on_failure(false, |_| true);
        match decision {
            OomDecision::Lowered {
                to,
                candidate,
                transitions_used,
                ..
            } => {
                assert_eq!(to, expected);
                assert_eq!(candidate.step, expected);
                assert_eq!(transitions_used, seen.len() as u8 + 1);
                seen.push(to);
            }
            other => panic!("expected a lowered config, got {other:?}"),
        }
    }
    assert_eq!(seen.len(), 5);
    assert_eq!(tracker.transitions_used(), MAX_TRANSITIONS);

    assert_eq!(
        tracker.on_failure(false, |_| true),
        OomDecision::Exhausted {
            candidate: OomStep::S5.candidate()
        }
    );
}

#[test]
fn oom_after_partial_output_interrupts_instead_of_retrying() {
    let mut tracker = OomTracker::new(OomStep::S0);
    assert_eq!(
        tracker.on_failure(true, |_| true),
        OomDecision::Interrupted {
            candidate: OomStep::S0.candidate()
        }
    );
    assert_eq!(tracker.current_step(), OomStep::S0);
    assert_eq!(tracker.transitions_used(), 0);
}

#[test]
fn oom_with_missing_asset_pauses_without_consuming_the_transition() {
    let mut tracker = OomTracker::new(OomStep::S0);
    assert!(matches!(
        tracker.on_failure(false, |_| true),
        OomDecision::Lowered {
            to: OomStep::S1,
            ..
        }
    ));

    match tracker.on_failure(false, |candidate| candidate.step != OomStep::S2) {
        OomDecision::MissingModel { candidate } => {
            assert_eq!(candidate.step, OomStep::S2);
            assert_eq!(candidate.model_manifest_id, "qwen3-8b-q4_k_s");
        }
        other => panic!("expected waiting_input, got {other:?}"),
    }
    assert_eq!(tracker.current_step(), OomStep::S1);
    assert_eq!(tracker.transitions_used(), 1);

    assert!(matches!(
        tracker.on_failure(false, |_| true),
        OomDecision::Lowered {
            to: OomStep::S2,
            transitions_used: 2,
            ..
        }
    ));
}

#[test]
fn missing_first_candidate_never_downloads_or_swaps_silently() {
    let mut tracker = OomTracker::new(OomStep::S0);
    match tracker.on_failure(false, |_| false) {
        OomDecision::MissingModel { candidate } => {
            assert_eq!(candidate.step, OomStep::S1);
            assert_eq!(candidate.backend, ComputeBackend::Gpu);
        }
        other => panic!("expected waiting_input, got {other:?}"),
    }
    assert_eq!(tracker.transitions_used(), 0);
    assert_eq!(tracker.current_step(), OomStep::S0);
}

#[test]
fn non_qwen_models_are_never_silently_replaced_by_the_qwen_chain() {
    let mut tracker = OomTracker::for_family(OomFamily::Other, OomStep::S0);
    let mut asset_checks = 0;
    assert_eq!(
        tracker.on_failure(false, |_| {
            asset_checks += 1;
            true
        }),
        OomDecision::ProfileChangeRequired
    );
    assert_eq!(asset_checks, 0);
    assert_eq!(tracker.transitions_used(), 0);
    assert_eq!(tracker.current_step(), OomStep::S0);
}

#[test]
fn compatibility_probe_is_limited_per_backend_and_counts_against_the_budget() {
    assert_eq!(MAX_COMPAT_PROBES_PER_BACKEND, 1);
    let mut tracker = OomTracker::new(OomStep::S0);
    assert!(tracker.try_compat_probe(ComputeBackend::Gpu));
    assert!(!tracker.try_compat_probe(ComputeBackend::Gpu));
    assert!(tracker.try_compat_probe(ComputeBackend::Cpu));
    assert_eq!(tracker.transitions_used(), 2);

    let mut tracker = OomTracker::new(OomStep::S0);
    for _ in 0..4 {
        assert!(matches!(
            tracker.on_failure(false, |_| true),
            OomDecision::Lowered { .. }
        ));
    }
    assert_eq!(tracker.transitions_used(), 4);
    assert!(tracker.try_compat_probe(ComputeBackend::Gpu));
    assert!(!tracker.try_compat_probe(ComputeBackend::Cpu));
    assert!(matches!(
        tracker.on_failure(false, |_| true),
        OomDecision::Exhausted { .. }
    ));
}

// ---------------------------------------------------------------------------
// Hardware parsing and snapshot
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[test]
fn system_host_reads_real_macos_memory() {
    let runner = SystemProcessRunner;
    let host = SystemHost::new(&runner);
    let facts = host.inspect();
    assert_eq!(facts.os, "macos");
    let physical = facts
        .physical_ram_bytes
        .expect("sysctl hw.memsize must answer on macOS");
    assert!(physical >= 2 * GIB);
    let available = facts
        .available_ram_bytes
        .expect("vm_stat must answer on macOS");
    assert!(available > 0, "reclaimable pages must be measured");
    assert!(available <= physical, "available exceeds physical RAM");
}

#[test]
fn binary_probe_deadline_is_frozen_at_ten_seconds() {
    assert_eq!(PROBE_DEADLINE, Duration::from_secs(10));
}

#[test]
fn device_listing_parses_backend_device_and_memory() {
    let devices = parse_device_listing(
        "Available devices:\n  CUDA0: NVIDIA GeForce RTX 4090 (24564 MiB, 23500 MiB free)\n",
        "",
    );
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].backend, BackendKind::Cuda);
    assert_eq!(devices[0].name, "NVIDIA GeForce RTX 4090");
    assert_eq!(devices[0].total_bytes, Some(24_564 * MIB));
    assert_eq!(devices[0].free_bytes, Some(23_500 * MIB));

    let devices = parse_device_listing(
        "Available devices:\n  Vulkan0: AMD Radeon RX 7900 XTX (24560 MiB, 24300 MiB free)\n  CPU: AMD Ryzen 9 7950X\n",
        "",
    );
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].backend, BackendKind::Vulkan);
    assert_eq!(devices[1].backend, BackendKind::Cpu);
    assert_eq!(devices[1].free_bytes, None);
}

#[test]
fn stdout_listing_wins_and_stderr_only_devices_are_not_double_counted() {
    let devices = parse_device_listing(
        "Available devices:\n  CUDA0: NVIDIA GeForce RTX 4090 (24564 MiB, 23500 MiB free)\n",
        "ggml_cuda_init: found 1 CUDA devices:\n  Device 0: NVIDIA GeForce RTX 4090, compute capability 8.9, VMM: yes\n",
    );
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].backend, BackendKind::Cuda);
    assert_eq!(devices[0].free_bytes, Some(23_500 * MIB));

    let devices = parse_device_listing(
        "",
        "ggml_cuda_init: found 1 CUDA devices:\n  Device 0: NVIDIA GeForce RTX 4090, compute capability 8.9, VMM: yes\n",
    );
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].backend, BackendKind::Cuda);
    assert_eq!(devices[0].free_bytes, None);
}

#[test]
fn metal_init_logs_supply_name_and_recommended_working_set() {
    let devices = parse_device_listing(
        "Available devices:\n  Metal0: Apple M3 Pro (36864 MiB, 36000 MiB free)\n",
        "ggml_metal_init: found device: Apple M3 Pro\n\
         ggml_metal_init: recommendedMaxWorkingSetSize = 25769.84 MB\n",
    );
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].backend, BackendKind::Metal);
    assert_eq!(devices[0].name, "Apple M3 Pro");
    assert_eq!(devices[0].free_bytes, Some(36_000 * MIB));
    let expected = (25_769.84_f64 * MIB as f64) as u64;
    assert_eq!(devices[0].recommended_working_set_bytes, Some(expected));
}

#[test]
fn version_and_vm_stat_parsers_read_real_shapes() {
    assert_eq!(
        parse_version("llama-server version 3608 (9a3d5b2f)\n"),
        Some("3608 (9a3d5b2f)".to_owned())
    );
    assert_eq!(parse_version("version: 6426\n"), Some("6426".to_owned()));
    assert_eq!(parse_version("   \n"), None);

    assert_eq!(parse_sysctl_u64("17179869184\n"), Some(17_179_869_184));

    let stats = parse_vm_stat(
        "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
         Pages free:                               1000.\n\
         Pages active:                             5000.\n\
         Pages inactive:                           2000.\n\
         Pages speculative:                         500.\n\
         Pages wired down:                         3000.\n",
    )
    .expect("vm_stat sample");
    assert_eq!(stats.page_size_bytes, 16_384);
    assert_eq!(stats.pages_free, 1000);
    assert_eq!(stats.pages_inactive, 2000);
    assert_eq!(stats.pages_speculative, 500);
    assert_eq!(stats.available_bytes(), 3500 * 16_384);
}

#[test]
fn metal_snapshot_uses_measured_budget_and_maps_to_catalog_tier() {
    let runner = fake_runner(vec![
        (
            "/bundle/runtime/llama/metal/llama-server",
            vec!["--version"],
            output("version: 6426 (abc123)\n", ""),
        ),
        (
            "/bundle/runtime/llama/metal/llama-server",
            vec!["--list-devices"],
            output(
                "Available devices:\n  Metal0: Apple M3 Pro (36864 MiB, 36000 MiB free)\n",
                "ggml_metal_init: found device: Apple M3 Pro\n\
                 ggml_metal_init: recommendedMaxWorkingSetSize = 25769.84 MB\n",
            ),
        ),
    ]);
    let host = FixedHost {
        physical_ram_bytes: Some(24 * GIB),
        available_ram_bytes: Some(12 * GIB),
        cpu_features: vec!["NEON".to_owned()],
    };
    let binary = LlamaBinary::new("/bundle/runtime/llama/metal/llama-server");
    let snapshot = metal_snapshot(&runner, &host, &binary);

    assert_eq!(snapshot.probe, ProbeResult::Available);
    assert_eq!(snapshot.os, "macos");
    assert_eq!(snapshot.arch, "aarch64");
    assert_eq!(snapshot.physical_ram_bytes, Some(24 * GIB));
    assert_eq!(snapshot.available_ram_bytes, Some(12 * GIB));
    assert_eq!(snapshot.devices.len(), 1);
    let device = &snapshot.devices[0];
    assert_eq!(device.backend, BackendKind::Metal);
    assert_eq!(device.probe_result, ProbeResult::Available);
    assert_eq!(
        device.dedicated_bytes, None,
        "unified memory is not a dedicated VRAM budget"
    );
    assert_eq!(device.budget_bytes, Some(36_000 * MIB));
    assert_eq!(device.usage_bytes, Some(864 * MIB));
    assert_eq!(
        device.recommended_working_set_bytes,
        Some((25_769.84_f64 * MIB as f64) as u64)
    );
    assert_eq!(
        device.effective_budget_bytes,
        10 * GIB,
        "min(36000 MiB, 12 GiB) - 2 GiB"
    );

    let tier = snapshot.translation_tier().expect("S0 fits");
    assert_eq!(tier.step, OomStep::S0);
    assert_eq!(tier.candidate.model_manifest_id, "qwen3-8b-q4_k_m");
    assert_eq!(tier.candidate.context_tokens, 16_384);
    assert_eq!(tier.effective_gpu_budget_bytes, 10 * GIB);

    let again = metal_snapshot(&runner, &host, &binary);
    assert_eq!(snapshot.fingerprint, again.fingerprint);
    let other_build =
        HardwareProbe::new(&binary, &runner, &host, "build-2").snapshot();
    assert_ne!(snapshot.fingerprint, other_build.fingerprint);
}

#[test]
fn cpu_only_snapshot_lands_on_the_final_oom_row() {
    let runner = fake_runner(vec![
        (
            "/bundle/runtime/llama/cpu/llama-server",
            vec!["--version"],
            output("version: 6426\n", ""),
        ),
        (
            "/bundle/runtime/llama/cpu/llama-server",
            vec!["--list-devices"],
            output(
                "Available devices:\n  CPU: AMD Ryzen 9 7950X\n",
                "",
            ),
        ),
    ]);
    let host = FixedHost {
        physical_ram_bytes: Some(8 * GIB),
        available_ram_bytes: Some(6 * GIB),
        cpu_features: vec!["AVX2".to_owned()],
    };
    let binary = LlamaBinary::new("/bundle/runtime/llama/cpu/llama-server");
    let snapshot = metal_snapshot(&runner, &host, &binary);

    assert_eq!(snapshot.probe, ProbeResult::Available);
    assert_eq!(snapshot.devices[0].backend, BackendKind::Cpu);
    assert_eq!(snapshot.devices[0].effective_budget_bytes, 0);
    let tier = snapshot.translation_tier().expect("CPU row fits");
    assert_eq!(tier.step, OomStep::S5);
    assert_eq!(tier.candidate.model_manifest_id, "qwen3-4b-q4_k_m");
    assert_eq!(
        tier.candidate.kv_cache,
        KvCacheKind::F16
    );
    assert_eq!(
        tier.candidate.backend,
        ComputeBackend::Cpu
    );
}

#[test]
fn absent_or_timed_out_binary_is_reported_without_fake_devices() {
    let host = FixedHost {
        physical_ram_bytes: Some(16 * GIB),
        available_ram_bytes: Some(10 * GIB),
        cpu_features: Vec::new(),
    };
    let binary = LlamaBinary::new("/missing/llama-server");

    let absent = metal_snapshot(&fake_runner(Vec::new()), &host, &binary);
    assert_eq!(absent.probe, ProbeResult::MissingRuntime);
    assert!(absent.devices.is_empty());
    assert!(!absent.diagnostics.is_empty());
    assert_eq!(absent.translation_tier(), Err(TierError::ProbeIncomplete));

    let timed_out = fake_runner(vec![
        (
            "/missing/llama-server",
            vec!["--version"],
            timed_out_output(),
        ),
        (
            "/missing/llama-server",
            vec!["--list-devices"],
            timed_out_output(),
        ),
    ]);
    let timed_out = metal_snapshot(&timed_out, &host, &binary);
    assert_eq!(timed_out.probe, ProbeResult::Failed);
    assert!(timed_out.devices.is_empty());
    assert_eq!(timed_out.translation_tier(), Err(TierError::ProbeIncomplete));
}

#[test]
fn tier_table_matches_measured_budget_rows() {
    // Row 0: Metal with enough unified RAM and budget.
    let tier = select_translation_tier(
        24 * GIB,
        12 * GIB,
        &[device(BackendKind::Metal, Some(40 * GIB), 10 * GIB)],
    )
    .expect("row 0");
    assert_eq!(tier.step, OomStep::S0);

    // Row 1: discrete GPU with 8 GiB nominal and 6 GiB effective budget.
    let tier = select_translation_tier(
        16 * GIB,
        8 * GIB,
        &[device(BackendKind::Vulkan, Some(8 * GIB), 6 * GIB)],
    )
    .expect("row 1");
    assert_eq!(tier.step, OomStep::S1);

    // Row 4: small GPU budget but enough host memory.
    let tier = select_translation_tier(
        8 * GIB,
        5 * GIB,
        &[device(BackendKind::Cuda, Some(4 * GIB), 4 * GIB)],
    )
    .expect("row 4");
    assert_eq!(tier.step, OomStep::S4);

    // Row 5: no GPU.
    let tier = select_translation_tier(
        8 * GIB,
        5 * GIB,
        &[device(BackendKind::Cpu, None, 0)],
    )
    .expect("row 5");
    assert_eq!(tier.step, OomStep::S5);

    // Below the host minimum.
    assert_eq!(
        select_translation_tier(4 * GIB, 4 * GIB, &[device(BackendKind::Cpu, None, 0)]),
        Err(TierError::InsufficientMemory)
    );
}

#[test]
fn effective_budget_reserves_system_headroom_per_backend() {
    assert_eq!(
        effective_budget_bytes(BackendKind::Metal, Some(10 * GIB), Some(9 * GIB)),
        7 * GIB
    );
    assert_eq!(
        effective_budget_bytes(BackendKind::Vulkan, Some(10 * GIB), None),
        10 * GIB - 512 * MIB
    );
    assert_eq!(
        effective_budget_bytes(BackendKind::Cpu, Some(10 * GIB), Some(9 * GIB)),
        0
    );
    assert_eq!(
        effective_budget_bytes(BackendKind::Metal, Some(1 * GIB), Some(1 * GIB)),
        0,
        "negative budgets clamp to zero"
    );
}

#[test]
fn real_process_runner_kills_a_child_past_its_deadline() {
    let runner = SystemProcessRunner;
    let started = Instant::now();
    let stuck = runner
        .run(Path::new("/bin/sleep"), &["5"], Duration::from_millis(200))
        .expect("spawn /bin/sleep");
    assert!(stuck.timed_out);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the deadline must kill and wait, not sleep through the child"
    );

    let done = runner
        .run(Path::new("/bin/echo"), &["hello"], Duration::from_secs(2))
        .expect("spawn /bin/echo");
    assert_eq!(done.status, Some(0));
    assert!(!done.timed_out);
    assert!(done.stdout.contains("hello"));
}

#[test]
fn probe_system_never_invents_ram_or_devices() {
    let runner = fake_runner(Vec::new());
    let binary = LlamaBinary::new("/missing/llama-server");
    let snapshot = probe_system(&binary, &runner, "build-1");
    assert_eq!(snapshot.probe, ProbeResult::MissingRuntime);
    assert!(snapshot.devices.is_empty());
    assert!(snapshot.diagnostics.iter().any(|line| line.contains("--version")));
    assert_eq!(snapshot.translation_tier(), Err(TierError::ProbeIncomplete));
}

// Keep the unused-import checker honest about request shape types.
#[test]
fn queue_request_shape_is_typed() {
    let request = request(Priority::Batch, Resource::CpuHeavy, &id());
    assert_eq!(request.generation, 1);
    assert_eq!(request.resource, Resource::CpuHeavy);
    assert_eq!(request.priority.as_str(), "batch");
}
