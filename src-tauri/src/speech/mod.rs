//! Speech recording: capture to a temp WAV, stop-to-enqueue, and explicit save.
//!
//! A recording is pure capture: no `Document`, `Job`, `Segment` or inference
//! call exists before the user stops. Stop finalizes the WAV, registers it as a
//! `job_temp` audio Asset, creates a `speech` Document and a queued `speech`
//! Job, then enqueues it on the ordinary Job queue. `retain_recording` only
//! flips that Asset to `persistent`; an unsaved recording is deleted with the
//! Job's generation on finish/cancel/exit.
//!
//! T33 owns the recording view and subtitle bar; T21 owns launcher/tray/history
//! integration. This module delivers the capture, the transport preflight and
//! the stop-to-enqueue path.

pub mod recording;
mod wav;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::{json, Value};

use transly_capture::AudioSource;
use transly_core::{
    ApiError, Asset, AssetKind, AssetMetadata, AttemptReason, Document, DocumentFlags,
    DocumentKind, DocumentMetadata, ErrorCode, Id, Job, JobAttempt, JobAttemptParameters,
    JobCheckpoint, JobExecution, JobOptions, JobState, OutputFormat, Pipeline, Progress,
    ProgressUnit, ProviderDefaults, ReadingDirection, Retention, SourceRef, SourceSpeechTag,
    Stage, Time,
};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::keywords::keyword_rules_version;
use crate::jobs::text;
use crate::jobs::util::{canonical_digest, label, new_id, now, sha256_str};

use recording::{record, RecordingEnd, RecordingLimits, RecordingResult, RecordingSink};

/// The WAV file name a recording is stored under inside its Job generation.
const RECORDING_FILE: &str = "recording.wav";

/// One active recording. Only one may exist at a time (`docs/design/15-data-model.md`
/// §2.12), so the state holds an `Option`.
pub(crate) struct SpeechState {
    active: Mutex<Option<Arc<ActiveRecording>>>,
}

impl Default for SpeechState {
    fn default() -> Self {
        Self {
            active: Mutex::new(None),
        }
    }
}

impl SpeechState {
    /// The capture id of the active recording, if any.
    pub(crate) fn active_capture_id(&self) -> Option<String> {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|recording| recording.capture_id.clone())
    }

    /// Stop and discard the active recording, deleting its temp WAV. Called at
    /// exit so an unsaved in-flight recording never leaks into `$TMPDIR`; a
    /// recording already enqueued by `desktop_stop_capture` is no longer active,
    /// so only an in-flight capture reaches this path.
    pub(crate) fn discard_active(&self) {
        let recording = self
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some(recording) = recording else {
            return;
        };
        recording.stop.store(true, Ordering::SeqCst);
        let handle = recording
            .handle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(handle) = handle {
            // Join the capture thread so the writer finalizes the WAV header;
            // only then is the file safe to remove.
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&recording.wav_path);
    }

    /// Discard the active recording when its capture thread has already ended
    /// with a terminal device or permission failure. A mid-recording device
    /// loss leaves the slot populated until the next `start`; clearing it here
    /// lets a new recording begin without an app restart. A recording that is
    /// still running (or ended any other way) is left alone.
    pub(crate) fn discard_ended(&self) {
        let ended = {
            let active = self.active.lock().unwrap_or_else(|p| p.into_inner());
            let Some(recording) = active.as_ref() else {
                return;
            };
            // Copy the end state out so the inner lock guard drops before the
            // outer `active` guard; `RecordingEnd` is `Copy`.
            let end = *recording.end.lock().unwrap_or_else(|p| p.into_inner());
            matches!(
                end,
                Some(RecordingEnd::DeviceLost) | Some(RecordingEnd::PermissionDenied)
            )
        };
        if ended {
            self.discard_active();
        }
    }
}

struct ActiveRecording {
    capture_id: String,
    started_at: Time,
    stop: Arc<AtomicBool>,
    wav_path: PathBuf,
    handle: Mutex<Option<JoinHandle<RecordingResult>>>,
    /// How the capture thread ended, set as soon as the loop exits so the
    /// recording view can surface a mid-recording device loss instead of a
    /// timer that keeps counting against a dead device.
    end: Arc<Mutex<Option<RecordingEnd>>>,
}

