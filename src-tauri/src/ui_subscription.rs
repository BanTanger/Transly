//! Per-subscription event forwarding for the WebView.
//!
//! `docs/design/20-desktop-integration.md` §2 fixes the contract:
//!
//! - a subscription is established together with its snapshot, so no event
//!   between the snapshot read and the subscription is lost;
//! - at most 64 events may be unacked, with 256 KiB of total budget;
//! - a full queue or 5 s without an ack closes the subscription and emits one
//!   `EVENT_GAP` frame; the WebView resubscribes and reads a fresh snapshot.
//!
//! The hub is transport-free: the Tauri command turns `Channel::send` into a
//! `Sink`, and the integration test uses a `Vec` sink. That keeps the drop,
//! ack and gap rules testable without a window.

use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use transly_core::Id;

use crate::jobs::JobHostEvent;

/// A subscription may hold this many unacked events; the next one trips the
/// gap. The number is the legal maximum, not the threshold.
pub const MAX_UNACKED_EVENTS: u64 = 64;

/// Total encoded budget per subscription from §2.
pub const MAX_UNACKED_BYTES: usize = 256 * 1024;

/// No ack for this long closes the subscription.
pub const DEFAULT_ACK_TIMEOUT: Duration = Duration::from_secs(5);

/// How often an idle subscription checks its ack deadline.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Receives one JSON frame. The Tauri command forwards to its `Channel`.
pub type Sink = Arc<dyn Fn(Value) + Send + Sync>;

struct SubState {
    job_id: Id,
    sink: Sink,
    /// Highest `event_seq` handed to the sink. The snapshot's `event_seq` seeds it.
    sent_seq: u64,
    /// Highest `event_seq` the WebView has acked.
    acked_seq: u64,
    /// Encoded bytes sent and not yet acked.
    unacked_bytes: usize,
    /// Start of the current unacked run; `None` while everything is acked.
    first_unacked_at: Option<Instant>,
    closed: bool,
}

#[derive(Default)]
struct HubInner {
    subs: HashMap<String, Arc<Mutex<SubState>>>,
}

/// Registry of live subscriptions. Shared between the Tauri commands and the
/// forwarding threads.
#[derive(Clone)]
pub struct SubscriptionHub {
    inner: Arc<Mutex<HubInner>>,
    ack_timeout: Duration,
}

impl Default for SubscriptionHub {
    fn default() -> Self {
        Self::new()
    }
}

impl SubscriptionHub {
    pub fn new() -> Self {
        Self::with_ack_timeout(DEFAULT_ACK_TIMEOUT)
    }

