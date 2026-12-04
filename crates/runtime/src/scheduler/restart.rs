//! Bounded ordinary-crash recovery for the local runtime.
//!
//! From `docs/design/16-model-manager.md` §7: ordinary crashes restart at most
//! twice in a rolling five-minute window, with 1s then 2s backoff. The third
//! failure trips the breaker. A five-minute stable survival clears the window.
//! Cancelled or normal stops never count, and deterministic manifest/template/
//! checksum failures never auto-restart. A new Job cannot reset the breaker.
//! Restarting only recovers the runtime, never a started Job stream.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct RestartPolicy {
    pub window: Duration,
    pub max_restarts: u32,
    /// Delay before each successive restart. The last entry repeats.
    pub backoff: Vec<Duration>,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            window: Duration::from_secs(5 * 60),
            max_restarts: 2,
            backoff: vec![Duration::from_secs(1), Duration::from_secs(2)],
        }
    }
}

/// Why the runtime stopped. Only ordinary crashes consume restart budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    Ordinary,
    /// Manifest, template or verification errors: broken configuration, not a
    /// transient crash. Report `failed` and wait for an explicit user retry.
    Deterministic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestartDecision {
    Restart { attempt: u32, delay: Duration },
    Exhausted { failures: u32 },
    Fatal,
}

/// Rolling failure budget keyed by `manifest.id`, because one model must not
/// use another model's restarts to keep looping.
#[derive(Debug)]
pub struct RestartBudget {
    policy: RestartPolicy,
    failures: BTreeMap<String, VecDeque<Duration>>,
}

impl RestartBudget {
    pub fn new(policy: RestartPolicy) -> Self {
        Self {
            policy,
            failures: BTreeMap::new(),
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(RestartPolicy::default())
    }

    pub fn policy(&self) -> &RestartPolicy {
        &self.policy
    }

    /// Record an ordinary failure and decide whether to restart.
    pub fn record_failure(
        &mut self,
        manifest_id: &str,
        now: Duration,
        class: FailureClass,
    ) -> RestartDecision {
        if class == FailureClass::Deterministic {
            return RestartDecision::Fatal;
        }

        let window = self.policy.window;
        let failures = self.failures.entry(manifest_id.to_owned()).or_default();
        while let Some(front) = failures.front() {
            if now.saturating_sub(*front) >= window {
                failures.pop_front();
            } else {
                break;
            }
        }
        failures.push_back(now);

        let count = failures.len() as u32;
        if count > self.policy.max_restarts {
            return RestartDecision::Exhausted { failures: count };
        }

        let index = (count as usize).saturating_sub(1);
        let delay = self
            .policy
            .backoff
            .get(index)
            .copied()
            .or_else(|| self.policy.backoff.last().copied())
            .unwrap_or(Duration::from_secs(1));

        RestartDecision::Restart {
            attempt: count,
            delay,
        }
    }

    /// Number of ordinary failures still inside the rolling window.
    pub fn failures_in_window(&mut self, manifest_id: &str, now: Duration) -> u32 {
        let window = self.policy.window;
        let failures = self.failures.entry(manifest_id.to_owned()).or_default();
        while let Some(front) = failures.front() {
            if now.saturating_sub(*front) >= window {
                failures.pop_front();
            } else {
                break;
            }
        }
        failures.len() as u32
    }

    /// The runtime survived long enough that old failures no longer count.
    /// Callers pass the measured uptime; survival below the window changes
    /// nothing.
    pub fn record_survival(&mut self, manifest_id: &str, uptime: Duration) {
        if uptime >= self.policy.window {
            self.failures.remove(manifest_id);
        }
    }

    /// Explicit user retry clears the breaker for one model. Device or runtime
    /// fingerprint changes use the same path; a new Job does not.
    pub fn clear(&mut self, manifest_id: &str) {
        self.failures.remove(manifest_id);
    }
}
