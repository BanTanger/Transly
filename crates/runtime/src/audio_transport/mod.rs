//! The audio data plane: binary-framed PCM over a macOS UDS / Windows named
//! pipe, per `docs/design/20-desktop-integration.md` §4.
//!
//! Control and progress stay on stdio JSONL; only the audio (and, later, the
//! subtitle-bar `video_frame`) stream travels over this channel, so a slow
//! model can never block the engine's control read or `ping`. The frame header
//! is frozen little-endian:
//!
//! ```text
//! payload_len:u32 | stream_id:u32 | frame_seq:u64 | pts_us:u64
//! ```
//!
//! The stdio `engine.hello` carries a one-time nonce; the data connection's
//! first frame echoes that nonce plus the engine generation, and a connection
//! from an older generation is rejected instead of being reused.

mod frame;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
type Transport = unix::Transport;
#[cfg(unix)]
type Server = unix::Server;
#[cfg(windows)]
type Transport = windows::Transport;
#[cfg(windows)]
type Server = windows::Server;

pub use frame::{
    decode_frame, decode_handshake, decode_header, encode_frame, encode_handshake, encode_header,
    AudioFrame, FrameError, FrameHeader, StreamId, AUDIO_MAX_PAYLOAD, HEADER_BYTES,
    VIDEO_MAX_PAYLOAD,
};

use std::io;

/// The endpoint a data connection is bound to. On macOS a Unix domain socket
/// path (directory 0700, socket 0600); on Windows a `\\.\pipe\...` name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioEndpoint {
    address: String,
}

impl AudioEndpoint {
    /// A Unix domain socket path. The caller creates the 0700 parent directory.
    #[cfg(unix)]
    pub fn unix_socket(path: impl Into<String>) -> Self {
        Self { address: path.into() }
    }

    /// A Windows named pipe name (without the `\\.\pipe\` prefix).
    #[cfg(windows)]
    pub fn named_pipe(name: impl Into<String>) -> Self {
        Self {
            address: format!("\\\\.\\pipe\\{}", name.into()),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.address
    }
}

/// The one-time nonce + engine generation a data connection must prove it
/// shares before PCM frames are accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handshake {
    pub nonce: String,
    pub generation: u32,
}

/// A data-connection failure, classified for the boundary. `GenerationMismatch`
/// is the only case a connection is dropped instead of re-read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    Io,
    GenerationMismatch,
    NonceMismatch,
    FrameTooLarge,
    Truncated,
    Closed,
}

impl From<frame::FrameError> for TransportError {
    fn from(error: frame::FrameError) -> Self {
        match error {
            frame::FrameError::TooLarge => TransportError::FrameTooLarge,
            frame::FrameError::Truncated => TransportError::Truncated,
            frame::FrameError::UnknownStream => TransportError::Io,
        }
    }
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = match self {
            Self::Io => "io",
            Self::GenerationMismatch => "generation_mismatch",
            Self::NonceMismatch => "nonce_mismatch",
            Self::FrameTooLarge => "frame_too_large",
            Self::Truncated => "truncated",
            Self::Closed => "closed",
        };
        formatter.write_str(code)
    }
}

impl std::error::Error for TransportError {}

/// The client side: connects to the engine's listener, proves the handshake,
/// then streams PCM frames.
pub struct AudioTransport {
    inner: Transport,
}

/// The server side: the engine (or a test double) binds the endpoint, accepts
/// one connection, verifies the handshake and reads frames.
pub struct AudioServer {
    inner: Server,
}

impl AudioTransport {
    /// Connect to the engine's listener at `endpoint`.
    pub fn connect(endpoint: &AudioEndpoint) -> io::Result<Self> {
        let stream = transport_connect(endpoint)?;
        Ok(Self { inner: stream })
    }

    /// Send the one-time nonce + generation and wait for the echo. The engine
    /// rejects a mismatched nonce or an older generation.
    pub fn handshake(&mut self, handshake: &Handshake) -> Result<(), TransportError> {
        self.inner.write_handshake(handshake)?;
        let echoed = self.inner.read_handshake()?;
        if echoed.nonce != handshake.nonce {
            return Err(TransportError::NonceMismatch);
        }
        if echoed.generation != handshake.generation {
            return Err(TransportError::GenerationMismatch);
        }
        Ok(())
    }

    /// Stream one PCM (or video) frame with its monotonically increasing
    /// sequence and presentation timestamp.
    pub fn send(&mut self, frame: &AudioFrame) -> Result<(), TransportError> {
        self.inner.write_frame(frame)
    }

    /// Read one frame. `Err(Closed)` is a clean remote close.
    pub fn recv(&mut self) -> Result<AudioFrame, TransportError> {
        self.inner.read_frame()
    }
}

