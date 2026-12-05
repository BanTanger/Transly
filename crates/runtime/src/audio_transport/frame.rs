//! The frozen binary frame format shared by Rust and Python.
//!
//! Little-endian, 24-byte header: `payload_len:u32 | stream_id:u32 |
//! frame_seq:u64 | pts_us:u64`. A missing frame is detected by `frame_seq`
//! gaps, never by assuming payload continuity.

/// One frame header in bytes: 4 + 4 + 8 + 8.
pub const HEADER_BYTES: usize = 24;
/// `audio` payload ceiling (32768 bytes).
pub const AUDIO_MAX_PAYLOAD: u32 = 32_768;
/// `video_frame` payload ceiling (single frame ≤ 256 KiB).
pub const VIDEO_MAX_PAYLOAD: u32 = 262_144;

/// The two delivered streams. `stream_id` selects the payload ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamId {
    Audio,
    VideoFrame,
}

impl StreamId {
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Audio => 1,
            Self::VideoFrame => 2,
        }
    }

    pub const fn from_u32(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Audio),
            2 => Some(Self::VideoFrame),
            _ => None,
        }
    }

    pub const fn max_payload(self) -> u32 {
        match self {
            Self::Audio => AUDIO_MAX_PAYLOAD,
            Self::VideoFrame => VIDEO_MAX_PAYLOAD,
        }
    }
}

/// A decoded frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub payload_len: u32,
    pub stream_id: u32,
    pub frame_seq: u64,
    pub pts_us: u64,
}

/// One frame with its frozen header fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioFrame {
    pub stream_id: StreamId,
    pub frame_seq: u64,
    pub pts_us: u64,
    pub payload: Vec<u8>,
}

/// A decode failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    TooLarge,
    Truncated,
    UnknownStream,
}

/// Encode a header to its 24 little-endian bytes.
pub fn encode_header(header: &FrameHeader) -> [u8; HEADER_BYTES] {
    let mut bytes = [0u8; HEADER_BYTES];
    bytes[0..4].copy_from_slice(&header.payload_len.to_le_bytes());
    bytes[4..8].copy_from_slice(&header.stream_id.to_le_bytes());
    bytes[8..16].copy_from_slice(&header.frame_seq.to_le_bytes());
    bytes[16..24].copy_from_slice(&header.pts_us.to_le_bytes());
    bytes
}

/// Decode 24 little-endian bytes back into a header.
pub fn decode_header(bytes: &[u8; HEADER_BYTES]) -> FrameHeader {
    FrameHeader {
        payload_len: u32::from_le_bytes(bytes[0..4].try_into().expect("4 bytes")),
        stream_id: u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes")),
        frame_seq: u64::from_le_bytes(bytes[8..16].try_into().expect("8 bytes")),
        pts_us: u64::from_le_bytes(bytes[16..24].try_into().expect("8 bytes")),
    }
}

/// Encode a whole frame (header + payload) to bytes.
pub fn encode_frame(frame: &AudioFrame) -> Vec<u8> {
    let header = FrameHeader {
        payload_len: u32::try_from(frame.payload.len()).expect("payload under u32"),
        stream_id: frame.stream_id.as_u32(),
        frame_seq: frame.frame_seq,
        pts_us: frame.pts_us,
    };
    let mut bytes = Vec::with_capacity(HEADER_BYTES + frame.payload.len());
    bytes.extend_from_slice(&encode_header(&header));
    bytes.extend_from_slice(&frame.payload);
    bytes
}

/// Decode a whole frame, rejecting an unknown stream and a payload over its
/// ceiling. `Truncated` means the header arrived but the payload did not.
pub fn decode_frame(bytes: &[u8]) -> Result<AudioFrame, FrameError> {
    if bytes.len() < HEADER_BYTES {
        return Err(FrameError::Truncated);
    }
    let header = decode_header(bytes[..HEADER_BYTES].try_into().expect("24 bytes"));
    let Some(stream_id) = StreamId::from_u32(header.stream_id) else {
        return Err(FrameError::UnknownStream);
    };
    if header.payload_len > stream_id.max_payload() {
        return Err(FrameError::TooLarge);
    }
    let payload_len = header.payload_len as usize;
    if bytes.len() < HEADER_BYTES + payload_len {
        return Err(FrameError::Truncated);
    }
    Ok(AudioFrame {
        stream_id,
        frame_seq: header.frame_seq,
        pts_us: header.pts_us,
        payload: bytes[HEADER_BYTES..HEADER_BYTES + payload_len].to_vec(),
    })
}

