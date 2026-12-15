//! Stage graph and Job state machine from `docs/design/15-data-model.md` §2.7.
//!
//! Pipeline stage paths and legal state transitions are data, not scattered
//! conditionals: the exporter publishes them as `x-transly.stage_paths` and
//! `x-transly.state_transitions`, and every consumer validates against them.

use crate::enums::{JobState, Pipeline, Stage};
use crate::values::{Validate, Validation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every legal stage sequence for one pipeline, in design-document order.
///
/// A Job records exactly one of these sequences. Optional stages
/// (`merge_cues`, `polish_translation`, `repair_image`, `typeset`) appear only
/// as explicit alternatives, never as "maybe skipped mid-path".
pub fn stage_paths(pipeline: Pipeline) -> &'static [Vec<Stage>] {
    static PATHS: std::sync::OnceLock<[Vec<Vec<Stage>>; 6]> = std::sync::OnceLock::new();
    let all = PATHS.get_or_init(|| [Pipeline::Subtitle, Pipeline::Audio, Pipeline::WebLink,
        Pipeline::Speech, Pipeline::Capture, Pipeline::VideoLink].map(build_stage_paths));
    &all[match pipeline {
        Pipeline::Subtitle => 0, Pipeline::Audio => 1, Pipeline::WebLink => 2,
        Pipeline::Speech => 3, Pipeline::Capture => 4, Pipeline::VideoLink => 5,
    }]
}

fn build_stage_paths(pipeline: Pipeline) -> Vec<Vec<Stage>> {
    use Stage::*;
    match pipeline {
        Pipeline::Subtitle => vec![vec![
            Ingest,
            ParseSubtitle,
            Segment,
            ScreenKeywords,
            Translate,
            ReflowSubtitles,
            Export,
            Cleanup,
        ]],
        Pipeline::Audio => vec![vec![
            Ingest,
            Vad,
            Transcribe,
            Segment,
            ScreenKeywords,
            Translate,
            ReflowSubtitles,
            Export,
            Cleanup,
        ]],
        Pipeline::WebLink => {
            let mut paths = vec![vec![
                ResolveLink,
                ExtractWeb,
                FetchImages,
                Segment,
                ScreenKeywords,
                Translate,
                Export,
                Cleanup,
            ]];
            // Body images run their own sub-path inside the same Job.
            for repair in [false, true] {
                let mut path = vec![
                    ResolveLink,
                    ExtractWeb,
                    FetchImages,
                    DetectText,
                    Ocr,
                    Segment,
                    ScreenKeywords,
                    Translate,
                ];
                if repair {
                    path.push(RepairImage);
                }
                path.extend([Typeset, Export, Cleanup]);
                paths.push(path);
            }
            paths
        }
        Pipeline::Speech => vec![vec![
            CaptureAudio,
            Ingest,
            Vad,
            Transcribe,
            Segment,
            ScreenKeywords,
            Translate,
            ReflowSubtitles,
            Export,
            Cleanup,
        ]],
        Pipeline::Capture => {
            let mut paths = vec![
                vec![
                    CaptureInput,
                    Segment,
                    ScreenKeywords,
                    Translate,
                    Export,
                    Cleanup,
                ],
                vec![
                    CaptureInput,
                    DetectText,
                    Ocr,
                    Segment,
                    ScreenKeywords,
                    Translate,
                    Export,
                    Cleanup,
                ],
            ];
            // Image, comic and PDF file inputs: page render and layout backfill.
            for (render, detect) in [(false, true), (true, false), (true, true)] {
                for repair in [false, true] {
                    let mut path = vec![Ingest];
                    if render {
                        path.push(RenderPages);
                    }
                    if detect {
                        path.push(DetectText);
                        path.push(Ocr);
                    }
                    path.push(Segment);
                    path.push(ScreenKeywords);
                    path.push(Translate);
                    if repair {
                        path.push(RepairImage);
                    }
                    path.push(Typeset);
                    path.push(Export);
                    path.push(Cleanup);
                    paths.push(path);
                }
            }
            paths
        }
        Pipeline::VideoLink => {
            let text = vec![ProbeMedia, SelectSubtitle, DownloadSubtitle, ParseSubtitle];
            let bitmap = vec![ProbeMedia, ExtractBitmapSubtitle, OcrBitmapSubtitle];
            let screen = vec![ProbeMedia, DetectRegion, SampleFrames, OcrHardsub];
            let remote_audio = vec![ProbeMedia, DownloadAudio, Vad, Transcribe];
            let local_audio = vec![ProbeMedia, ExtractAudio, Vad, Transcribe];
            let mut routes = vec![text.clone(), bitmap.clone(), screen.clone(), remote_audio, local_audio];
            for (prefix, suffix) in [
                (&text, vec![ExtractBitmapSubtitle, OcrBitmapSubtitle]),
                (&text, vec![DownloadAudio, Vad, Transcribe]),
                (&bitmap, vec![DownloadAudio, Vad, Transcribe]),
                (&bitmap, vec![ExtractAudio, Vad, Transcribe]),
                (&screen, vec![ExtractAudio, Vad, Transcribe]),
                (&bitmap, vec![ExtractAudio, Vad, Transcribe, MergeCues]),
                (&screen, vec![ExtractAudio, Vad, Transcribe, MergeCues]),
            ] {
                let mut route = prefix.clone();
                route.extend(suffix);
                routes.push(route);
            }
            let mut paths = Vec::new();
            for route in routes {
                for polished in [false, true] {
                    let mut path = route.clone();
                    path.extend([Segment, ScreenKeywords, Translate]);
                    if polished { path.push(PolishTranslation); }
                    path.extend([ReflowSubtitles, Export, Cleanup]);
                    paths.push(path);
                }
            }
            paths
        }
    }
}

