//! Minimal PCM WAV writer for the recording loop.
//!
//! Fixed format: RIFF/WAVE, PCM, mono, 16 kHz, signed 16-bit little-endian.
//! The header is written with placeholder sizes and patched on finalize, so a
//! recording that stops early (user stop, `AUDIO_OVERRUN`, device lost) still
//! yields a valid WAV containing exactly the frames captured before the stop.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

const SAMPLE_RATE: u32 = 16_000;
const CHANNELS: u16 = 1;
const BITS_PER_SAMPLE: u16 = 16;
const BYTES_PER_SAMPLE: u32 = (BITS_PER_SAMPLE / 8) as u32;
const BYTE_RATE: u32 = SAMPLE_RATE * CHANNELS as u32 * BYTES_PER_SAMPLE;
const BLOCK_ALIGN: u16 = (CHANNELS * (BITS_PER_SAMPLE / 8)) as u16;

/// A WAV file being streamed to. Frames are appended with [`WavWriter::write_frame`];
/// [`WavWriter::finalize`] patches the header sizes and returns
/// `(byte_size, frame_count)`.
pub(crate) struct WavWriter {
    file: File,
    data_bytes: u64,
    frame_count: u64,
}

impl WavWriter {
    pub(crate) fn new(path: &Path) -> io::Result<Self> {
        let mut file = File::create(path)?;
        file.write_all(&header(0))?;
        Ok(Self {
            file,
            data_bytes: 0,
            frame_count: 0,
        })
    }

    pub(crate) fn write_frame(&mut self, pcm: &[u8]) -> io::Result<()> {
        self.file.write_all(pcm)?;
        self.data_bytes += pcm.len() as u64;
        self.frame_count += 1;
        Ok(())
    }

    /// Flush and patch the RIFF and data sizes. Returns `(byte_size, frame_count)`.
    pub(crate) fn finalize(mut self) -> io::Result<(u64, u64)> {
        self.file.flush()?;
        // RIFF chunk size at offset 4.
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&(36u32 + self.data_bytes as u32).to_le_bytes())?;
        // data chunk size at offset 40.
        self.file.seek(SeekFrom::Start(40))?;
        self.file.write_all(&(self.data_bytes as u32).to_le_bytes())?;
        self.file.sync_all()?;
        let byte_size = 44u64 + self.data_bytes;
        Ok((byte_size, self.frame_count))
    }
}

/// The 44-byte RIFF/WAVE header with `data_size` in the two size fields.
fn header(data_size: u32) -> [u8; 44] {
    let mut bytes = [0u8; 44];
    bytes[0..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&(36u32 + data_size).to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes[12..16].copy_from_slice(b"fmt ");
    bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    bytes[22..24].copy_from_slice(&CHANNELS.to_le_bytes());
    bytes[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes[28..32].copy_from_slice(&BYTE_RATE.to_le_bytes());
    bytes[32..34].copy_from_slice(&BLOCK_ALIGN.to_le_bytes());
    bytes[34..36].copy_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..44].copy_from_slice(&data_size.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_valid_wav_and_patches_sizes() {
        let directory = std::env::temp_dir().join(format!("transly-wav-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let path = directory.join("recording.wav");
        let mut writer = WavWriter::new(&path).expect("create");
        let frame = vec![0u8; 640];
        for _ in 0..3 {
            writer.write_frame(&frame).expect("write");
        }
        let (byte_size, frame_count) = writer.finalize().expect("finalize");
        assert_eq!(frame_count, 3);
        assert_eq!(byte_size, 44 + 3 * 640);

        let bytes = std::fs::read(&path).expect("read back");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        // RIFF size = 36 + data size.
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 3 * 640);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 3 * 640);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&directory);
    }
}
