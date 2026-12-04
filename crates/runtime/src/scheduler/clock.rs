//! Injectable monotonic time for scheduler policy tests.
//!
//! Policy must never sleep 900 seconds to prove an idle TTL, so every scheduler
//! timestamp comes from a [`Clock`]. Production passes [`SystemClock`]; tests
//! pass [`ManualClock`] and advance it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Monotonic milliseconds-scale origin chosen by the implementation.
///
/// Values are only compared with other values from the same clock instance;
/// they are offsets from an arbitrary origin, never wall-clock time.
pub trait Clock: Send + Sync {
    fn now(&self) -> Duration;
}

/// Origin-relative clock backed by [`Instant`], which cannot go backwards.
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// Test clock advanced explicitly by the caller.
#[derive(Debug, Default)]
pub struct ManualClock {
    now: Mutex<Duration>,
}

impl ManualClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move time forward and return the new instant.
    pub fn advance(&self, by: Duration) -> Duration {
        let mut now = self.now.lock().unwrap_or_else(|poison| poison.into_inner());
        *now += by;
        *now
    }

    pub fn set(&self, at: Duration) {
        *self.now.lock().unwrap_or_else(|poison| poison.into_inner()) = at;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        *self.now.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}
