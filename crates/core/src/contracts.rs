//! The frozen contract registry.
//!
//! One list drives the schema definitions, the fixture validator and the
//! `x-transly` tables, so a new boundary type cannot exist in only one of them.

use crate::entities::*;
use crate::enums::*;
use crate::export::*;
use crate::ipc::*;
use crate::jobs::*;
use crate::settings::*;
use crate::values::Validate;
use crate::workflow::{stage_paths, state_transitions, StagePath, StageTrace, StateTransition};
use schemars::gen::SchemaGenerator;
use serde_json::{json, Map, Value};

pub const SCHEMA_ID: &str = "transly://schemas/contracts/v1";
pub const CONTRACT_VERSION: u32 = 1;

macro_rules! declare_contracts {
    ($($name:literal => $ty:ty),+ $(,)?) => {
        /// Every named schema definition. Fixtures may only use `CONTRACTS`,
        /// which is the public, fixture-backed subset of this list.
        pub const TYPES: &[&str] = &[$($name),+];

        /// Registers every type as a named schema definition.
        pub fn collect_schema_defs(generator: &mut SchemaGenerator) {
            $( generator.subschema_for::<$ty>(); )+
        }

        /// Deserializes a fixture value into the named contract and runs its
        /// semantic checks. Invalid fixtures must fail here.
        pub fn check_case(type_name: &str, value: &Value) -> Result<(), String> {
            match type_name {
                $($name => {
                    let parsed: $ty = serde_json::from_value(value.clone())
                        .map_err(|error| error.to_string())?;
                    parsed.validate().map_err(|code| code.to_string())
                })+,
                other => Err(format!("unknown contract type {other}")),
            }
        }
    };
}

