//! One JSON object plus LF per frame, UTF-8, hard 1 MiB ceiling.
//!
//! stdout carries protocol frames only; a line that is not a valid frame is a
//! protocol failure, never diagnostic text.

use serde::Serialize;
use serde_json::Value;
use std::io::BufRead;
use transly_core::{EngineErrorFrame, EngineEvent, EngineResponse, Validate};

pub const MAX_FRAME_BYTES: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum IncomingFrame {
    Response(EngineResponse),
    Error(EngineErrorFrame),
    Event(EngineEvent),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    TooLarge,
    InvalidUtf8,
    InvalidJson,
    UnsupportedKind,
    Truncated,
    Validation(&'static str),
    Io,
}

impl FrameError {
    pub fn detail(&self) -> &'static str {
        match self {
            FrameError::TooLarge => "frame too large",
            FrameError::InvalidUtf8 => "frame is not UTF-8",
            FrameError::InvalidJson => "frame is not a protocol object",
            FrameError::UnsupportedKind => "unknown frame kind",
            FrameError::Truncated => "truncated frame at EOF",
            FrameError::Validation(code) => code,
            FrameError::Io => "read failure",
        }
    }
}

/// Read one LF-terminated frame. `Ok(None)` is a clean EOF at a frame boundary.
pub fn read_frame<R: BufRead>(reader: &mut R) -> Result<Option<String>, FrameError> {
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let (take, has_newline) = {
            let chunk = reader.fill_buf().map_err(|_| FrameError::Io)?;
            if chunk.is_empty() {
                return if bytes.is_empty() {
                    Ok(None)
                } else {
                    Err(FrameError::Truncated)
                };
            }
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let take = newline.unwrap_or(chunk.len());
            if bytes.len() + take > MAX_FRAME_BYTES {
                return Err(FrameError::TooLarge);
            }
            bytes.extend_from_slice(&chunk[..take]);
            (take, newline.is_some())
        };
        reader.consume(if has_newline { take + 1 } else { take });
        if has_newline {
            break;
        }
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| FrameError::InvalidUtf8)
}

/// Decode one frame line into the frozen envelope union and validate it.
pub fn decode_frame(line: &str) -> Result<IncomingFrame, FrameError> {
    let value: Value = serde_json::from_str(line).map_err(|_| FrameError::InvalidJson)?;
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(FrameError::InvalidJson)?
        .to_owned();
    match kind.as_str() {
        "response" => {
            let response: EngineResponse =
                serde_json::from_value(value).map_err(|_| FrameError::InvalidJson)?;
            response.validate().map_err(FrameError::Validation)?;
            Ok(IncomingFrame::Response(response))
        }
        "error" => {
            let error: EngineErrorFrame =
                serde_json::from_value(value).map_err(|_| FrameError::InvalidJson)?;
            error.validate().map_err(FrameError::Validation)?;
            Ok(IncomingFrame::Error(error))
        }
        "event" => {
            let event: EngineEvent =
                serde_json::from_value(value).map_err(|_| FrameError::InvalidJson)?;
            event.validate().map_err(FrameError::Validation)?;
            Ok(IncomingFrame::Event(event))
        }
        _ => Err(FrameError::UnsupportedKind),
    }
}

/// Serialize a request frame to bytes plus LF, refusing frames over the ceiling.
pub fn encode_line<T: Serialize>(frame: &T) -> Result<Vec<u8>, FrameError> {
    let mut bytes = serde_json::to_vec(frame).map_err(|_| FrameError::InvalidJson)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    bytes.push(b'\n');
    Ok(bytes)
}
