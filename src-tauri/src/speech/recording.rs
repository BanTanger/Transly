//! The recording loop: capture PCM frames into a bounded write buffer and drain
//! them to a WAV sink, with the frozen preflight and overrun limits.
//!
//! The loop is deliberately two-threaded: the capture side pulls one 20 ms frame
//! at a time and pushes it into a bounded channel (100 frames = 2 s); the writer
//! side drains that channel to disk. If the disk falls 2 s behind, the channel
//! fills and the recording stops with [`OverrunReason::WriteBufferFull`] instead
//! of silently dropping frames. The control surface never blocks on either
//! thread: the caller runs [`record`] on a background thread, and the command
//! layer stays responsive to `ping`.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TrySendError;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

use transly_capture::{
    AudioCaptureError, AudioStream, PcmFrame, PCM_FRAME_BYTES, PCM_FRAME_MILLIS,
};

/// The frozen recording limits. `Default` is the product value; a test or the
/// backpressure scenario may shrink them to trigger a limit without running for
/// hours or allocating gigabytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingLimits {
    /// Maximum captured duration in milliseconds (product: 4 hours).
    pub max_duration_ms: u64,
    /// Maximum WAV data size in bytes (product: 2 GiB).
    pub max_bytes: u64,
    /// Free-disk floor below which the recording stops (product: 128 MiB).
    pub min_free_disk: u64,
    /// Write-buffer depth in 20 ms frames (product: 100 = 2 s).
    pub write_buffer_frames: usize,
}

impl Default for RecordingLimits {
    fn default() -> Self {
        Self {
            max_duration_ms: 4 * 60 * 60 * 1000,
            max_bytes: 2 * 1024 * 1024 * 1024,
            min_free_disk: 128 * 1024 * 1024,
            write_buffer_frames: 100,
        }
    }
}

/// Why a recording stopped early, keeping the bytes already captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverrunReason {
    /// The disk fell 2 s (the full buffer) behind the capture.
    WriteBufferFull,
    /// Free disk dropped below [`RecordingLimits::min_free_disk`].
    DiskLow,
    /// The captured duration reached [`RecordingLimits::max_duration_ms`].
    DurationLimit,
    /// The captured data reached [`RecordingLimits::max_bytes`].
    ByteLimit,
}

/// How a recording ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingEnd {
    /// The user stopped it; the WAV is complete up to the stop.
    Stopped,
    /// A limit or the disk forced an early stop; the written part is kept.
    Overrun(OverrunReason),
    /// The device disappeared mid-recording.
    DeviceLost,
    /// The capability was denied after capture began.
    PermissionDenied,
    /// The platform has no implementation for the source.
    Unsupported,
    /// The disk write failed.
    StorageFull,
}

/// What a finished recording produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingResult {
    pub end: RecordingEnd,
    /// Total WAV size in bytes (header included), from the sink's `finish`.
    pub byte_size: u64,
    /// Frames written to the sink.
    pub frame_count: u64,
    /// Captured duration in milliseconds.
    pub duration_ms: u64,
}

/// The disk side of a recording. The product uses a WAV file; tests and the
/// backpressure scenario inject a slow or failing sink.
pub trait RecordingSink: Send {
    fn write_frame(&mut self, pcm: &[u8]) -> io::Result<()>;
    /// Flush and finalize; returns the total byte size.
    fn finish(self: Box<Self>) -> io::Result<u64>;
}

/// A sink that discards frames but counts them, for behaviour-only tests.
pub struct CountingSink {
    pub bytes: u64,
    pub frames: u64,
    /// Delay before each write, to model a slow disk.
    pub write_delay: std::time::Duration,
}

impl RecordingSink for CountingSink {
    fn write_frame(&mut self, pcm: &[u8]) -> io::Result<()> {
        if !self.write_delay.is_zero() {
            std::thread::sleep(self.write_delay);
        }
        self.bytes += pcm.len() as u64;
        self.frames += 1;
        Ok(())
    }

