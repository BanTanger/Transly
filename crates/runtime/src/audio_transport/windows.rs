//! Windows named-pipe transport for the audio data plane.
//!
//! NOT VERIFIED: this build is exercised without a Windows host, so the named
//! pipe I/O is a structural seam only. The frozen frame format (shared with
//! `audio.py`) is fully verified cross-platform in `frame.rs`; the pipe handle
//! I/O that binds `\\.\pipe\...` and streams bytes is the one real-capture
//! gate T20 cannot prove here, so `connect`/`bind` classify as unsupported
//! rather than fabricating a connection.

use std::io;

use super::frame::AudioFrame;
use super::{Handshake, TransportError};

/// A connected data channel (never constructed on an unverified host).
pub struct Transport;

/// A listening data endpoint (never constructed on an unverified host).
pub struct Server;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "named pipe audio transport is NOT VERIFIED",
    )
}

pub fn connect(_address: &str) -> io::Result<Transport> {
    Err(unsupported())
}

pub fn bind(_address: &str) -> io::Result<Server> {
    Err(unsupported())
}

impl Server {
    pub fn accept(&self) -> io::Result<Transport> {
        Err(unsupported())
    }
}

impl Transport {
    pub fn write_handshake(&mut self, _handshake: &Handshake) -> Result<(), TransportError> {
        Err(TransportError::Io)
    }

    pub fn read_handshake(&mut self) -> Result<Handshake, TransportError> {
        Err(TransportError::Io)
    }

    pub fn write_frame(&mut self, _frame: &AudioFrame) -> Result<(), TransportError> {
        Err(TransportError::Io)
    }

    pub fn read_frame(&mut self) -> Result<AudioFrame, TransportError> {
        Err(TransportError::Io)
    }
}