/// The frozen `desktop_start_capture` projection for an audio source.
fn start(host: &Host, source: AudioSource, device_id: Option<String>) -> Result<Value, ApiError> {
    let state = &host.speech;
    // A device lost or permission denied mid-recording already ended the
    // capture; discard it so a new recording can start without a restart.
    state.discard_ended();
    {
        let mut active = state.active.lock().unwrap_or_else(|p| p.into_inner());
        if active.is_some() {
            return Err(api_error(
                ErrorCode::InvalidArgument,
                "speech.already_recording",
                false,
            ));
        }
        // Ask the OS once for the matching capability; a denial is sticky and is
        // never silently replaced by the other source.
        let capability = match source {
            AudioSource::SystemAudio => transly_capture::Capability::SystemAudio,
            AudioSource::Microphone => transly_capture::Capability::Microphone,
        };
        let mut permissions = host.capture.permissions();
        let status = permissions.request(&**host.capture.platform(), capability);
        match status {
            transly_capture::PermissionStatus::Granted
            | transly_capture::PermissionStatus::NotRequired => {}
            // A platform without the source is a missing capability, never a
            // user denial: the visual surface reports it as `SourceUnavailable`,
            // and an unsupported audio source must not pretend the user refused.
            transly_capture::PermissionStatus::Unsupported => {
                return Err(api_error(
                    ErrorCode::SourceUnavailable,
                    "speech.unsupported_source",
                    false,
                ));
            }
            _ => {
                return Err(api_error(
                    ErrorCode::PermissionDenied,
                    "speech.permission_denied",
                    false,
                ));
            }
        }

        // The WAV is written to the temp directory; the preflight and the
        // per-frame disk floor must check that volume, not the data root the
        // copy later lands in. Below the floor the recording is refused, never
        // started and then immediately aborted.
        let capture_id = new_id().as_str().to_owned();
        let wav_path = std::env::temp_dir().join(format!("transly-recording-{capture_id}.wav"));
        let wav_volume = wav_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        let limits = RecordingLimits::default();
        if free_disk(&wav_volume) < limits.min_free_disk {
            return Err(api_error(
                ErrorCode::StorageFull,
                "speech.insufficient_disk",
                false,
            ));
        }

        let stream = host
            .capture
            .platform()
            .start_capture(source, device_id.as_deref())
            .map_err(|error| match error {
                transly_capture::AudioCaptureError::PermissionDenied => api_error(
                    ErrorCode::PermissionDenied,
                    "speech.permission_denied",
                    false,
                ),
                transly_capture::AudioCaptureError::DeviceLost => api_error(
                    ErrorCode::SourceUnavailable,
                    "speech.device_lost",
                    false,
                ),
                transly_capture::AudioCaptureError::Unsupported => api_error(
                    ErrorCode::SourceUnavailable,
                    "speech.unsupported_source",
                    false,
                ),
                transly_capture::AudioCaptureError::Internal => {
                    api_error(ErrorCode::InternalError, "speech.capture_failed", true)
                }
            })?;

        let stop = Arc::new(AtomicBool::new(false));
        let sink = WavSink::open(&wav_path).map_err(|_| {
            api_error(ErrorCode::StorageError, "speech.capture_failed", true)
        })?;
        let end = Arc::new(Mutex::new(None::<RecordingEnd>));
        let recording = Arc::new(ActiveRecording {
            capture_id: capture_id.clone(),
            started_at: now(),
            stop: Arc::clone(&stop),
            wav_path,
            handle: Mutex::new(None),
            end: Arc::clone(&end),
        });
        let thread_stop = Arc::clone(&stop);
        let thread_end = Arc::clone(&end);
        let thread = std::thread::Builder::new()
            .name("transly-audio-capture".to_owned())
            .spawn(move || {
                let volume = wav_volume.clone();
                let disk_free = Arc::new(move || free_disk(&volume));
                let result = record(stream, Box::new(sink), &limits, disk_free, thread_stop);
                *thread_end.lock().unwrap_or_else(|p| p.into_inner()) = Some(result.end);
                result
            })
            .expect("spawn audio capture");
        *recording.handle.lock().unwrap_or_else(|p| p.into_inner()) = Some(thread);
        *active = Some(Arc::clone(&recording));

        Ok(json!({
            "capture_id": capture_id,
            "source": source,
            "device_id": device_id,
            "state": "recording",
            "started_at": recording.started_at,
        }))
    }
}