    pub fn with_ack_timeout(ack_timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HubInner::default())),
            ack_timeout,
        }
    }

    /// Register a subscription for `job_id` after `snapshot_seq` and start
    /// forwarding. Returns the `subscription_id` the WebView must ack with.
    pub fn open(
        &self,
        job_id: Id,
        snapshot_seq: u64,
        receiver: mpsc::Receiver<JobHostEvent>,
        sink: Sink,
    ) -> String {
        let id = uuid::Uuid::now_v7().to_string();
        let state = Arc::new(Mutex::new(SubState {
            job_id,
            sink,
            sent_seq: snapshot_seq,
            acked_seq: snapshot_seq,
            unacked_bytes: 0,
            first_unacked_at: None,
            closed: false,
        }));
        {
            let mut inner = self.lock();
            inner.subs.insert(id.clone(), Arc::clone(&state));
        }
        let inner = Arc::clone(&self.inner);
        let thread_id = id.clone();
        let ack_timeout = self.ack_timeout;
        // A failed spawn leaves a subscription that never forwards; the WebView
        // sees `EVENT_GAP` only after its own backstop, so surface it as a
        // closed entry instead of leaking a half-open one.
        if std::thread::Builder::new()
            .name("transly-subscription".to_owned())
            .spawn(move || forward(inner, thread_id, state, receiver, ack_timeout))
            .is_err()
        {
            self.close(&id, "spawn_failed");
        }
        id
    }

    /// Record an ack. A stale or unknown id is silently ignored: the WebView
    /// may ack a closed subscription after a resubscribe.
    pub fn ack(&self, subscription_id: &str, event_seq: u64) {
        let state = {
            let inner = self.lock();
            inner.subs.get(subscription_id).cloned()
        };
        let Some(state) = state else {
            return;
        };
        let mut state = lock(&state);
        if state.closed {
            return;
        }
        if event_seq > state.acked_seq {
            state.acked_seq = event_seq;
        }
        if state.acked_seq >= state.sent_seq {
            state.first_unacked_at = None;
            state.unacked_bytes = 0;
        }
    }

    /// Close every subscription; used on application shutdown.
    pub fn close_all(&self) {
        let states: Vec<Arc<Mutex<SubState>>> = {
            let mut inner = self.lock();
            inner.subs.drain().map(|(_, state)| state).collect()
        };
        for state in states {
            lock(&state).closed = true;
        }
    }

    fn close(&self, subscription_id: &str, reason: &'static str) {
        let state = {
            let mut inner = self.lock();
            inner.subs.remove(subscription_id)
        };
        if let Some(state) = state {
            let mut state = lock(&state);
            if !state.closed {
                state.closed = true;
                let _ = (state.sink)(json!({ "type": "EVENT_GAP", "reason": reason }));
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HubInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Number of live subscriptions. Diagnostic and test aid.
    #[doc(hidden)]
    pub fn len(&self) -> usize {
        self.lock().subs.len()
    }
}

fn lock(state: &Arc<Mutex<SubState>>) -> std::sync::MutexGuard<'_, SubState> {
    state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn forward(
    inner: Arc<Mutex<HubInner>>,
    id: String,
    state: Arc<Mutex<SubState>>,
    receiver: mpsc::Receiver<JobHostEvent>,
    ack_timeout: Duration,
) {
    let mut gap_reason: Option<&'static str> = None;
    loop {
        // Check the ack deadline before taking the next message: a stream busy
        // with other jobs' events must not postpone it.
        {
            let current = lock(&state);
            if current.closed {
                break;
            }
            if let Some(start) = current.first_unacked_at {
                if start.elapsed() >= ack_timeout {
                    gap_reason = Some("ack_timeout");
                    break;
                }
            }
        }

        let message = match receiver.recv_timeout(POLL_INTERVAL) {
            Ok(message) => Some(message),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        let mut current = lock(&state);
        if current.closed {
            break;
        }

        match message {
            Some(JobHostEvent::Job(event)) => {
                // Only this Job's events, and only ones the snapshot does not
                // already cover.
                if event.job_id != current.job_id || event.event_seq <= current.sent_seq {
                    continue;
                }
                let Ok(value) = serde_json::to_value(&event) else {
                    gap_reason = Some("serialize");
                    break;
                };
                let encoded = encoded_len(&value);
                current.sent_seq = event.event_seq;
                current.unacked_bytes = current.unacked_bytes.saturating_add(encoded);
                if current.first_unacked_at.is_none() {
                    current.first_unacked_at = Some(Instant::now());
                }
                (current.sink)(value);
                if current.sent_seq.saturating_sub(current.acked_seq) > MAX_UNACKED_EVENTS
                    || current.unacked_bytes > MAX_UNACKED_BYTES
                {
                    gap_reason = Some("unacked");
                    break;
                }
            }
            Some(_) => {
                // Model observations are not part of the job channel.
            }
            None => {}
        }
    }

    let reason = gap_reason.unwrap_or("closed");
    {
        let mut current = lock(&state);
        if !current.closed {
            current.closed = true;
            let _ = (current.sink)(json!({ "type": "EVENT_GAP", "reason": reason }));
        }
    }
    let mut hub = inner
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    hub.subs.remove(&id);
}

/// Serialized size of one frame. `to_string` is the same encoding the IPC
/// channel writes, so the 256 KiB budget is measured on real bytes.
fn encoded_len(value: &Value) -> usize {
    serde_json::to_vec(value).map(|bytes| bytes.len()).unwrap_or(0)
}
