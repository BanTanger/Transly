//! The runtime scheduler: one GPU slot, one CPU-heavy slot, a bounded pending
//! queue, aging, lease lifecycle and idle expiry.
//!
//! The scheduler owns policy and bookkeeping only. Starting or stopping a
//! runtime child belongs to the caller; [`RuntimeControl`] is the only way the
//! scheduler can demand an actual stop-and-wait before a lease is freed.

use crate::scheduler::clock::Clock;
use crate::scheduler::model::{
    CancelOutcome, IdleOutcome, Lease, LeaseState, QueueRequest, Resource, RuntimeControl,
    SchedulerError, SchedulerEvent, SubmitOutcome,
};
use crate::scheduler::queue::PendingQueue;
use std::sync::Arc;
use std::time::Duration;
use transly_core::Id;
use uuid::Uuid;

/// Pending-stage cap from `docs/design/16-model-manager.md` §7.
pub const PENDING_STAGE_LIMIT: usize = 64;
/// Batch aging before temporary interactive promotion.
pub const BATCH_PROMOTION: Duration = Duration::from_secs(30);
/// Idle runtime TTL before the process must actually stop.
pub const IDLE_TTL: Duration = Duration::from_secs(900);

/// Admission and timing policy from `docs/design/16-model-manager.md` §7:
/// 64 pending stages, batch promotion after 30 seconds, 900-second idle TTL.
#[derive(Clone, Debug)]
pub struct SchedulerConfig {
    pub queue_capacity: usize,
    pub batch_promotion: Duration,
    pub idle_ttl: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            queue_capacity: PENDING_STAGE_LIMIT,
            batch_promotion: BATCH_PROMOTION,
            idle_ttl: IDLE_TTL,
        }
    }
}

#[derive(Debug)]
struct LeaseRecord {
    lease: Lease,
    state: LeaseState,
    last_activity: Duration,
}

pub struct RuntimeScheduler {
    config: SchedulerConfig,
    clock: Arc<dyn Clock>,
    queue: PendingQueue,
    gpu: Option<LeaseRecord>,
    cpu_heavy: Option<LeaseRecord>,
    events: Vec<SchedulerEvent>,
}