/// Encode the opening data handshake: `nonce_len:u32 LE | nonce | generation:u32 LE`.
pub fn encode_handshake(nonce: &str, generation: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + nonce.len() + 4);
    bytes.extend_from_slice(&(nonce.len() as u32).to_le_bytes());
    bytes.extend_from_slice(nonce.as_bytes());
    bytes.extend_from_slice(&generation.to_le_bytes());
    bytes
}

/// Decode an opening handshake; `None` on a truncated or non-UTF-8 payload.
pub fn decode_handshake(bytes: &[u8]) -> Option<(String, u32)> {
    if bytes.len() < 8 {
        return None;
    }
    let nonce_len = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if bytes.len() < 4 + nonce_len + 4 {
        return None;
    }
    let nonce = String::from_utf8(bytes[4..4 + nonce_len].to_vec()).ok()?;
    let generation =
        u32::from_le_bytes(bytes[4 + nonce_len..4 + nonce_len + 4].try_into().ok()?);
    Some((nonce, generation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trips_little_endian() {
        let header = FrameHeader {
            payload_len: 640,
            stream_id: 1,
            frame_seq: 0x0102_0304_0506_0708,
            pts_us: 42_000_000,
        };
        let bytes = encode_header(&header);
        // Little-endian: the low byte of payload_len lands first.
        assert_eq!(&bytes[0..4], &[0x80, 0x02, 0x00, 0x00]);
        assert_eq!(decode_header(&bytes), header);
    }

    #[test]
    fn frame_round_trips() {
        let frame = AudioFrame {
            stream_id: StreamId::Audio,
            frame_seq: 7,
            pts_us: 140_000,
            payload: vec![0xAA; 640],
        };
        let decoded = decode_frame(&encode_frame(&frame)).expect("valid frame");
        assert_eq!(decoded, frame);
    }

    #[test]
    fn rejects_oversized_audio_payload() {
        let frame = AudioFrame {
            stream_id: StreamId::Audio,
            frame_seq: 0,
            pts_us: 0,
            payload: vec![0; AUDIO_MAX_PAYLOAD as usize + 1],
        };
        assert_eq!(decode_frame(&encode_frame(&frame)), Err(FrameError::TooLarge));
    }

    #[test]
    fn video_frame_allows_larger_payload() {
        let frame = AudioFrame {
            stream_id: StreamId::VideoFrame,
            frame_seq: 0,
            pts_us: 0,
            payload: vec![0; AUDIO_MAX_PAYLOAD as usize + 1],
        };
        assert!(decode_frame(&encode_frame(&frame)).is_ok());
    }

    #[test]
    fn rejects_unknown_stream() {
        let header = FrameHeader {
            payload_len: 0,
            stream_id: 99,
            frame_seq: 0,
            pts_us: 0,
        };
        assert_eq!(decode_frame(&encode_header(&header)), Err(FrameError::UnknownStream));
    }

    #[test]
    fn rejects_truncated_payload() {
        let frame = AudioFrame {
            stream_id: StreamId::Audio,
            frame_seq: 0,
            pts_us: 0,
            payload: vec![1, 2, 3, 4],
        };
        let encoded = encode_frame(&frame);
        assert_eq!(
            decode_frame(&encoded[..HEADER_BYTES + 2]),
            Err(FrameError::Truncated)
        );
    }

    #[test]
    fn handshake_round_trips() {
        let bytes = encode_handshake("one-time-nonce", 5);
        assert_eq!(decode_handshake(&bytes), Some(("one-time-nonce".to_owned(), 5)));
    }
}
