// Backpressure and fault coverage for the T20 recording loop.
//
// The overrun limits (2 s write buffer, 128 MiB disk floor, 4 h duration,
// 2 GiB data) are frozen at `RecordingLimits::default()` in the command path,
// so triggering them there would need a genuinely slow disk or hours of
// capture. The overrun behaviour is therefore exercised against the real
// `transly_app::speech::recording::record` loop with a scripted stream and a
// slow / failing sink: this is the exact loop `desktop_start_capture` runs on
// its background thread, never a fabricated success. The one fault the command
// path can reach deterministically, a device lost mid-recording, is driven
// through `desktop_start_capture` / `desktop_stop_capture`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use transly_app::jobs::{JobHost, JobHostConfig};
use transly_app::speech::recording::{
    record, CountingSink, OverrunReason, RecordingEnd, RecordingLimits, RecordingSink,
};
use transly_capture::{
    AudioCaptureError, AudioDevice, AudioSource, AudioStream, FakePlatform, PcmFrame,
};
use transly_runtime::engine::EngineLaunch;

use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario speech-backpressure --faults all

The frozen overrun limits (2 s write buffer, 128 MiB disk floor, 4 h duration,
2 GiB data) and a device lost mid-recording, each proven to keep the written
part and to never fabricate a frame.";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "speech-backpressure",
        description: "recording overrun limits and device-lost keep the written part",
        run,
    }]
}

/// A scripted endless stream: it yields a 640-byte frame forever until stopped,
/// so the recording loop can hit a limit deterministically. A small per-frame
/// delay keeps the writer thread scheduled, so a disk-low or duration limit the
/// writer records cannot lose a race to the capture thread filling the buffer.
struct EndlessStream {
    frame: Vec<u8>,
    stopped: Arc<AtomicBool>,
}

impl AudioStream for EndlessStream {
    fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
        Ok(Some(PcmFrame::from_bytes(self.frame.clone())))
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

fn run(arguments: &[String]) -> Result<(), String> {
    if arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        eprintln!("{USAGE}");
        return Ok(());
    }
    if arguments.len() != 2 || arguments[0] != "--faults" || arguments[1] != "all" {
        return Err("usage: transly-driver scenario speech-backpressure --faults all".to_owned());
    }
    execute()
}

fn execute() -> Result<(), String> {
    overrun_limits()?;
    device_lost_via_commands()?;
    println!(
        "speech-backpressure: write-buffer, disk-low, duration and byte limits overrun \
         keeping the written part; device-lost keeps the captured frames and enqueues"
    );
    Ok(())
}

fn endless() -> EndlessStream {
    EndlessStream {
        frame: vec![0u8; 640],
        stopped: Arc::new(AtomicBool::new(false)),
    }
}

