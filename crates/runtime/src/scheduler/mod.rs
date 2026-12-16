//! Local runtime scheduling from `docs/design/16-model-manager.md` §7–§8.
//!
//! One GPU slot, one CPU-heavy slot, a 64-stage pending queue with aging, lease
//! hand-off only after a child stop is confirmed, bounded crash restarts and the
//! fixed OOM conversion chain. Policy has no I/O and no implicit sleeps; time
//! comes from an injectable [`Clock`], and the only stopping side effect is the
//! [`RuntimeControl`] callback.

pub mod clock;
pub mod model;
pub mod oom;
pub mod restart;

mod queue;
mod runtime;

pub use clock::{Clock, ManualClock, SystemClock};
pub use model::{
    CancelOutcome, IdleOutcome, Lease, LeaseState, Priority, QueueRequest, Resource,
    RuntimeControl, SchedulerError, SchedulerEvent, StopError, SubmitOutcome,
};
pub use oom::{
    ComputeBackend, KvCacheKind, OomCandidate, OomDecision, OomFamily, OomStep, OomTracker,
    MAX_COMPAT_PROBES_PER_BACKEND, MAX_TRANSITIONS,
};
pub use queue::PendingQueue;
pub use restart::{FailureClass, RestartBudget, RestartDecision, RestartPolicy};
pub use runtime::{
    RuntimeScheduler, SchedulerConfig, BATCH_PROMOTION, IDLE_TTL, PENDING_STAGE_LIMIT,
};