/// Stop one recording and enqueue its WAV as a `job_temp` Asset on the ordinary
/// Job queue. Only after this call does any `Document`, `Job` or `Segment` exist.
fn stop(host: &Host, capture_id: &str) -> Result<Value, ApiError> {
    let recording = {
        let mut active = host
            .speech
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match active.as_ref() {
            Some(current) if current.capture_id == capture_id => active.take(),
            _ => {
                // Not an audio recording: the visual capture surface owns the
                // idempotent acknowledgement for any other capture id.
                return Ok(json!({ "capture_id": capture_id, "cancelled": true }));
            }
        }
    };
    let recording = recording.expect("taken above");
    recording.stop.store(true, Ordering::SeqCst);
    let handle = recording
        .handle
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
        .ok_or_else(|| api_error(ErrorCode::InternalError, "speech.capture_failed", true))?;
    let result = handle
        .join()
        .map_err(|_| api_error(ErrorCode::InternalError, "speech.capture_failed", true))?;

    enqueue(host, &recording, result)
}

/// Register the finished WAV as a `job_temp` Asset, create the `speech` Document
/// and Job, and enqueue. The temp file is removed after it is copied into the
/// Job generation directory.
fn enqueue(host: &Host, recording: &ActiveRecording, result: RecordingResult) -> Result<Value, ApiError> {
    // Stream the WAV's SHA-256 instead of reading up to 2 GiB resident; the
    // digest is what the Asset and fingerprints record.
    let wav_sha = stream_sha256(&recording.wav_path).map_err(|_| {
        api_error(ErrorCode::StorageError, "speech.capture_failed", true)
    })?;

    let source_lang = auto_lang();
    // A recording never needs a provider to enqueue: transcription resolves
    // the provider when the speech stage runner lands (T33/T21). The target
    // language and quality come from Settings, exactly as `resolve_options`
    // would have picked them, but no provider or execution fingerprint is
    // required here.
    let settings = host
        .db
        .get_settings()
        .map_err(crate::jobs::JobFailure::from)?
        .map(|record| record.value)
        .unwrap_or_default();
    let target_lang = settings.target_lang.clone();
    let quality = settings.quality;

    let options = JobOptions {
        quality,
        target_lang: target_lang.clone(),
        provider_profile_id: None,
        source_lang: None,
        output_format: OutputFormat::None,
        bilingual: false,
        polish: false,
        allow_stale_user: false,
        rerun_nonce: None,
        selected_segment_ids: Vec::new(),
        keyword_rules_version: keyword_rules_version(),
        pipeline_schema_version: 1,
    };
    let options_fingerprint = text::options_digest(&options);
    let input_fingerprint = speech_input_digest(host, &wav_sha, &source_lang, &target_lang)
        .map_err(|failure| failure.to_api())?;

    let document_id = new_id();
    let client_request_id = new_id();
    let idempotency_key = text::idempotency_digest(
        &client_request_id,
        &document_id,
        Pipeline::Speech,
        &input_fingerprint,
        &options_fingerprint,
    );
    let at = now();
    let execution = sha256_str(&format!("speech.v1:{}:{}", document_id, wav_sha.as_str()));
    let job = Job {
        id: new_id(),
        document_id: Some(document_id.clone()),
        pipeline: Pipeline::Speech,
        state: JobState::Queued,
        stage: Stage::Ingest,
        attempt: 1,
        generation: 1,
        client_request_id,
        idempotency_key,
        input_fingerprint: input_fingerprint.clone(),
        options_fingerprint: options_fingerprint.clone(),
        provider_profile_id: None,
        provider_profile_revision: None,
        execution_fingerprint: execution.clone(),
        execution: JobExecution {
            requested_fingerprint: execution.clone(),
            attempts: vec![JobAttempt {
                attempt: 1,
                generation: 1,
                effective_fingerprint: execution,
                model_asset_id: None,
                model_manifest_hash: None,
                model_file_hashes: Vec::new(),
                parameters: JobAttemptParameters {
                    runtime: None,
                    defaults: speech_provider_defaults(),
                    quality,
                },
                reason: AttemptReason::Initial,
                committed_any: false,
            }],
        },
        options: options.clone(),
        checkpoint: JobCheckpoint {
            version: 1,
            stage: Stage::Ingest,
            input_fingerprint,
            options_fingerprint,
            document_revision: Some(1),
            committed_units: Vec::new(),
            asr: None,
            volatile_input_required: false,
        },
        progress: Progress {
            completed: 0,
            total: None,
            unit: ProgressUnit::Segment,
        },
        warnings: Vec::new(),
        error: None,
        cancel_requested: false,
        terminal_outcome: None,
        event_seq: 0,
        created_at: at.clone(),
        updated_at: at.clone(),
        finished_at: None,
    };
    let session_label = label(&format!("recording-{}", &recording.capture_id[..12]));
    let document = Document {
        id: document_id.clone(),
        kind: DocumentKind::Speech,
        title: session_label.clone(),
        source_lang: source_lang.clone(),
        target_lang: target_lang.clone(),
        source_ref: SourceRef::Speech(transly_core::SpeechSourceRef {
            kind: SourceSpeechTag::Speech,
            session_label,
        }),
        source_fingerprint: wav_sha.clone(),
        revision: 1,
        flags: DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: crate::jobs::keywords::keyword_rules_version(),
        },
        metadata: DocumentMetadata {
            author: None,
            published_at: None,
            site_name: None,
            description: None,
            page_count: None,
            reading_direction: ReadingDirection::Ltr,
            extractor_version: label("speech.v1"),
            pipeline_schema_version: 1,
        },
        created_at: at.clone(),
        updated_at: at.clone(),
    };

    // The WAV lives inside the Job's generation directory (the `job_temp` layout)
    // so the generation sweep removes it unless `retain_recording` promotes it.
    let job_id = job.id.clone();
    let relative_path = transly_store::Assets::job_relative_path(&job_id, 1, RECORDING_FILE)
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
    let job_directory = host
        .assets
        .create_job_directory(&job_id, 1)
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
    std::fs::copy(&recording.wav_path, job_directory.join(RECORDING_FILE)).map_err(|_| {
        api_error(ErrorCode::StorageError, "speech.capture_failed", true)
    })?;

    let asset_id = new_id();
    let asset = Asset {
        id: asset_id.clone(),
        document_id: Some(document_id.clone()),
        job_id: Some(job_id.clone()),
        parent_asset_id: None,
        kind: AssetKind::Audio,
        retention: Retention::JobTemp,
        relative_path,
        sha256: Some(wav_sha),
        mime_type: "audio/wav".to_owned(),
        byte_size: result.byte_size,
        page_index: None,
        width_px: None,
        height_px: None,
        duration_ms: Some(result.duration_ms),
        metadata: AssetMetadata {
            coordinate_space: None,
            derivation: None,
            translation_ids: Vec::new(),
            model: None,
        },
        created_at: at.clone(),
    };

    let document_for_tx = document.clone();
    let job_for_tx = job.clone();
    let asset_for_tx = asset.clone();
    host.db
        .write(move |tx| {
            tx.insert_document(&document_for_tx)?;
            tx.insert_job(&job_for_tx)?;
            tx.insert_asset(&asset_for_tx)?;
            Ok(())
        })
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;

    let _ = std::fs::remove_file(&recording.wav_path);
    host.enqueue(job_id.clone());

    Ok(json!({
        "capture_id": recording.capture_id,
        "job_id": job_id,
        "document_id": document_id,
        "asset_id": asset_id,
        "duration_ms": result.duration_ms,
        "byte_size": result.byte_size,
        "outcome": outcome_name(result.end),
        "reason": reason_name(result.end),
        "code": transport_code(result.end),
    }))
}