    fn finish(self: Box<Self>) -> io::Result<u64> {
        Ok(self.bytes)
    }
}

/// Run one recording to completion on the calling thread. `stop` is polled
/// between frames; `disk_free` reports the available bytes at each write.
///
/// Returns only after the writer thread has drained and finalized, so the
/// caller can immediately read the produced bytes.
pub fn record(
    mut stream: Box<dyn AudioStream>,
    sink: Box<dyn RecordingSink>,
    limits: &RecordingLimits,
    disk_free: Arc<dyn Fn() -> u64 + Send + Sync>,
    stop: Arc<AtomicBool>,
) -> RecordingResult {
    let (sender, receiver) = mpsc::sync_channel::<PcmFrame>(limits.write_buffer_frames);
    let end = Arc::new(Mutex::new(None::<RecordingEnd>));

    let writer_end = Arc::clone(&end);
    let writer: JoinHandle<(u64, u64)> = std::thread::Builder::new()
        .name("transly-audio-writer".to_owned())
        .spawn({
            let limits = *limits;
            move || {
                let mut sink = sink;
                let mut frames = 0u64;
                while let Ok(frame) = receiver.recv() {
                    if disk_free() < limits.min_free_disk {
                        set_end(&writer_end, RecordingEnd::Overrun(OverrunReason::DiskLow));
                        break;
                    }
                    if sink.write_frame(frame.as_bytes()).is_err() {
                        set_end(&writer_end, RecordingEnd::StorageFull);
                        break;
                    }
                    frames += 1;
                }
                let byte_size = sink.finish().unwrap_or(0);
                (frames, byte_size)
            }
        })
        .expect("spawn audio writer");

    let mut duration_ms = 0u64;
    let mut bytes = 0u64;
    loop {
        if stop.load(Ordering::SeqCst) {
            set_end(&end, RecordingEnd::Stopped);
            break;
        }
        if duration_ms >= limits.max_duration_ms {
            set_end(&end, RecordingEnd::Overrun(OverrunReason::DurationLimit));
            break;
        }
        if bytes >= limits.max_bytes {
            set_end(&end, RecordingEnd::Overrun(OverrunReason::ByteLimit));
            break;
        }
        match stream.next_frame() {
            Ok(Some(frame)) => match sender.try_send(frame) {
                Ok(()) => {
                    duration_ms += PCM_FRAME_MILLIS;
                    bytes += PCM_FRAME_BYTES as u64;
                }
                Err(TrySendError::Full(_)) => {
                    set_end(&end, RecordingEnd::Overrun(OverrunReason::WriteBufferFull));
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    // The writer ended first (disk low or a write failure).
                    break;
                }
            },
            Ok(None) => {
                // An idle poll with no frame yet: keep polling so a user stop
                // is still observed. A true device loss arrives as
                // `Err(AudioCaptureError::DeviceLost)` below.
                continue;
            }
            Err(AudioCaptureError::DeviceLost) => {
                set_end(&end, RecordingEnd::DeviceLost);
                break;
            }
            Err(AudioCaptureError::PermissionDenied) => {
                set_end(&end, RecordingEnd::PermissionDenied);
                break;
            }
            Err(AudioCaptureError::Unsupported) => {
                set_end(&end, RecordingEnd::Unsupported);
                break;
            }
            Err(AudioCaptureError::Internal) => {
                set_end(&end, RecordingEnd::StorageFull);
                break;
            }
        }
    }
    stream.stop();
    drop(sender);

    let (frame_count, byte_size) = writer
        .join()
        .expect("audio writer thread does not panic");
    let end = end.lock().unwrap_or_else(|p| p.into_inner()).unwrap_or(RecordingEnd::Stopped);
    RecordingResult {
        end,
        byte_size,
        frame_count,
        duration_ms: frame_count * PCM_FRAME_MILLIS,
    }
}