declare_contracts!(
    "Id" => crate::values::Id,
    "Time" => crate::values::Time,
    "Lang" => crate::values::Lang,
    "Digest" => crate::values::Digest,
    "Label" => crate::values::Label,
    "Accelerator" => crate::values::Accelerator,
    "BBox" => crate::values::BBox,
    "Point" => crate::values::Point,
    "Polygon" => crate::values::Polygon,
    "Range" => crate::values::Range,
    "ContainerPath" => crate::values::ContainerPath,

    "Quality" => Quality,
    "Pipeline" => Pipeline,
    "DocumentKind" => DocumentKind,
    "Theme" => Theme,
    "Browser" => Browser,
    "WritingMode" => WritingMode,
    "ReadingDirection" => ReadingDirection,
    "ErrorCode" => ErrorCode,
    "WarningCode" => WarningCode,
    "VideoLinkError" => VideoLinkError,
    "WebLinkError" => WebLinkError,
    "ImageError" => ImageError,
    "DomainCode" => DomainCode,
    "TransportCode" => TransportCode,
    "ErrorDomain" => ErrorDomain,
    "JobState" => JobState,
    "Stage" => Stage,
    "SegmentKind" => SegmentKind,
    "OrderSource" => OrderSource,
    "BlockType" => BlockType,
    "TextAlign" => TextAlign,
    "CoordinateUnit" => CoordinateUnit,
    "AssetKind" => AssetKind,
    "Retention" => Retention,
    "ProviderKind" => ProviderKind,
    "Protocol" => Protocol,
    "AuthStyle" => AuthStyle,
    "ModelFormat" => ModelFormat,
    "ModelRole" => ModelRole,
    "KvCacheType" => KvCacheType,
    "RuntimeBackend" => RuntimeBackend,
    "ResponseFormat" => ResponseFormat,
    "EffortLevel" => EffortLevel,
    "MatchMode" => MatchMode,
    "SubtitleRole" => SubtitleRole,
    "SubtitleSource" => SubtitleSource,
    "SubtitleAlignment" => SubtitleAlignment,
    "TranslationOrigin" => TranslationOrigin,
    "TerminalOutcome" => TerminalOutcome,
    "AttemptReason" => AttemptReason,
    "ContextMode" => ContextMode,
    "ProvenanceKind" => ProvenanceKind,
    "StaleReason" => StaleReason,
    "CaptureMethod" => CaptureMethod,
    "ProgressUnit" => ProgressUnit,
    "OutputFormat" => OutputFormat,
    "TextEntityKind" => TextEntityKind,
    "JobEventKind" => JobEventKind,
    "RotationDeg" => RotationDeg,
    "SpeechBarTextColor" => SpeechBarTextColor,
    "EngineState" => EngineState,

    "Document" => Document,
    "DocumentFlags" => DocumentFlags,
    "DocumentMetadata" => DocumentMetadata,
    "SourceRef" => SourceRef,
    "Asset" => Asset,
    "AssetMetadata" => AssetMetadata,
    "CoordinateSpace" => CoordinateSpace,
    "AssetDerivation" => AssetDerivation,
    "ModelMetadata" => ModelMetadata,
    "ModelFile" => ModelFile,
    "ProviderProfile" => ProviderProfile,
    "ProviderModels" => ProviderModels,
    "ProviderCapabilities" => ProviderCapabilities,
    "ProviderPricing" => ProviderPricing,
    "ProviderLimits" => ProviderLimits,
    "ProviderDefaults" => ProviderDefaults,
    "ProviderTransport" => ProviderTransport,
    "ProviderHeaders" => ProviderHeaders,
    "ProviderRuntime" => ProviderRuntime,
    "Segment" => Segment,
    "SegmentFlags" => SegmentFlags,
    "TextBlock" => TextBlock,
    "TextBlockStyle" => TextBlockStyle,
    "TextBlockStructure" => TextBlockStructure,
    "TextLink" => TextLink,
    "Translation" => Translation,
    "TranslationContext" => TranslationContext,
    "TranslationProvenance" => TranslationProvenance,
    "ModelProvenanceFile" => ModelProvenanceFile,
    "TranslationParameters" => TranslationParameters,
    "TranslationUsage" => TranslationUsage,
    "TranslationQa" => TranslationQa,
    "SubtitleCue" => SubtitleCue,
    "SubtitleCueSettings" => SubtitleCueSettings,
    "SubtitleCueSegment" => SubtitleCueSegment,
    "GlossaryTerm" => GlossaryTerm,
    "HistoryEntry" => HistoryEntry,
    "HistorySnapshot" => HistorySnapshot,
    "HistoryItem" => HistoryItem,
    "Warning" => Warning,
    "Progress" => Progress,

    "Job" => Job,
    "JobError" => JobError,
    "JobErrorDetails" => JobErrorDetails,
    "JobOptions" => JobOptions,
    "JobExecution" => JobExecution,
    "JobAttempt" => JobAttempt,
    "JobAttemptParameters" => JobAttemptParameters,
    "JobCheckpoint" => JobCheckpoint,
    "CommittedUnit" => CommittedUnit,
    "AsrCheckpoint" => AsrCheckpoint,

    "Settings" => Settings,
    "QualityOverrides" => QualityOverrides,
    "VideoLinkSettings" => VideoLinkSettings,
    "DesktopSettings" => DesktopSettings,
    "Shortcuts" => Shortcuts,
    "FloatingBall" => FloatingBall,
    "SpeechBar" => SpeechBar,
    "BarPosition" => BarPosition,

    "DocumentExport" => DocumentExport,
    "DocumentExportItem" => DocumentExportItem,
    "PortableSettings" => PortableSettings,
    "SettingsExportFile" => SettingsExportFile,
    "GlossaryExportFile" => GlossaryExportFile,
    "HistoryExportFile" => HistoryExportFile,

    "DocumentSummary" => DocumentSummary,
    "TextRef" => TextRef,
    "SelectedTranslationSummary" => SelectedTranslationSummary,
    "SegmentSummary" => SegmentSummary,
    "SegmentPage" => SegmentPage,
    "TextRange" => TextRange,
    "JobSummary" => JobSummary,
    "WarningPage" => WarningPage,
    "JobEvent" => JobEvent,
    "ApiError" => ApiError,
    "UnitRequest" => UnitRequest,
    "UnitSpec" => UnitSpec,
    "UnitPayload" => UnitPayload,
    "TranslateUnit" => TranslateUnit,
    "TranslateInputSegment" => TranslateInputSegment,
    "SegmentUnit" => SegmentUnit,
    "SegmentCandidate" => SegmentCandidate,
    "SegmentOutput" => SegmentOutput,
    "OcrUnit" => OcrUnit,
    "OcrWarning" => OcrWarning,
    "OcrOutput" => OcrOutput,
    "AsrUnit" => AsrUnit,
    "AsrCue" => AsrCue,
    "AsrOutput" => AsrOutput,
    "EmptyPayload" => EmptyPayload,
    "UnitResult" => UnitResult,
    "UnitOutput" => UnitOutput,
    "TranslateOutput" => TranslateOutput,
    "TranslateOutputSegment" => TranslateOutputSegment,
    "UnitExchange" => UnitExchange,
    "InputRef" => InputRef,
    "InputAssetRef" => InputAssetRef,
    "InputDocumentRef" => InputDocumentRef,
    "InputWebRef" => InputWebRef,
    "InputVideoRef" => InputVideoRef,
    "InputCaptureRef" => InputCaptureRef,
    "InputSpeechRef" => InputSpeechRef,
    "TransportError" => TransportError,
    "EngineHelloRequest" => EngineHelloRequest,
    "EngineHelloParams" => EngineHelloParams,
    "EnginePingRequest" => EnginePingRequest,
    "EnginePingParams" => EnginePingParams,
    "EngineRunRequest" => EngineRunRequest,
    "EngineRunParams" => EngineRunParams,
    "EngineCancelRequest" => EngineCancelRequest,
    "EngineCancelParams" => EngineCancelParams,
    "EngineReleaseGpuRequest" => EngineReleaseGpuRequest,
    "EngineReleaseGpuParams" => EngineReleaseGpuParams,
    "EngineShutdownRequest" => EngineShutdownRequest,
    "EngineShutdownParams" => EngineShutdownParams,
    "EngineRequest" => EngineRequest,
    "EngineResponse" => EngineResponse,
    "EngineResult" => EngineResult,
    "EngineStateResult" => EngineStateResult,
    "AcceptedResult" => AcceptedResult,
    "EngineErrorFrame" => EngineErrorFrame,
    "EngineEvent" => EngineEvent,
    "EngineProgressPayload" => EngineProgressPayload,

    "StagePath" => StagePath,
    "StateTransition" => StateTransition,
    "StageTrace" => StageTrace,
);