/// `retain_recording` only flips the Asset to persistent; it never creates a
/// second copy. The file moves out of the Job generation directory so the
/// cleanup sweep leaves it alone.
fn retain(host: &Host, asset_id: &Id) -> Result<Value, ApiError> {
    let asset = host
        .db
        .get_asset(asset_id)
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
    if asset.retention != Retention::JobTemp {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech.not_a_recording",
            false,
        ));
    }
    if asset.kind != AssetKind::Audio {
        return Err(api_error(
            ErrorCode::InvalidArgument,
            "speech.not_a_recording",
            false,
        ));
    }
    let new_relative = transly_store::Assets::asset_relative_path(&asset.id, RECORDING_FILE)
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
    let from = host
        .assets
        .absolute(&asset.relative_path)
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
    let to = host.assets.absolute(&new_relative).map_err(|error| {
        let failure: crate::jobs::JobFailure = error.into();
        failure.to_api()
    })?;
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|_| {
            api_error(ErrorCode::StorageError, "speech.retain_failed", true)
        })?;
    }
    // Commit the row first, then move the file. A failed write leaves the row
    // untouched and the file in its old path; a failed rename rolls the row
    // back so no `persistent` path dangles. `set_asset_retention` fails on a
    // zero-row update, so a concurrent delete/promotion cannot silently pass.
    host.db
        .set_asset_retention(asset_id.clone(), Retention::Persistent, new_relative.clone())
        .map_err(|error| {
            let failure: crate::jobs::JobFailure = error.into();
            failure.to_api()
        })?;
    if let Err(_) = std::fs::rename(&from, &to) {
        let _ = host.db.set_asset_retention(
            asset_id.clone(),
            Retention::JobTemp,
            asset.relative_path.clone(),
        );
        return Err(api_error(
            ErrorCode::StorageError,
            "speech.retain_failed",
            true,
        ));
    }

    Ok(json!({
        "asset_id": asset_id,
        "retention": "persistent",
    }))
}

