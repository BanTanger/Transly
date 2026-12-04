//! Pending-stage queue with priority ordering and batch aging.
//!
//! The queue holds at most `capacity` pending stages (64 in production). It is
//! a bounded admission structure: the 65th pending submit is rejected with
//! `QUEUE_FULL` and no other state changes, so the Job's Segment stays
//! continuable.

use crate::scheduler::model::{Priority, QueueRequest, Resource};
use std::time::Duration;
use transly_core::Id;

#[derive(Clone, Debug)]
pub(crate) struct PendingEntry {
    pub(crate) request: QueueRequest,
    pub(crate) enqueued_at: Duration,
    sequence: u64,
    promoted: bool,
}

impl PendingEntry {
    fn effective_rank(&self, now: Duration, batch_promotion: Duration) -> u8 {
        if self.request.priority == Priority::Batch
            && now.saturating_sub(self.enqueued_at) >= batch_promotion
        {
            Priority::Interactive.rank()
        } else {
            self.request.priority.rank()
        }
    }

    fn order_key(&self, now: Duration, batch_promotion: Duration) -> (u8, Duration, u64) {
        (
            self.effective_rank(now, batch_promotion),
            self.enqueued_at,
            self.sequence,
        )
    }
}

#[derive(Debug)]
pub(crate) struct PendingQueue {
    capacity: usize,
    next_sequence: u64,
    entries: Vec<PendingEntry>,
}

impl PendingQueue {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            next_sequence: 0,
            entries: Vec::new(),
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn contains(&self, request_id: &Id) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.request.request_id == *request_id)
    }

    /// Enqueue a request. Returns `false` when the queue is full; the caller
    /// then reports `QUEUE_FULL` without dropping anything.
    pub(crate) fn push(&mut self, request: QueueRequest, now: Duration) -> bool {
        if self.entries.len() >= self.capacity {
            return false;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.entries.push(PendingEntry {
            request,
            enqueued_at: now,
            sequence,
            promoted: false,
        });
        true
    }

    pub(crate) fn remove(&mut self, request_id: &Id) -> Option<PendingEntry> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.request.request_id == *request_id)?;
        Some(self.entries.remove(index))
    }

    /// Index of the best pending request for `resource`, ordered by effective
    /// priority, original enqueue time, then admission order. Prewarm sorts
    /// last, so it can only start when nothing else is pending for the slot.
    pub(crate) fn best_index(
        &self,
        resource: Resource,
        now: Duration,
        batch_promotion: Duration,
    ) -> Option<usize> {
        let mut best: Option<(usize, (u8, Duration, u64))> = None;
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.request.resource != resource {
                continue;
            }
            let key = entry.order_key(now, batch_promotion);
            if best.as_ref().map_or(true, |(_, current)| key < *current) {
                best = Some((index, key));
            }
        }
        best.map(|(index, _)| index)
    }

    pub(crate) fn take(&mut self, index: usize) -> PendingEntry {
        self.entries.remove(index)
    }

    /// Position among all pending stages in served order, one-based for display.
    pub(crate) fn position_of(
        &self,
        request_id: &Id,
        now: Duration,
        batch_promotion: Duration,
    ) -> Option<usize> {
        let mut ordered: Vec<&PendingEntry> = self.entries.iter().collect();
        ordered.sort_by_key(|entry| entry.order_key(now, batch_promotion));
        ordered
            .iter()
            .position(|entry| entry.request.request_id == *request_id)
            .map(|index| index + 1)
    }

    /// Mark due batch requests as promoted and return the newly promoted ids.
    /// Ordering itself is computed from the current age, so promotion events are
    /// informational and never required for fairness.
    pub(crate) fn promote_due(
        &mut self,
        now: Duration,
        batch_promotion: Duration,
    ) -> Vec<(Id, Duration)> {
        let mut promoted = Vec::new();
        for entry in &mut self.entries {
            if entry.promoted || entry.request.priority != Priority::Batch {
                continue;
            }
            let waited = now.saturating_sub(entry.enqueued_at);
            if waited >= batch_promotion {
                entry.promoted = true;
                promoted.push((entry.request.request_id.clone(), waited));
            }
        }
        promoted
    }

    pub(crate) fn requests(&self) -> Vec<QueueRequest> {
        self.entries
            .iter()
            .map(|entry| entry.request.clone())
            .collect()
    }
}
