//! Engine control plane from `docs/design/20-desktop-integration.md` §1–§2.
//!
//! Rust owns the Python engine process. This module spawns it, performs the
//! frozen JSONL handshake, keeps one reader/control path separate from the
//! engine's work executor, and enforces the bounded restart policy. Business
//! work is never retried here: a generation change interrupts the affected Jobs
//! and leaves replay to the canonical Job state machine.

mod frame;
mod protocol;
mod supervisor;
mod transport;

pub use frame::{FrameError, IncomingFrame, MAX_FRAME_BYTES};
pub use supervisor::{
    ActiveJob, EngineLaunch, EngineLifecycleEvent, EnginePhase, EngineSettings, EngineSupervisor,
};
pub use transport::Diagnostics;

use transly_core::{DomainCode, TransportCode};

/// The only protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// Why an engine process stopped answering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineFailure {
    IpcEof,
    Timeout,
    Protocol(&'static str),
    FrameTooLarge,
    ProcessExit(Option<i32>),
    Containment(String),
    Spawn(String),
    Shutdown,
}

impl EngineFailure {
    /// Failures that must never trigger an automatic restart.
    pub fn is_fatal(&self) -> bool {
        matches!(self, EngineFailure::Protocol("protocol mismatch"))
    }
}

impl std::fmt::Display for EngineFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineFailure::IpcEof => formatter.write_str("engine stdout closed"),
            EngineFailure::Timeout => formatter.write_str("engine stopped responding"),
            EngineFailure::Protocol(detail) => write!(formatter, "engine protocol error: {detail}"),
            EngineFailure::FrameTooLarge => formatter.write_str("engine frame exceeded 1 MiB"),
            EngineFailure::ProcessExit(code) => match code {
                Some(code) => write!(formatter, "engine exited with code {code}"),
                None => formatter.write_str("engine exited"),
            },
            EngineFailure::Containment(detail) => write!(formatter, "engine containment: {detail}"),
            EngineFailure::Spawn(detail) => write!(formatter, "engine spawn failed: {detail}"),
            EngineFailure::Shutdown => formatter.write_str("engine shut down"),
        }
    }
}

#[derive(Debug)]
pub enum EngineError {
    ResourceVerification(String),
    Spawn(std::io::Error),
    Containment(String),
    Io(std::io::Error),
    /// The engine cannot serve the request. `component` names the missing
    /// dependency (a Python module, an external binary, or a model id) when the
    /// fault is a deterministic install problem; `None` is a bare not-ready.
    NotReady { component: Option<transly_core::Label> },
    Stopped,
    Failed(EngineFailure),
    HandshakeTimeout,
    Timeout,
    FrameTooLarge,
    InvalidFrame(&'static str),
    StaleGeneration,
    ProtocolMismatch,
    Cancelled,
    InvalidRequest(&'static str),
    Transport {
        code: TransportCode,
        retryable: bool,
        /// An additive closed domain code (``VL_*`` or ``WEB_*``) a classified
        /// capability failure carried across the engine boundary.
        domain_code: Option<DomainCode>,
    },
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::ResourceVerification(detail) => {
                write!(formatter, "engine resource verification failed: {detail}")
            }
            EngineError::Spawn(error) => write!(formatter, "engine spawn failed: {error}"),
            EngineError::Containment(detail) => write!(formatter, "engine containment: {detail}"),
            EngineError::Io(error) => write!(formatter, "engine ipc: {error}"),
            EngineError::NotReady { component } => match component {
                Some(component) => write!(
                    formatter,
                    "engine is not ready: missing {}",
                    component.as_str()
                ),
                None => formatter.write_str("engine is not ready"),
            },
            EngineError::Stopped => formatter.write_str("engine is stopped"),
            EngineError::Failed(failure) => write!(formatter, "engine failed: {failure}"),
            EngineError::HandshakeTimeout => formatter.write_str("engine handshake timed out"),
            EngineError::Timeout => formatter.write_str("engine request timed out"),
            EngineError::FrameTooLarge => formatter.write_str("engine frame exceeded 1 MiB"),
            EngineError::InvalidFrame(detail) => write!(formatter, "invalid engine frame: {detail}"),
            EngineError::StaleGeneration => formatter.write_str("engine generation mismatch"),
            EngineError::ProtocolMismatch => formatter.write_str("engine protocol mismatch"),
            EngineError::Cancelled => formatter.write_str("engine cancelled the request"),
            EngineError::InvalidRequest(detail) => write!(formatter, "invalid engine request: {detail}"),
            EngineError::Transport { code, retryable, domain_code } => {
                write!(formatter, "engine error {} (retryable={retryable})", code.as_str())?;
                if let Some(domain) = domain_code {
                    write!(formatter, " domain={}", domain.as_str())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for EngineError {}

impl From<std::io::Error> for EngineError {
    fn from(error: std::io::Error) -> Self {
        EngineError::Io(error)
    }
}
