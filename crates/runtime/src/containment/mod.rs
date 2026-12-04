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

/// Apply the containment spawn flags to a command. Call after [`prepare`] and
/// before `spawn`.
pub fn configure(command: &mut Command) {
    platform::configure(command);
}

/// Containment that must exist before the child is spawned.
///
/// On Windows the Job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` is
/// created here, before `CreateProcess`; Unix needs no pre-spawn kernel object.
pub struct Prepared {
    platform: platform::Prepared,
}

pub fn prepare() -> Result<Prepared, ContainmentError> {
    Ok(Prepared {
        platform: platform::prepare()?,
    })
}

impl Prepared {
    /// Adopt a child spawned from a command prepared with [`configure`].
    ///
    /// The adopted child is placed in its private group or Job. Adoption fails
    /// if the platform cannot prove ownership; the child is then terminated and
    /// reaped here so no unowned process is left behind.
    pub fn adopt(
        self,
        mut child: std::process::Child,
        session: &str,
    ) -> Result<ChildContainment, ContainmentError> {
        match self.platform.adopt(&child, session) {
            Ok((identity, platform)) => Ok(ChildContainment {
                identity,
                platform,
                child: Some(child),
                exit: None,
                released: false,
                finished: false,
            }),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }
}

/// Ownership guard for a running child. It owns the unreaped `Child` so the
/// identity anchor cannot be reaped by another owner while cleanup decides.
pub struct ChildContainment {
    identity: ProcessIdentity,
    platform: platform::PlatformGuard,
    child: Option<std::process::Child>,
    exit: Option<std::process::ExitStatus>,
    /// The platform ownership action was requested; this never proves exit.
    released: bool,
    /// The child exited and its status was reaped by this guard.
    finished: bool,
}

impl ChildContainment {

    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    pub fn is_alive_verified(&self) -> bool {
        self.identity.is_alive_verified()
    }

    /// Reap the child if it exited, after cleaning this app's own descendants
    /// while the unreaped leader still anchors the group. Never signals an
    /// unverified identity, and only reports `finished` once the exit is
    /// actually observed.
    pub fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        if let Some(status) = self.exit {
            return Some(status);
        }
        #[cfg(unix)]
        if platform::exited_unreaped(self.identity.pid) {
            // The leader is still our unreaped child, so the group ID is pinned
            // by its zombie and every member is a descendant this app spawned.
            self.platform.release_group(&self.identity);
            self.released = true;
        }
        let status = self
            .child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten());
        if status.is_some() {
            #[cfg(windows)]
            if !self.released {
                // Closing the private Job cleans remaining owned descendants.
                self.platform.release_group(&self.identity);
                self.released = true;
            }
            self.finished = true;
        }
        self.exit = status;
        status
    }

    /// Request owned cleanup and wait up to `grace` for an observed exit.
    /// Unix can re-check an unreaped child before reaping its pinned group.
    pub fn terminate(&mut self, grace: std::time::Duration) {
        if !self.released {
            self.released = true;
            self.platform.release_group(&self.identity);
        }
        self.reap_bounded(grace);
    }

    fn reap_bounded(&mut self, grace: std::time::Duration) {
        let deadline = std::time::Instant::now() + grace;
        loop {
            if self.try_wait().is_some() {
                return;
            }
            if std::time::Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for ChildContainment {
    fn drop(&mut self) {
        if !self.finished {
            self.terminate(std::time::Duration::from_millis(500));
        }
    }
}