/// Public contracts: exactly the names that appear in `contracts/fixtures.json`.
/// Every name here has at least one fixture; Job, JobError and Settings have a
/// valid and an invalid case.
pub const CONTRACTS: &[&str] = &[
    "Id",
    "Time",
    "Lang",
    "Digest",
    "BBox",
    "Point",
    "Polygon",
    "Range",
    "ContainerPath",
    "Quality",
    "Pipeline",
    "DocumentKind",
    "Theme",
    "Browser",
    "ErrorCode",
    "WarningCode",
    "VideoLinkError",
    "WebLinkError",
    "TransportCode",
    "JobState",
    "Stage",
    "StagePath",
    "StageTrace",
    "StateTransition",
    "SourceRef",
    "Document",
    "DocumentSummary",
    "Segment",
    "SegmentSummary",
    "TextRef",
    "TextBlock",
    "Translation",
    "SubtitleCue",
    "SubtitleCueSegment",
    "Asset",
    "ProviderProfile",
    "GlossaryTerm",
    "HistoryEntry",
    "Warning",
    "Progress",
    "Job",
    "JobError",
    "JobOptions",
    "JobSummary",
    "JobEvent",
    "Settings",
    "SpeechBar",
    "PortableSettings",
    "SettingsExportFile",
    "DocumentExport",
    "DocumentExportItem",
    "ApiError",
    "UnitRequest",
    "UnitSpec",
    "UnitPayload",
    "TranslateUnit",
    "TranslateOutput",
    "SegmentUnit",
    "SegmentCandidate",
    "SegmentOutput",
    "UnitResult",
    "UnitExchange",
    "InputRef",
    "EngineRunRequest",
    "EngineRequest",
    "EngineResponse",
    "EngineErrorFrame",
    "EngineEvent",
];

/// `x-transly` block: tables JSON Schema cannot express, generated from the same
/// Rust tables the validators use.
pub fn x_transly() -> Value {
    let mut stage_paths_json = Map::new();
    for pipeline in [
        Pipeline::Subtitle,
        Pipeline::Audio,
        Pipeline::WebLink,
        Pipeline::Speech,
        Pipeline::Capture,
        Pipeline::VideoLink,
    ] {
        let paths: Vec<Value> = stage_paths(pipeline)
            .iter()
            .map(|path| {
                Value::Array(
                    path.iter()
                        .map(|stage| Value::String(stage.as_str().to_string()))
                        .collect(),
                )
            })
            .collect();
        stage_paths_json.insert(pipeline.as_str().to_string(), Value::Array(paths));
    }

    let transitions: Vec<Value> = state_transitions()
        .iter()
        .map(|(from, to)| json!([from.as_str(), to.as_str()]))
        .collect();

    let contract_names = Value::Array(
        CONTRACTS
            .iter()
            .map(|name| Value::String((*name).to_string()))
            .collect(),
    );

    json!({
        "schema_version": CONTRACT_VERSION,
        "contracts": contract_names,
        "stage_paths": Value::Object(stage_paths_json),
        "stage_traces": {
            "success": "exactly one array from stage_paths[pipeline]",
            "failure": "any non-empty prefix of an array in stage_paths[pipeline], followed by cleanup",
            "terminal_stage": "cleanup",
            "cleanup_on_failure": true
        },
        "state_transitions": transitions,
        "invariants": {
            "StagePath": "stage_path",
            "StageTrace": "stage_trace",
            "StateTransition": "state_transition",
            "UnitExchange": "unit_ids",
            "TranslateUnit": "unit_ids",
            "TranslateOutput": "unit_ids",
            "SegmentOutput": "unit_ids",
            "UnitRequest": "unit_ids",
            "UnitSpec": "unit_ids",
            "UnitPayload": "unit_ids",
            "UnitResult": "unit_ids",
            "EngineRunRequest": "unit_ids",
            "EngineRequest": "unit_ids",
            "EngineResponse": "unit_ids"
        }
    })
}