fn outcome_name(end: recording::RecordingEnd) -> &'static str {
    match end {
        recording::RecordingEnd::Stopped => "stopped",
        recording::RecordingEnd::Overrun(_) => "overrun",
        recording::RecordingEnd::DeviceLost => "device_lost",
        recording::RecordingEnd::PermissionDenied => "permission_denied",
        recording::RecordingEnd::Unsupported => "unsupported",
        recording::RecordingEnd::StorageFull => "storage_full",
    }
}

fn reason_name(end: recording::RecordingEnd) -> &'static str {
    match end {
        recording::RecordingEnd::Stopped => "",
        recording::RecordingEnd::Overrun(reason) => match reason {
            recording::OverrunReason::WriteBufferFull => "write_buffer_full",
            recording::OverrunReason::DiskLow => "disk_low",
            recording::OverrunReason::DurationLimit => "duration_limit",
            recording::OverrunReason::ByteLimit => "byte_limit",
        },
        recording::RecordingEnd::DeviceLost => "device_lost",
        recording::RecordingEnd::PermissionDenied => "permission_denied",
        recording::RecordingEnd::Unsupported => "unsupported",
        recording::RecordingEnd::StorageFull => "storage_full",
    }
}

/// The frozen transport code a stop outcome reports over the transport. An
/// overrun carries `AUDIO_OVERRUN` (the WebView maps it through
/// `transport_job_error` to a cancelled outcome); a lost device carries
/// `AUDIO_DEVICE_LOST`. Every other end has no transport code.
fn transport_code(end: recording::RecordingEnd) -> Option<&'static str> {
    match end {
        recording::RecordingEnd::Overrun(_) => Some("AUDIO_OVERRUN"),
        recording::RecordingEnd::DeviceLost => Some("AUDIO_DEVICE_LOST"),
        _ => None,
    }
}

