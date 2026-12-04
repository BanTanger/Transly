//! Parent-owned child containment from `docs/design/20-desktop-integration.md` §1.
//!
//! Every engine (and later every llama guard) child is owned by this crate. On
//! macOS the child is its own process group so termination never touches another
//! application's processes; on Windows the child lives in a private Job object
//! with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and no breakaway.
//! Live PID, creation time, executable and process group are checked before
//! termination. The session nonce records ownership provenance, not an OS field.

use std::path::PathBuf;
use std::process::Command;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

/// Recorded ownership of one spawned child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: u32,
    /// Platform process creation timestamp; never a PID-reuse-prone value.
    pub start_time: u64,
    pub executable: PathBuf,
    /// Supervisor session nonce that spawned this process.
    pub session: String,
    /// POSIX process group or a private unnamed Windows Job diagnostic tag.
    pub containment: Option<String>,
}

impl ProcessIdentity {
    /// True only when the live process still matches the recorded identity.
    pub fn is_alive_verified(&self) -> bool {
        platform::is_alive_verified(self)
    }
}

#[derive(Debug)]
pub enum ContainmentError {
    Unsupported,
    NotADedicatedGroup,
    Identity(std::io::Error),
    Job(String),
    Resume,
}

impl std::fmt::Display for ContainmentError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContainmentError::Unsupported => formatter.write_str("containment unsupported"),
            ContainmentError::NotADedicatedGroup => {
                formatter.write_str("child is not its own process group")
            }
            ContainmentError::Identity(error) => write!(formatter, "process identity: {error}"),
            ContainmentError::Job(message) => write!(formatter, "job object: {message}"),
            ContainmentError::Resume => formatter.write_str("suspended child could not be resumed"),
        }
    }
}

impl std::error::Error for ContainmentError {}

/// Apply the containment spawn flags to a command. Call before `spawn`.
pub fn configure(command: &mut Command) {
    platform::configure(command);
}

/// Ownership guard for a running child.
pub struct ChildContainment {
    identity: ProcessIdentity,
    platform: platform::PlatformGuard,
    finished: bool,
}

impl ChildContainment {
    /// Adopt a child spawned from a command prepared with [`configure`].
    ///
    /// The adopted child is placed in its private group or Job. Adoption fails
    /// if the platform cannot prove ownership; the caller must then terminate the
    /// child directly instead of leaving an unowned process behind.
    pub fn adopt(child: &mut std::process::Child, session: &str) -> Result<Self, ContainmentError> {
        let (identity, guard) = platform::adopt(child, session)?;
        Ok(Self {
            identity,
            platform: guard,
            finished: false,
        })
    }

    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    pub fn is_alive_verified(&self) -> bool {
        self.identity.is_alive_verified()
    }

    #[cfg(unix)]
    pub fn release_if_exited(&mut self) {
        if platform::exited_unreaped(self.identity.pid) { self.release(); }
    }

    /// Kill the child's own group or Job after verifying the recorded identity.
    /// A PID that no longer matches is left alone.
    pub fn terminate(&mut self) {
        if self.finished {
            return;
        }
        if self.identity.is_alive_verified() {
            self.platform.kill_group();
        }
        self.platform.release_group(&self.identity);
        self.finished = true;
    }

    /// Release descendants before reaping the leader, retaining its identity anchor.
    pub fn release(&mut self) {
        if self.finished {
            return;
        }
        self.platform.release_group(&self.identity);
        self.finished = true;
    }
}

impl Drop for ChildContainment {
    fn drop(&mut self) {
        if !self.finished {
            if self.identity.is_alive_verified() {
                self.platform.kill_group();
            }
            self.platform.release_group(&self.identity);
            self.finished = true;
        }
    }
}
