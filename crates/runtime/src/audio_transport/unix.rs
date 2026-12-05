//! Unix domain socket transport for the audio data plane.
//!
//! The directory is 0700 and the socket 0600 (created by the engine's
//! `audio.py`; this module binds and connects to the same endpoint). The
//! path is UTF-8 and shorter than 100 bytes, per the §4 contract.

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

use super::frame::{
    decode_frame, decode_header, encode_frame, encode_handshake, AudioFrame, StreamId,
    HEADER_BYTES,
};
use super::{Handshake, TransportError};

/// A connected data channel.
pub struct Transport {
    stream: UnixStream,
}

/// A listening data endpoint.
pub struct Server {
    listener: UnixListener,
}

pub fn connect(address: &str) -> io::Result<Transport> {
    let stream = UnixStream::connect(address)?;
    Ok(Transport { stream })
}

pub fn bind(address: &str) -> io::Result<Server> {
    let listener = UnixListener::bind(address)?;
    Ok(Server { listener })
}

impl Server {
    pub fn accept(&self) -> io::Result<Transport> {
        let (stream, _) = self.listener.accept()?;
        Ok(Transport { stream })
    }
}

impl Transport {
    pub fn write_handshake(&mut self, handshake: &Handshake) -> Result<(), TransportError> {
        self.stream
            .write_all(&encode_handshake(&handshake.nonce, handshake.generation))
            .map_err(|_| TransportError::Io)
    }

    pub fn read_handshake(&mut self) -> Result<Handshake, TransportError> {
        let mut length_bytes = [0u8; 4];
        read_exact(&mut self.stream, &mut length_bytes)
            .map_err(map_eof("closed"))?;
        let nonce_len = u32::from_le_bytes(length_bytes) as usize;
        if nonce_len > 4096 {
            return Err(TransportError::Truncated);
        }
        let mut nonce = vec![0u8; nonce_len];
        read_exact(&mut self.stream, &mut nonce).map_err(map_eof("truncated"))?;
        let mut generation_bytes = [0u8; 4];
        read_exact(&mut self.stream, &mut generation_bytes).map_err(map_eof("truncated"))?;
        let nonce = String::from_utf8(nonce).map_err(|_| TransportError::Truncated)?;
        Ok(Handshake {
            nonce,
            generation: u32::from_le_bytes(generation_bytes),
        })
    }

    pub fn write_frame(&mut self, frame: &AudioFrame) -> Result<(), TransportError> {
        self.stream
            .write_all(&encode_frame(frame))
            .map_err(|_| TransportError::Io)
    }

    pub fn read_frame(&mut self) -> Result<AudioFrame, TransportError> {
        let mut header = [0u8; HEADER_BYTES];
        read_exact(&mut self.stream, &mut header).map_err(map_eof("closed"))?;
        let decoded = decode_header(&header);
        let stream_id = StreamId::from_u32(decoded.stream_id).ok_or(TransportError::Io)?;
        if decoded.payload_len > stream_id.max_payload() {
            return Err(TransportError::FrameTooLarge);
        }
        let mut payload = vec![0u8; decoded.payload_len as usize];
        read_exact(&mut self.stream, &mut payload).map_err(map_eof("truncated"))?;
        // Re-decode through the shared path so the wire format has one
        // authoritative decoder.
        let mut full = Vec::with_capacity(HEADER_BYTES + payload.len());
        full.extend_from_slice(&header);
        full.extend_from_slice(&payload);
        decode_frame(&full).map_err(TransportError::from)
    }
}

/// Map an unexpected EOF to a classified transport error: a clean remote close
/// mid-header is `Closed`, a payload cut short is `Truncated`.
fn map_eof(what: &'static str) -> impl FnOnce(io::Error) -> TransportError {
    move |error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            if what == "closed" {
                TransportError::Closed
            } else {
                TransportError::Truncated
            }
        } else {
            TransportError::Io
        }
    }
}

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<()> {
    reader.read_exact(buffer)
}