/// Stream a file's SHA-256 without ever holding the whole file (up to 2 GiB)
/// resident in memory.
fn stream_sha256(path: &std::path::Path) -> std::io::Result<transly_core::Digest> {
    use std::io::Read;
    use sha2::{Digest as _, Sha256};
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let hex = format!("{:x}", hasher.finalize());
    transly_core::Digest::of_hex(&hex)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "sha256 hex"))
}

fn auto_lang() -> transly_core::Lang {
    transly_core::Lang::try_from("auto").expect("frozen language tag")
}

/// The placeholder provider defaults a queued speech Job carries before the
/// speech stage runner resolves the real provider. Mirrors the text pipeline's
/// `provider_defaults`; the Job is never executed by T20.
fn speech_provider_defaults() -> ProviderDefaults {
    ProviderDefaults {
        temperature: 0.0,
        max_tokens: 1,
        thinking: false,
        effort: transly_core::EffortLevel::None,
        response_format: transly_core::ResponseFormat::None,
    }
}

/// Free bytes at a path (the WAV volume during capture). On an OS without a
/// probe this reports "plenty" (u64::MAX), so the recording is only refused
/// when a real floor is observable.
fn free_disk(path: &std::path::Path) -> u64 {
    fs2::available_space(path).unwrap_or(u64::MAX)
}

/// The speech input fingerprint: the WAV digest plus language and glossary.
fn speech_input_digest(
    host: &Host,
    wav_sha: &transly_core::Digest,
    source_lang: &transly_core::Lang,
    target_lang: &transly_core::Lang,
) -> Result<transly_core::Digest, crate::jobs::JobFailure> {
    let glossary = host
        .db
        .glossary_fingerprint(source_lang, target_lang)
        .map_err(crate::jobs::JobFailure::from)?;
    let mut value = BTreeMap::new();
    value.insert(
        "audio_sha256".to_owned(),
        serde_json::Value::String(wav_sha.as_str().to_owned()),
    );
    value.insert(
        "source_lang".to_owned(),
        serde_json::Value::String(source_lang.as_str().to_owned()),
    );
    value.insert(
        "target_lang".to_owned(),
        serde_json::Value::String(target_lang.as_str().to_owned()),
    );
    value.insert(
        "glossary_fingerprint".to_owned(),
        serde_json::Value::String(glossary.as_str().to_owned()),
    );
    value.insert(
        "prompt_template_version".to_owned(),
        serde_json::Value::String(transly_runtime::llm::TEMPLATE_VERSION.to_owned()),
    );
    value.insert(
        "pipeline_schema_version".to_owned(),
        serde_json::Value::from(1u32),
    );
    Ok(canonical_digest(&value))
}

/// A [`RecordingSink`] that writes the fixed WAV format to disk.
struct WavSink {
    writer: wav::WavWriter,
}

impl WavSink {
    fn open(path: &std::path::Path) -> std::io::Result<Self> {
        Ok(Self {
            writer: wav::WavWriter::new(path)?,
        })
    }
}

impl RecordingSink for WavSink {
    fn write_frame(&mut self, pcm: &[u8]) -> std::io::Result<()> {
        self.writer.write_frame(pcm)
    }

    fn finish(self: Box<Self>) -> std::io::Result<u64> {
        self.writer.finalize().map(|(byte_size, _)| byte_size)
    }
}

/// The audio surface's slice of `desktop_get_state`: capturable devices per
/// source plus the active recording, if any. The recording view (T33) reads
/// this to show the source before starting and the live indicator while
/// recording. A mid-recording device loss or permission revocation is surfaced
/// as a terminal `state` so the view can stop its timer; an overrun is reported
/// through `desktop_stop_capture`'s `AUDIO_OVERRUN` code, never as a fabricated
/// state.
pub(crate) fn desktop_state(host: &Host) -> Value {
    let platform = host.capture.platform();
    let recording = host
        .speech
        .active
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|active| {
            let state = match *active.end.lock().unwrap_or_else(|p| p.into_inner()) {
                Some(RecordingEnd::DeviceLost) => "device_lost",
                Some(RecordingEnd::PermissionDenied) => "permission_denied",
                _ => "recording",
            };
            json!({
                "capture_id": active.capture_id,
                "state": state,
                "started_at": active.started_at,
            })
        });
    json!({
        "audio_devices": {
            "system_audio": platform.audio_devices(AudioSource::SystemAudio),
            "microphone": platform.audio_devices(AudioSource::Microphone),
        },
        "recording": recording,
    })
}