/// Rejects an unknown pipeline, a missing stage, a duplicate stage and a stage
/// borrowed from another pipeline, all by exact sequence comparison.
pub fn validate_stage_path(pipeline: Pipeline, path: &[Stage]) -> Validation {
    if stage_paths(pipeline).iter().any(|candidate| candidate == path) {
        Ok(())
    } else {
        Err("INVALID_ARGUMENT")
    }
}

/// A stage is addressable inside the pipeline if some legal path contains it.
pub fn stage_in_pipeline(pipeline: Pipeline, stage: Stage) -> bool {
    stage_paths(pipeline)
        .iter()
        .any(|path| path.contains(&stage))
}

impl JobState {
    /// One-way predecessor table. `succeeded` and `cancelled` have no successor:
    /// reprocessing creates a new Job.
    pub fn can_transition_to(self, next: JobState) -> bool {
        use JobState::*;
        matches!(
            (self, next),
            (Queued, Running | Interrupted)
                | (
                    Running,
                    WaitingResource | WaitingInput | Interrupted | Succeeded | Failed
                )
                | (WaitingResource | WaitingInput | Interrupted | Failed, Queued)
                | (
                    Queued | Running | WaitingResource | WaitingInput | Interrupted,
                    Cancelling
                )
                | (Cancelling, Cancelled)
        )
    }
}

/// All legal `(from, to)` pairs in `JobState::ALL` order.
pub fn state_transitions() -> Vec<(JobState, JobState)> {
    let mut pairs = Vec::new();
    for &from in JobState::ALL {
        for &to in JobState::ALL {
            if from.can_transition_to(to) {
                pairs.push((from, to));
            }
        }
    }
    pairs
}

/// `x-transly` invariant value: a pipeline plus its exact stage sequence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StagePath {
    pub pipeline: Pipeline,
    pub stages: Vec<Stage>,
}

impl Validate for StagePath {
    fn validate(&self) -> Validation {
        validate_stage_path(self.pipeline, &self.stages)
    }
}

/// `x-transly` invariant value: one directed Job state transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StateTransition {
    pub from: JobState,
    pub to: JobState,
}

impl Validate for StateTransition {
    fn validate(&self) -> Validation {
        if self.from.can_transition_to(self.to) {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

/// An observed stage trace: either a full success path or a failure path that
/// stops early and still runs `cleanup`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StageTrace {
    pub pipeline: Pipeline,
    pub stages: Vec<Stage>,
}

impl Validate for StageTrace {
    fn validate(&self) -> Validation {
        validate_stage_trace(self.pipeline, &self.stages)
    }
}

/// Success paths are exactly `stage_paths`. A failure trace is any non-empty
/// prefix of a success path followed by `cleanup`: a failed Job still attempts
/// cleanup before it reaches a terminal state, and cleanup is never skipped just
/// because a stage failed.
pub fn validate_stage_trace(pipeline: Pipeline, trace: &[Stage]) -> Validation {
    if trace.last() != Some(&Stage::Cleanup) {
        return Err("INVALID_ARGUMENT");
    }
    let body = &trace[..trace.len() - 1];
    if body.is_empty() {
        return Err("INVALID_ARGUMENT");
    }
    for path in stage_paths(pipeline) {
        if path.last() != Some(&Stage::Cleanup) {
            return Err("INVALID_ARGUMENT");
        }
        let success_body = &path[..path.len() - 1];
        if body == success_body || success_body.starts_with(body) {
            return Ok(());
        }
    }
    Err("INVALID_ARGUMENT")
}

/// Maps an IPC transport code to the `ErrorCode` written when the failure ends a
/// Job. `None` means the code never ends a Job (re-subscribe or re-read instead).
pub fn transport_job_error(code: crate::enums::TransportCode) -> Option<crate::enums::ErrorCode> {
    use crate::enums::ErrorCode;
    use crate::enums::TransportCode as T;
    match code {
        T::PermissionDenied | T::PermissionRestartRequired => Some(ErrorCode::PermissionDenied),
        T::HotkeyConflict | T::IpcFrameTooLarge => Some(ErrorCode::InvalidArgument),
        T::CaptureCancelled | T::AudioOverrun => Some(ErrorCode::Cancelled),
        T::SelectionUnavailable | T::ClipboardChanged => Some(ErrorCode::InputRequired),
        T::ProtectedContent | T::AudioDeviceLost => Some(ErrorCode::SourceUnavailable),
        T::EngineNotReady => Some(ErrorCode::ModelUnavailable),
        T::EngineCrashed | T::IpcEof | T::ProtocolMismatch => Some(ErrorCode::InternalError),
        T::PackageIncompatible => Some(ErrorCode::CheckpointIncompatible),
        T::DatabaseTooNew => Some(ErrorCode::StorageError),
        T::EventGap | T::CursorStale => None,
    }
}