fn overrun_limits() -> Result<(), String> {
    // Write buffer: two frames deep, a slow sink. The capture side fills the
    // buffer and the loop stops with WriteBufferFull, keeping drained frames.
    {
        let limits = RecordingLimits {
            write_buffer_frames: 2,
            ..RecordingLimits::default()
        };
        let sink: Box<dyn RecordingSink> = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::from_millis(5),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let result = record(
            Box::new(endless()),
            sink,
            &limits,
            Arc::new(|| u64::MAX),
            Arc::clone(&stop),
        );
        check(
            result.end == RecordingEnd::Overrun(OverrunReason::WriteBufferFull),
            || format!("write buffer end was {:?}", result.end),
        )?;
        check(result.frame_count > 0, || {
            "write-buffer overrun dropped every frame".to_owned()
        })?;
    }

    // Disk low: the writer sees fewer than 128 MiB free and stops before writing.
    {
        let limits = RecordingLimits::default();
        let sink: Box<dyn RecordingSink> = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let result = record(
            Box::new(endless()),
            sink,
            &limits,
            Arc::new(|| 64 * 1024 * 1024),
            Arc::clone(&stop),
        );
        check(
            result.end == RecordingEnd::Overrun(OverrunReason::DiskLow),
            || format!("disk-low end was {:?}", result.end),
        )?;
    }

    // Duration limit: three 20 ms frames.
    {
        let limits = RecordingLimits {
            max_duration_ms: 60,
            ..RecordingLimits::default()
        };
        let sink: Box<dyn RecordingSink> = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let result = record(
            Box::new(endless()),
            sink,
            &limits,
            Arc::new(|| u64::MAX),
            Arc::clone(&stop),
        );
        check(
            result.end == RecordingEnd::Overrun(OverrunReason::DurationLimit),
            || format!("duration end was {:?}", result.end),
        )?;
        check(result.frame_count == 3, || {
            format!("duration limit wrote {} frames, expected 3", result.frame_count)
        })?;
    }

    // Byte limit: one 640-byte frame then the data floor is reached.
    {
        let limits = RecordingLimits {
            max_bytes: 640,
            ..RecordingLimits::default()
        };
        let sink: Box<dyn RecordingSink> = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let result = record(
            Box::new(endless()),
            sink,
            &limits,
            Arc::new(|| u64::MAX),
            Arc::clone(&stop),
        );
        check(
            result.end == RecordingEnd::Overrun(OverrunReason::ByteLimit),
            || format!("byte-limit end was {:?}", result.end),
        )?;
        check(result.frame_count == 1, || {
            format!("byte limit wrote {} frames, expected 1", result.frame_count)
        })?;
    }

    // A user stop is not an overrun.
    {
        let limits = RecordingLimits::default();
        let sink: Box<dyn RecordingSink> = Box::new(CountingSink {
            bytes: 0,
            frames: 0,
            write_delay: std::time::Duration::ZERO,
        });
        let result = record(
            Box::new(endless()),
            sink,
            &limits,
            Arc::new(|| u64::MAX),
            Arc::new(AtomicBool::new(true)),
        );
        check(
            result.end == RecordingEnd::Stopped,
            || format!("clean stop end was {:?}", result.end),
        )?;
    }
    Ok(())
}

/// A device that disappears after three frames: the recording keeps the three
/// captured frames, ends `device_lost`, and still enqueues the written part as
/// a `job_temp` Asset. Driven through the frozen command path only.
fn device_lost_via_commands() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|error| format!("create data root: {error}"))?;
    let platform = Arc::new(
        FakePlatform::new()
            .with_audio_devices(
                AudioSource::Microphone,
                vec![AudioDevice::new("mic", "Microphone")],
            )
            .with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]])
            .with_audio_stream_error(3, AudioCaptureError::DeviceLost),
    );
    let host = JobHost::open_hermetic(
        JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("transly-driver-engine-unused"),
        )
        .with_capture(platform.clone())
        .without_worker(),
    )
    .map_err(|error| format!("open hermetic host: {error:?}"))?;

    let start: Value = host
        .invoke(
            "desktop_start_capture",
            json!({ "kind": "microphone", "options": { "device_id": "mic" } }),
        )
        .map_err(|error| format!("start failed: {error:?}"))?;
    let capture_id = start["capture_id"]
        .as_str()
        .ok_or("start has no capture_id")?
        .to_owned();

    // Give the recording thread time to pull its three real-time frames and hit
    // the injected device loss before the stop is issued.
    std::thread::sleep(std::time::Duration::from_millis(200));

    let stop: Value = host
        .invoke("desktop_stop_capture", json!({ "capture_id": capture_id }))
        .map_err(|error| format!("stop failed: {error:?}"))?;
    check(stop["outcome"] == "device_lost", || {
        format!("device-lost outcome was {:?}", stop["outcome"])
    })?;

    // The written part is kept: a job_temp Asset exists with the three frames.
    let database = transly_store::Database::open(root.path())
        .map_err(|error| format!("open store: {error:?}"))?;
    let (count, bytes) = database
        .read(|connection| {
            let row = connection.query_row(
                "SELECT COUNT(*), COALESCE(SUM(byte_size), 0) FROM asset WHERE retention = 'job_temp'",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )?;
            Ok(row)
        })
        .map_err(|error| format!("read asset summary: {error:?}"))?;
    drop(database);
    check(count == 1, || format!("expected 1 job_temp asset, got {count}"))?;
    check(bytes == 44 + 3 * 640, || {
        format!("device-lost kept {bytes} bytes, expected {}", 44 + 3 * 640)
    })?;

    host.shutdown();
    Ok(())
}

fn check(condition: bool, message: impl FnOnce() -> String) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message())
    }
}