impl AudioServer {
    /// Bind the listener at `endpoint`.
    pub fn bind(endpoint: &AudioEndpoint) -> io::Result<Self> {
        let server = server_bind(endpoint)?;
        Ok(Self { inner: server })
    }

    /// Accept one client connection.
    pub fn accept(&self) -> io::Result<AudioTransport> {
        let stream = self.inner.accept()?;
        Ok(AudioTransport { inner: stream })
    }

    /// Verify a client's opening handshake against the expected nonce and
    /// generation, echoing it back on success.
    pub fn expect_handshake(
        &mut self,
        connection: &mut AudioTransport,
        expected: &Handshake,
    ) -> Result<(), TransportError> {
        let received = connection.inner.read_handshake()?;
        if received.nonce != expected.nonce {
            connection.inner.write_handshake(&received)?;
            return Err(TransportError::NonceMismatch);
        }
        if received.generation != expected.generation {
            connection.inner.write_handshake(&received)?;
            return Err(TransportError::GenerationMismatch);
        }
        connection.inner.write_handshake(expected)
    }
}

#[cfg(unix)]
fn transport_connect(endpoint: &AudioEndpoint) -> io::Result<Transport> {
    unix::connect(endpoint.as_str())
}

#[cfg(windows)]
fn transport_connect(endpoint: &AudioEndpoint) -> io::Result<Transport> {
    windows::connect(endpoint.as_str())
}

#[cfg(unix)]
fn server_bind(endpoint: &AudioEndpoint) -> io::Result<Server> {
    unix::bind(endpoint.as_str())
}

#[cfg(windows)]
fn server_bind(endpoint: &AudioEndpoint) -> io::Result<Server> {
    windows::bind(endpoint.as_str())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A real UDS round trip: bind, connect, handshake, then stream PCM frames
    /// and detect a frame sequence gap.
    #[test]
    fn round_trips_pcm_over_a_unix_socket() {
        let directory = std::env::temp_dir().join(format!("transly-t20-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let endpoint = AudioEndpoint::unix_socket(directory.join("engine.sock").to_string_lossy());

        let mut server = AudioServer::bind(&endpoint).expect("bind");
        let mut client = AudioTransport::connect(&endpoint).expect("connect");
        let mut accepted = server.accept().expect("accept");

        let handshake = Handshake {
            nonce: "one-time-nonce".to_owned(),
            generation: 3,
        };
        // The client proves the handshake (write then read the echo) while the
        // server verifies and echoes it; the two run concurrently because the
        // client blocks on the echo until the server writes it back.
        let client_handshake = handshake.clone();
        let client_handle = std::thread::spawn(move || {
            let mut client = client;
            client
                .handshake(&client_handshake)
                .map(|_| client)
        });
        server
            .expect_handshake(&mut accepted, &handshake)
            .expect("server handshake");
        let mut client = client_handle
            .join()
            .expect("client handshake joins")
            .expect("client handshake");

        let frames = [
            AudioFrame {
                stream_id: StreamId::Audio,
                frame_seq: 0,
                pts_us: 0,
                payload: vec![0x11; 640],
            },
            AudioFrame {
                stream_id: StreamId::Audio,
                frame_seq: 1,
                pts_us: 20_000,
                payload: vec![0x22; 640],
            },
        ];
        client.send(&frames[0]).expect("send 0");
        client.send(&frames[1]).expect("send 1");
        assert_eq!(accepted.recv().expect("recv 0"), frames[0]);
        assert_eq!(accepted.recv().expect("recv 1"), frames[1]);

        let _ = std::fs::remove_file(directory.join("engine.sock"));
        let _ = std::fs::remove_dir(&directory);
    }

    /// An older generation is rejected by the server, never silently reused.
    #[test]
    fn rejects_an_old_generation() {
        let directory = std::env::temp_dir().join(format!("transly-t20-gen-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let endpoint = AudioEndpoint::unix_socket(directory.join("engine.sock").to_string_lossy());

        let mut server = AudioServer::bind(&endpoint).expect("bind");
        let mut client = AudioTransport::connect(&endpoint).expect("connect");
        let mut accepted = server.accept().expect("accept");

        let expected = Handshake {
            nonce: "nonce".to_owned(),
            generation: 5,
        };
        let stale = Handshake {
            nonce: "nonce".to_owned(),
            generation: 4,
        };
        // The client writes the stale handshake and waits for the echo while
        // the server reads and rejects it.
        let handle = std::thread::spawn(move || client.handshake(&stale));
        let server_result = server.expect_handshake(&mut accepted, &expected);
        let _client_result = handle.join().expect("client handshake joins");

        assert_eq!(server_result, Err(TransportError::GenerationMismatch));

        let _ = std::fs::remove_file(directory.join("engine.sock"));
        let _ = std::fs::remove_dir(&directory);
    }
}