/// Record the first terminal reason; later reasons are ignored, so a limit the
/// capture thread hits cannot overwrite a disk failure the writer saw first.
fn set_end(slot: &Mutex<Option<RecordingEnd>>, reason: RecordingEnd) {
    let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// A synthetic stream that yields frames forever until stopped.
    struct EndlessStream {
        frame: Vec<u8>,
        stopped: Arc<AtomicBool>,
    }

    impl AudioStream for EndlessStream {
        fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
            if self.stopped.load(Ordering::SeqCst) {
                return Ok(None);
            }
            Ok(Some(PcmFrame::from_bytes(self.frame.clone())))
        }

        fn stop(&mut self) {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    fn frame() -> Vec<u8> {
        vec![0u8; 640]
    }

    /// A stream that hands the writer one frame at a time: each frame is
    /// released only after the writer has polled the disk once for the
    /// previous one. The 100-frame buffer can therefore never fill before the
    /// writer's per-frame disk check runs, which pins the overrun reason.
    struct DiskGateStream {
        frame: Vec<u8>,
        sent: usize,
        stopped: Arc<AtomicBool>,
        disk_polls: Arc<AtomicUsize>,
        started_at: std::time::Instant,
    }

    impl AudioStream for DiskGateStream {
        fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
            if self.stopped.load(Ordering::SeqCst) {
                return Ok(None);
            }
            if self.disk_polls.load(Ordering::SeqCst) >= self.sent {
                self.sent += 1;
                return Ok(Some(PcmFrame::from_bytes(self.frame.clone())));
            }
            assert!(
                self.started_at.elapsed() < std::time::Duration::from_secs(30),
                "the writer never polled the disk; the recording loop is stuck"
            );
            std::thread::yield_now();
            Ok(None)
        }

        fn stop(&mut self) {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    /// A sink whose `finish` (run by the writer after it settled the terminal
    /// reason) stops the capture side, so a disk-low recording ends without
    /// the capture thread racing to record a reason of its own.
    struct StopOnFinishSink {
        bytes: u64,
        stop: Arc<AtomicBool>,
    }

    impl RecordingSink for StopOnFinishSink {
        fn write_frame(&mut self, pcm: &[u8]) -> io::Result<()> {
            self.bytes += pcm.len() as u64;
            Ok(())
        }

        fn finish(self: Box<Self>) -> io::Result<u64> {
            self.stop.store(true, Ordering::SeqCst);
            Ok(self.bytes)
        }
    }

    #[test]
    fn frozen_limits_are_4h_2gib_128mib_100_frames() {
        let limits = RecordingLimits::default();
        assert_eq!(limits.max_duration_ms, 4 * 60 * 60 * 1000);
        assert_eq!(limits.max_bytes, 2 * 1024 * 1024 * 1024);
        assert_eq!(limits.min_free_disk, 128 * 1024 * 1024);
        assert_eq!(limits.write_buffer_frames, 100);
    }

    #[test]
    fn a_slow_disk_fills_the_write_buffer_and_overruns() {
        let stop = Arc::new(AtomicBool::new(false));
        let limits = RecordingLimits {
            write_buffer_frames: 2,
            ..RecordingLimits::default()
        };
        let sink = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::from_millis(5),
        });
        let stream: Box<dyn AudioStream> = Box::new(EndlessStream {
            frame: frame(),
            stopped: Arc::clone(&stop),
        });
        let result = record(stream, sink, &limits, Arc::new(|| u64::MAX), Arc::clone(&stop));
        assert_eq!(
            result.end,
            RecordingEnd::Overrun(OverrunReason::WriteBufferFull)
        );
        // The frames already drained to disk are kept; the rest were dropped.
        assert!(result.frame_count > 0);
    }

    #[test]
    fn low_disk_stops_and_keeps_the_written_part() {
        let stop = Arc::new(AtomicBool::new(false));
        let limits = RecordingLimits::default();
        // The disk is healthy for the writer's first frame and low afterwards,
        // so one frame is already written when the disk check fires.
        let disk_polls = Arc::new(AtomicUsize::new(0));
        let sink = Box::new(StopOnFinishSink {
            bytes: 0,
            stop: Arc::clone(&stop),
        });
        let stream: Box<dyn AudioStream> = Box::new(DiskGateStream {
            frame: frame(),
            sent: 0,
            stopped: Arc::clone(&stop),
            disk_polls: Arc::clone(&disk_polls),
            started_at: std::time::Instant::now(),
        });
        let disk_free = {
            let disk_polls = Arc::clone(&disk_polls);
            Arc::new(move || {
                if disk_polls.fetch_add(1, Ordering::SeqCst) == 0 {
                    u64::MAX
                } else {
                    64 * 1024 * 1024
                }
            })
        };
        let result = record(stream, sink, &limits, disk_free, Arc::clone(&stop));
        assert_eq!(result.end, RecordingEnd::Overrun(OverrunReason::DiskLow));
        // The frame written before the disk check fired is kept.
        assert_eq!(result.frame_count, 1);
        assert_eq!(result.byte_size, PCM_FRAME_BYTES as u64);
    }

    #[test]
    fn duration_limit_stops_and_keeps_the_written_part() {
        let stop = Arc::new(AtomicBool::new(false));
        let limits = RecordingLimits {
            max_duration_ms: 60,
            ..RecordingLimits::default()
        };
        let sink = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let stream: Box<dyn AudioStream> = Box::new(EndlessStream {
            frame: frame(),
            stopped: Arc::clone(&stop),
        });
        let result = record(stream, sink, &limits, Arc::new(|| u64::MAX), Arc::clone(&stop));
        assert_eq!(
            result.end,
            RecordingEnd::Overrun(OverrunReason::DurationLimit)
        );
    }

    #[test]
    fn a_user_stop_is_not_an_overrun() {
        let stop = Arc::new(AtomicBool::new(false));
        let limits = RecordingLimits::default();
        let sink = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let stream: Box<dyn AudioStream> = Box::new(EndlessStream {
            frame: frame(),
            stopped: Arc::clone(&stop),
        });
        // Stop immediately, before any frame is captured, and accept a clean
        // stop with zero frames.
        let result = record(
            stream,
            sink,
            &limits,
            Arc::new(|| u64::MAX),
            Arc::new(AtomicBool::new(true)),
        );
        assert_eq!(result.end, RecordingEnd::Stopped);
        assert_eq!(result.frame_count, 0);
    }

    /// A synthetic stream that reports no frame (an idle poll) until the
    /// recording is stopped. The small sleep models the platform's 200 ms
    /// `recv_timeout` without spinning the recording loop.
    struct IdleStream;

    impl AudioStream for IdleStream {
        fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
            std::thread::sleep(std::time::Duration::from_millis(1));
            Ok(None)
        }

        fn stop(&mut self) {}
    }

    #[test]
    fn an_idle_capture_is_not_a_device_loss() {
        let stop = Arc::new(AtomicBool::new(false));
        let limits = RecordingLimits::default();
        let sink = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let record_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            record(
                Box::new(IdleStream),
                sink,
                &limits,
                Arc::new(|| u64::MAX),
                record_stop,
            )
        });
        // Let the recording observe the idle poll, then stop it: an idle
        // capture must report a clean stop, never a device loss.
        std::thread::sleep(std::time::Duration::from_millis(10));
        stop.store(true, Ordering::SeqCst);
        let result = handle.join().expect("record thread");
        assert_eq!(result.end, RecordingEnd::Stopped);
        assert_eq!(result.frame_count, 0);
    }

    #[test]
    fn a_disconnected_capture_is_a_device_loss() {
        struct LostStream;
        impl AudioStream for LostStream {
            fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
                Err(AudioCaptureError::DeviceLost)
            }

            fn stop(&mut self) {}
        }
        let stop = Arc::new(AtomicBool::new(false));
        let limits = RecordingLimits::default();
        let sink = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let result = record(
            Box::new(LostStream),
            sink,
            &limits,
            Arc::new(|| u64::MAX),
            Arc::clone(&stop),
        );
        assert_eq!(result.end, RecordingEnd::DeviceLost);
    }
}