/// Named definition of the `Job.error.domain` / `domain_code` coupling. Applied
/// to `#/$defs/JobError` by the exporter; JSON Schema cannot derive it from the
/// field types alone.
pub fn job_error_domain_rules() -> Value {
    json!({
        "allOf": [
            {
                "if": {
                    "properties": {"domain": {"const": null}},
                    "required": ["domain"]
                },
                "then": {
                    "properties": {"domain_code": {"const": null}}
                }
            },
            {
                "if": {
                    "properties": {"domain": {"const": "video_link"}},
                    "required": ["domain"]
                },
                "then": {
                    "properties": {
                        "domain_code": {"$ref": "#/$defs/VideoLinkError"}
                    }
                }
            },
            {
                "if": {
                    "properties": {"domain": {"const": "web_link"}},
                    "required": ["domain"]
                },
                "then": {
                    "properties": {
                        "domain_code": {"$ref": "#/$defs/WebLinkError"}
                    }
                }
            },
            {
                "if": {
                    "properties": {"domain": {"const": "image"}},
                    "required": ["domain"]
                },
                "then": {
                    "properties": {
                        "domain_code": {"$ref": "#/$defs/ImageError"}
                    }
                }
            },
            {
                "if": {
                    "properties": {"domain_code": {"type": "null"}},
                    "required": ["domain_code"]
                },
                "then": {
                    "properties": {"domain": {"const": null}}
                }
            }
        ]
    })
}

/// Named definition of the `Job.state` / `terminal_outcome` / `error` /
/// `cancel_requested` coupling, applied to `#/$defs/Job` by the exporter.
pub fn job_state_rules() -> Value {
    json!({
        "allOf": [
            {
                "if":{"properties":{"state":{"enum":["succeeded","failed","cancelled"]}},"required":["state"]},
                "then":{"properties":{"stage":{"const":"cleanup"},"finished_at":{"$ref":"#/$defs/Time"}}}
            },
            {
                "if": {
                    "properties": {
                        "state": {
                            "enum": ["queued", "waiting_resource", "waiting_input", "interrupted"]
                        }
                    },
                    "required": ["state"]
                },
                "then": {
                    "properties": {"terminal_outcome": {"const": null}}
                }
            },
            {
                "if": {
                    "properties": {"state": {"const": "succeeded"}},
                    "required": ["state"]
                },
                "then": {
                    "properties": {
                        "terminal_outcome": {"const": "succeeded"},
                        "error": {"const": null}
                    }
                }
            },
            {
                "if": {
                    "properties": {"state": {"const": "failed"}},
                    "required": ["state"]
                },
                "then": {
                    "properties": {
                        "terminal_outcome": {"const": "failed"},
                        "error": {"$ref": "#/$defs/JobError"}
                    }
                }
            },
            {
                "if": {
                    "properties": {"state": {"const": "cancelled"}},
                    "required": ["state"]
                },
                "then": {
                    "properties": {
                        "terminal_outcome": {"const": "cancelled"},
                        "error": {"const": null}
                    }
                }
            },
            {
                "if": {
                    "properties": {"cancel_requested": {"const": true}},
                    "required": ["cancel_requested"]
                },
                "then": {
                    "properties": {
                        "state": {"enum": ["cancelling", "cancelled"]}
                    }
                }
            }
        ]
    })
}

/// `true` when a type name is a named schema definition.
pub fn is_contract(name: &str) -> bool {
    TYPES.contains(&name)
}

/// True when a name is a fixture-backed public contract.
pub fn is_public_contract(name: &str) -> bool {
    CONTRACTS.contains(&name)
}