impl RuntimeScheduler {
    pub fn new(config: SchedulerConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            queue: PendingQueue::new(config.queue_capacity),
            config,
            clock,
            gpu: None,
            cpu_heavy: None,
            events: Vec::new(),
        }
    }

    pub fn with_defaults(clock: Arc<dyn Clock>) -> Self {
        Self::new(SchedulerConfig::default(), clock)
    }

    pub fn config(&self) -> &SchedulerConfig {
        &self.config
    }

    /// Submit one execution request.
    ///
    /// A free slot with no better pending request grants immediately; otherwise
    /// the request is queued. A full queue returns [`SubmitOutcome::QueueFull`]
    /// and changes nothing, so the caller can keep its Segment and retry later.
    pub fn submit(&mut self, request: QueueRequest) -> Result<SubmitOutcome, SchedulerError> {
        if request.generation == 0 {
            return Err(SchedulerError::InvalidGeneration);
        }
        if self.queue.contains(&request.request_id)
            || self.lease_record_by_request(&request.request_id).is_some()
        {
            return Err(SchedulerError::DuplicateRequest(request.request_id));
        }

        let now = self.clock.now();

        if self.queue.len() >= self.config.queue_capacity {
            return Ok(SubmitOutcome::QueueFull {
                request_id: request.request_id,
            });
        }

        // New work for the model already loaded on this resource resets the
        // idle TTL. A request for another model must not keep this one alive.
        if let Some(record) = self.slot_mut(request.resource) {
            if record.lease.model_asset_id == request.model_asset_id {
                record.last_activity = now;
            }
        }

        let request_id = request.request_id.clone();
        self.queue.push(request, now);
        self.pump();

        if let Some(record) = self.lease_record_by_request(&request_id) {
            return Ok(SubmitOutcome::Granted {
                lease_id: record.lease.lease_id.clone(),
                request_id,
            });
        }

        let position = self
            .queue
            .position_of(&request_id, now, self.config.batch_promotion)
            .unwrap_or(0);
        Ok(SubmitOutcome::Queued {
            request_id,
            position,
        })
    }

    /// Mark a granted lease healthy. Only a `Starting` lease becomes `Active`;
    /// a stop request wins over a late health report.
    pub fn mark_active(&mut self, lease_id: Id) -> Result<(), SchedulerError> {
        let now = self.clock.now();
        let record = self
            .lease_record_by_id_mut(&lease_id)
            .ok_or(SchedulerError::UnknownLease(lease_id))?;
        if record.state == LeaseState::Starting {
            record.state = LeaseState::Active;
            record.last_activity = now;
        }
        Ok(())
    }

    /// Record runtime activity for an active lease, resetting the idle TTL.
    pub fn touch(&mut self, lease_id: Id) -> Result<(), SchedulerError> {
        let now = self.clock.now();
        let record = self
            .lease_record_by_id_mut(&lease_id)
            .ok_or(SchedulerError::UnknownLease(lease_id))?;
        if record.state != LeaseState::Stopping {
            record.last_activity = now;
        }
        Ok(())
    }

    /// Cancel exactly one request. Queued cancellation removes only that
    /// request. Active cancellation marks the lease `Stopping` and returns it;
    /// the caller closes the stream, stops the child and confirms the stop.
    pub fn cancel(&mut self, request_id: Id) -> CancelOutcome {
        if self.queue.remove(&request_id).is_some() {
            self.events.push(SchedulerEvent::CancelledQueued {
                request_id: request_id.clone(),
            });
            return CancelOutcome::Queued { request_id };
        }

        for resource in [Resource::Gpu, Resource::CpuHeavy] {
            let matched = match self.slot_mut(resource) {
                Some(record) if record.lease.request_id == request_id => {
                    record.state = LeaseState::Stopping;
                    Some(record.lease.clone())
                }
                _ => None,
            };
            if let Some(lease) = matched {
                self.events.push(SchedulerEvent::CancelledActive {
                    lease_id: lease.lease_id.clone(),
                    request_id: request_id.clone(),
                });
                return CancelOutcome::Active { request_id, lease };
            }
        }

        CancelOutcome::NotFound { request_id }
    }

    /// Ask the owner to stop the runtime child. The slot stays held until
    /// [`Self::confirm_stopped`].
    pub fn request_stop(&mut self, lease_id: Id) -> Result<(), SchedulerError> {
        {
            let record = self
                .lease_record_by_id_mut(&lease_id)
                .ok_or_else(|| SchedulerError::UnknownLease(lease_id.clone()))?;
            record.state = LeaseState::Stopping;
        }
        self.events.push(SchedulerEvent::StopRequested { lease_id });
        Ok(())
    }

    /// Confirm the child process is gone and release the slot. This is the only
    /// release path; calling it before the child is actually stopped would be a
    /// caller lie, which is why the public API has no `release` shortcut.
    pub fn confirm_stopped(&mut self, lease_id: Id) -> Result<(), SchedulerError> {
        match self.lease_state(&lease_id) {
            None => return Err(SchedulerError::UnknownLease(lease_id)),
            Some(LeaseState::Stopping) => {}
            Some(_) => return Err(SchedulerError::StopNotRequested(lease_id)),
        }

        let mut released = false;
        for resource in [Resource::Gpu, Resource::CpuHeavy] {
            let matches = self
                .slot(resource)
                .map_or(false, |record| record.lease.lease_id == lease_id);
            if matches {
                self.clear_slot(resource);
                released = true;
                break;
            }
        }
        if !released {
            return Err(SchedulerError::UnknownLease(lease_id));
        }
        self.events.push(SchedulerEvent::Released { lease_id });
        self.pump();
        Ok(())
    }

    /// Stop idle runtimes whose TTL elapsed while the queue is empty.
    ///
    /// The actual callback is invoked and must return `Ok` only after the child
    /// process exited. A failure keeps the lease and the slot; the scheduler
    /// never reports a release it did not observe.
    pub fn expire_idle(&mut self, control: &mut dyn RuntimeControl) -> Vec<IdleOutcome> {
        if !self.queue.is_empty() {
            return Vec::new();
        }

        let now = self.clock.now();
        let ttl = self.config.idle_ttl;
        let mut outcomes = Vec::new();

        for resource in [Resource::Gpu, Resource::CpuHeavy] {
            let idle = match self.slot(resource) {
                Some(record) if record.state != LeaseState::Stopping => {
                    now.saturating_sub(record.last_activity)
                }
                _ => continue,
            };
            if idle < ttl {
                continue;
            }

            let lease = match self.slot_mut(resource) {
                Some(record) => {
                    record.state = LeaseState::Stopping;
                    record.lease.clone()
                }
                None => continue,
            };
            self.events.push(SchedulerEvent::IdleExpired {
                lease_id: lease.lease_id.clone(),
                idle,
            });

            match control.stop_and_wait(&lease) {
                Ok(()) => {
                    self.clear_slot(resource);
                    self.events.push(SchedulerEvent::Released {
                        lease_id: lease.lease_id.clone(),
                    });
                    outcomes.push(IdleOutcome::Stopped {
                        lease_id: lease.lease_id,
                    });
                }
                Err(error) => {
                    let reason = error.to_string();
                    self.events.push(SchedulerEvent::StopFailed {
                        lease_id: lease.lease_id.clone(),
                        reason: reason.clone(),
                    });
                    outcomes.push(IdleOutcome::StopFailed {
                        lease_id: lease.lease_id,
                        reason,
                    });
                }
            }
        }

        if !outcomes.is_empty() {
            self.pump();
        }
        outcomes
    }

    /// Advance batch aging and emit promotion events, then try to grant pending
    /// work for any free slot.
    pub fn tick(&mut self) -> Vec<SchedulerEvent> {
        let now = self.clock.now();
        let promoted = self.queue.promote_due(now, self.config.batch_promotion);
        for (request_id, waited) in promoted {
            self.events
                .push(SchedulerEvent::BatchPromoted { request_id, waited });
        }
        self.pump();
        self.take_events()
    }

    pub fn take_events(&mut self) -> Vec<SchedulerEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn active_lease(&self, resource: Resource) -> Option<&Lease> {
        self.slot(resource).map(|record| &record.lease)
    }

    pub fn lease_state(&self, lease_id: &Id) -> Option<LeaseState> {
        self.lease_record_by_id(lease_id)
            .map(|record| record.state)
    }

    pub fn lease_for_request(&self, request_id: &Id) -> Option<&Lease> {
        self.lease_record_by_request(request_id)
            .map(|record| &record.lease)
    }

    pub fn pending_len(&self) -> usize {
        self.queue.len()
    }

    pub fn pending_capacity(&self) -> usize {
        self.queue.capacity()
    }

    pub fn pending_position(&self, request_id: &Id) -> Option<usize> {
        self.queue.position_of(
            request_id,
            self.clock.now(),
            self.config.batch_promotion,
        )
    }

    pub fn queued_requests(&self) -> Vec<QueueRequest> {
        self.queue.requests()
    }

    pub fn is_queued(&self, request_id: &Id) -> bool {
        self.queue.contains(request_id)
    }

    pub fn active_request_ids(&self) -> Vec<Id> {
        [Resource::Gpu, Resource::CpuHeavy]
            .into_iter()
            .filter_map(|resource| {
                self.slot(resource)
                    .map(|record| record.lease.request_id.clone())
            })
            .collect()
    }

    fn pump(&mut self) {
        let now = self.clock.now();
        let promotion = self.config.batch_promotion;
        loop {
            let mut granted = false;
            for resource in [Resource::Gpu, Resource::CpuHeavy] {
                if self.slot(resource).is_some() {
                    continue;
                }
                let Some(index) = self.queue.best_index(resource, now, promotion) else {
                    continue;
                };
                let entry = self.queue.take(index);
                let lease_id = new_lease_id();
                let lease = Lease {
                    lease_id: lease_id.clone(),
                    request_id: entry.request.request_id.clone(),
                    owner_job_id: entry.request.job_id,
                    generation: entry.request.generation,
                    resource,
                    model_asset_id: entry.request.model_asset_id,
                    priority: entry.request.priority,
                    acquired_at: now,
                };
                let record = LeaseRecord {
                    lease,
                    state: LeaseState::Starting,
                    last_activity: now,
                };
                match resource {
                    Resource::Gpu => self.gpu = Some(record),
                    Resource::CpuHeavy => self.cpu_heavy = Some(record),
                }
                self.events.push(SchedulerEvent::Granted {
                    lease_id,
                    request_id: entry.request.request_id,
                    resource,
                });
                granted = true;
            }
            if !granted {
                break;
            }
        }
    }

    fn slot(&self, resource: Resource) -> Option<&LeaseRecord> {
        match resource {
            Resource::Gpu => self.gpu.as_ref(),
            Resource::CpuHeavy => self.cpu_heavy.as_ref(),
        }
    }

    fn slot_mut(&mut self, resource: Resource) -> Option<&mut LeaseRecord> {
        match resource {
            Resource::Gpu => self.gpu.as_mut(),
            Resource::CpuHeavy => self.cpu_heavy.as_mut(),
        }
    }

    fn clear_slot(&mut self, resource: Resource) {
        match resource {
            Resource::Gpu => self.gpu = None,
            Resource::CpuHeavy => self.cpu_heavy = None,
        }
    }

    fn lease_record_by_id(&self, lease_id: &Id) -> Option<&LeaseRecord> {
        [self.gpu.as_ref(), self.cpu_heavy.as_ref()]
            .into_iter()
            .flatten()
            .find(|record| record.lease.lease_id == *lease_id)
    }

    fn lease_record_by_id_mut(&mut self, lease_id: &Id) -> Option<&mut LeaseRecord> {
        if self
            .gpu
            .as_ref()
            .map_or(false, |record| record.lease.lease_id == *lease_id)
        {
            return self.gpu.as_mut();
        }
        if self
            .cpu_heavy
            .as_ref()
            .map_or(false, |record| record.lease.lease_id == *lease_id)
        {
            return self.cpu_heavy.as_mut();
        }
        None
    }

    fn lease_record_by_request(&self, request_id: &Id) -> Option<&LeaseRecord> {
        [self.gpu.as_ref(), self.cpu_heavy.as_ref()]
            .into_iter()
            .flatten()
            .find(|record| record.lease.request_id == *request_id)
    }
}

fn new_lease_id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("uuid v7 lease id")
}