/// Handle one `desktop_*` / `retain_recording` command for the audio surface.
pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "desktop_start_capture" => {
            let args: StartCaptureArgs = decode(arguments)?;
            start(host, args.source()?, args.options.device_id)
        }
        "desktop_stop_capture" => {
            let args: StopCaptureArgs = decode(arguments)?;
            stop(host, &args.capture_id)
        }
        "retain_recording" => {
            let args: RetainArgs = decode(arguments)?;
            retain(host, &args.asset_id)
        }
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StartCaptureArgs {
    kind: Value,
    #[serde(default)]
    options: StartCaptureOptions,
}

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StartCaptureOptions {
    device_id: Option<String>,
}

impl StartCaptureArgs {
    fn source(&self) -> Result<AudioSource, ApiError> {
        match self.kind.as_str() {
            Some("system_audio") => Ok(AudioSource::SystemAudio),
            Some("microphone") => Ok(AudioSource::Microphone),
            _ => Err(api_error(
                ErrorCode::InvalidArgument,
                "speech.unknown_source",
                false,
            )),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StopCaptureArgs {
    capture_id: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainArgs {
    asset_id: Id,
}

fn decode<T: for<'de> serde::Deserialize<'de>>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.arguments", false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use transly_capture::{AudioCaptureError, AudioDevice, FakePlatform};
    use transly_runtime::engine::EngineLaunch;

    /// A host whose microphone stream disappears after three frames, so the
    /// recording loop observes a real device loss mid-capture.
    fn device_loss_host() -> (crate::jobs::JobHost, tempfile::TempDir) {
        let platform = Arc::new(
            FakePlatform::new()
                .with_audio_devices(
                    AudioSource::Microphone,
                    vec![AudioDevice::new("mic", "Microphone")],
                )
                .with_audio_frames(AudioSource::Microphone, vec![vec![0u8; 640]])
                .with_audio_stream_error(3, AudioCaptureError::DeviceLost)
                .with_audio_frame_delay(Duration::from_millis(1)),
        );
        let root = tempfile::tempdir().expect("data root");
        let config = crate::jobs::JobHostConfig::new(
            root.path().to_path_buf(),
            EngineLaunch::new("python3"),
        )
        .with_capture(platform)
        .without_worker();
        let host = crate::jobs::JobHost::open_hermetic(config).expect("hermetic host");
        (host, root)
    }

    #[test]
    fn a_new_recording_starts_after_a_mid_recording_device_loss() {
        let (host, _root) = device_loss_host();

        let first = host
            .invoke(
                "desktop_start_capture",
                json!({ "kind": "microphone", "options": { "device_id": "mic" } }),
            )
            .expect("first start");
        let capture_id = first["capture_id"].as_str().expect("capture id").to_owned();

        // Let the capture thread pull its three frames and hit the injected
        // device loss; the state then reports the terminal loss while the slot
        // is still populated.
        std::thread::sleep(Duration::from_millis(200));
        let state = host.invoke("desktop_get_state", json!({})).expect("state");
        assert_eq!(state["recording"]["state"], "device_lost");
        assert_eq!(state["recording"]["capture_id"], json!(capture_id));

        // The next start discards the ended recording and begins a new one,
        // instead of refusing with `speech.already_recording` until restart.
        let second = host
            .invoke(
                "desktop_start_capture",
                json!({ "kind": "microphone", "options": { "device_id": "mic" } }),
            )
            .expect("second start after device loss");
        assert_ne!(second["capture_id"].as_str(), Some(capture_id.as_str()));

        host.shutdown();
    }
}
