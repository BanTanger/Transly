//! Shared scheduler vocabulary: priorities, resources, requests, leases and the
//! child-process control the scheduler is allowed to demand.
//!
//! Identity follows `docs/design/15-data-model.md`: request, job and lease ids
//! are canonical [`Id`]s. `generation` is the canonical Job generation, not a
//! process generation.

use std::time::Duration;
use transly_core::Id;

/// Execution priority from `docs/design/16-model-manager.md` §7.
///
/// `Interactive` is served first, then `Realtime`, then `Batch`, then
/// `Prewarm`. A waiting batch request is temporarily promoted to `Interactive`
/// after the configured aging delay, keeping its original enqueue time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Interactive,
    Realtime,
    Batch,
    Prewarm,
}

impl Priority {
    /// Lower rank wins. Ordering is explicit so the declaration order of the
    /// enum cannot change policy by accident.
    pub fn rank(self) -> u8 {
        match self {
            Priority::Interactive => 0,
            Priority::Realtime => 1,
            Priority::Batch => 2,
            Priority::Prewarm => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Priority::Interactive => "interactive",
            Priority::Realtime => "realtime",
            Priority::Batch => "batch",
            Priority::Prewarm => "prewarm",
        }
    }
}

/// The two execution slots. One GPU-heavy lease covers LLM, GPU ASR, GPU OCR
/// and LaMa. The CPU-heavy slot is separate so ASR/OCR and a CPU LLM cannot each
/// saturate every core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Resource {
    Gpu,
    CpuHeavy,
}

impl Resource {
    pub fn as_str(self) -> &'static str {
        match self {
            Resource::Gpu => "gpu",
            Resource::CpuHeavy => "cpu_heavy",
        }
    }
}

/// One pending or granted execution request. Building a request does not grant
/// a lease; [`crate::scheduler::RuntimeScheduler::submit`] decides that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueRequest {
    pub request_id: Id,
    pub job_id: Id,
    pub generation: u32,
    pub priority: Priority,
    pub resource: Resource,
    pub model_asset_id: Id,
}

/// Lease shape from `docs/design/16-model-manager.md` §7.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub lease_id: Id,
    pub request_id: Id,
    pub owner_job_id: Id,
    pub generation: u32,
    pub resource: Resource,
    pub model_asset_id: Id,
    pub priority: Priority,
    /// Clock origin at grant time. Relative to the same [`Clock`] origin.
    pub acquired_at: Duration,
}

/// Lifecycle of a granted lease. A lease holds its slot from `Starting` until
/// the caller confirms the child process is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseState {
    /// Granted; the caller is starting the runtime and has not reported healthy.
    Starting,
    /// Runtime is healthy and owns the slot.
    Active,
    /// Stop was requested or idle expiry fired; the slot stays held until
    /// [`crate::scheduler::RuntimeScheduler::confirm_stopped`].
    Stopping,
}

impl LeaseState {
    pub fn as_str(self) -> &'static str {
        match self {
            LeaseState::Starting => "starting",
            LeaseState::Active => "active",
            LeaseState::Stopping => "stopping",
        }
    }
}

/// Result of a submit. `QueueFull` is a normal outcome, not a dropped unit: the
/// caller keeps the Segment and may retry after a slot frees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitOutcome {
    Granted { lease_id: Id, request_id: Id },
    Queued { request_id: Id, position: usize },
    QueueFull { request_id: Id },
}

/// Result of cancelling one request. Queued cancellation removes only that
/// request. Active cancellation marks the lease `Stopping`; the caller closes
/// the stream, stops the child and then confirms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    Queued { request_id: Id },
    Active { request_id: Id, lease: Lease },
    NotFound { request_id: Id },
}

/// Scheduler events. They describe state transitions; they never perform I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchedulerEvent {
    Granted {
        lease_id: Id,
        request_id: Id,
        resource: Resource,
    },
    BatchPromoted {
        request_id: Id,
        waited: Duration,
    },
    CancelledQueued {
        request_id: Id,
    },
    CancelledActive {
        lease_id: Id,
        request_id: Id,
    },
    StopRequested {
        lease_id: Id,
    },
    Released {
        lease_id: Id,
    },
    IdleExpired {
        lease_id: Id,
        idle: Duration,
    },
    StopFailed {
        lease_id: Id,
        reason: String,
    },
}

/// The scheduler never releases a lease on its own. On idle expiry or
/// cancellation it asks the owner to stop and wait for the actual child.
pub trait RuntimeControl {
    /// Stop the runtime child that owns `lease` and wait for the OS process to
    /// exit. Returning `Ok` asserts the child is confirmed gone; the scheduler
    /// then frees the slot.
    fn stop_and_wait(&mut self, lease: &Lease) -> Result<(), StopError>;
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StopError {
    #[error("runtime child is still running")]
    StillRunning,
    #[error("runtime stop failed: {0}")]
    Failed(String),
}

/// Result of one idle sweep. A failure keeps the slot held; the scheduler never
/// pretends memory was released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdleOutcome {
    Stopped { lease_id: Id },
    StopFailed { lease_id: Id, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SchedulerError {
    #[error("request {0} is already queued or leased")]
    DuplicateRequest(Id),
    #[error("generation must be at least 1")]
    InvalidGeneration,
    #[error("lease {0} is unknown")]
    UnknownLease(Id),
    #[error("lease {0} has no stop request; request_stop must precede confirmation")]
    StopNotRequested(Id),
}
