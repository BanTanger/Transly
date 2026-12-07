//! The real monotonic clock behind [`Clock`].
//!
//! Production code names [`SystemClock`]; the scriptable [`crate::fixture`]
//! clock is compiled only for tests and the developer driver, so a shipped
//! build cannot run on synthetic time.

use std::time::{Duration, Instant};

use crate::Clock;

/// A real monotonic clock (millisecond resolution).
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}
