//! Contract tests. They read the generated artifacts, so the same bytes the
//! Python and front-end generators consume are the bytes under test.
//!
//! Run `cargo run -p transly-core --bin export-contracts` first; these tests
//! fail with that instruction when `contracts/` is missing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};
use transly_core::contracts::{check_case, CONTRACTS, TYPES};
use transly_core::ipc::{
    check_segment_exchange, check_translation_bijection, SegmentCandidate, SegmentOutput,
    SegmentUnit, TranslateInputSegment, TranslateOutputSegment,
};
use transly_core::*;

fn contract_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts")
        .join(name)
}

fn read_json(name: &str) -> Value {
    let path = contract_path(name);
    let body = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "read {}: {error}. Run `cargo run -p transly-core --bin export-contracts` first.",
            path.display()
        )
    });
    serde_json::from_str(&body).expect("contract json")
}

fn id(n: u32) -> Id {
    Id::try_from(format!("019ba100-0000-7000-8000-{n:012}")).expect("id")
}

fn lang(tag: &str) -> Lang {
    Lang::try_from(tag).expect("lang")
}

fn digest(c: char) -> Digest {
    Digest::of_hex(&c.to_string().repeat(64)).expect("digest")
}

fn collect_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(target)) = map.get("$ref") {
                out.push(target.clone());
            }
            for (_, child) in map {
                collect_refs(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_refs(item, out);
            }
        }
        _ => {}
    }
}


#[test]
fn schema_exposes_every_type_and_only_defs_refs() {
    let schema = read_json("schema.json");
    assert_eq!(
        schema["$schema"],
        json!("https://json-schema.org/draft/2020-12/schema")
    );
    assert_eq!(schema["$id"], json!(SCHEMA_ID));

    let defs = schema["$defs"].as_object().expect("$defs object");
    for name in TYPES {
        assert!(defs.contains_key(*name), "missing definition {name}");
    }
    assert!(
        !defs.contains_key("BBoxFields"),
        "serde helper structs must not leak into the schema"
    );

    let mut refs = Vec::new();
    collect_refs(&schema, &mut refs);
    assert!(!refs.is_empty());
    for target in refs {
        assert!(
            target.starts_with("#/$defs/"),
            "unexpected reference {target}"
        );
        let name = target.trim_start_matches("#/$defs/");
        assert!(defs.contains_key(name), "dangling reference {target}");
    }

    let contracts = schema["x-transly"]["contracts"]
        .as_array()
        .expect("x-transly.contracts");
    let listed: Vec<&str> = contracts
        .iter()
        .map(|item| item.as_str().expect("contract name"))
        .collect();
    assert_eq!(listed, CONTRACTS.to_vec());
}

#[test]
fn every_fixture_matches_its_declared_validity() {
    let fixtures = read_json("fixtures.json");
    let cases = fixtures["fixtures"].as_array().expect("fixtures array");
    assert!(!cases.is_empty());

    let mut names = BTreeSet::new();
    let mut per_type: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for case in cases {
        let name = case["name"].as_str().expect("fixture name");
        let type_name = case["type"].as_str().expect("fixture type");
        let valid = case["valid"].as_bool().expect("fixture valid flag");
        assert!(names.insert(name.to_string()), "duplicate fixture {name}");
        assert!(
            is_public_contract(type_name),
            "fixture {name} uses non-public type {type_name}"
        );
        let outcome = check_case(type_name, &case["value"]);
        assert_eq!(
            outcome.is_ok(),
            valid,
            "fixture {name} ({type_name}) expected valid={valid}, got {outcome:?}"
        );
        let counts = per_type.entry(type_name.to_string()).or_insert((0, 0));
        if valid {
            counts.0 += 1;
        } else {
            counts.1 += 1;
        }
    }

    for contract in CONTRACTS {
        let counts = per_type
            .get(*contract)
            .unwrap_or_else(|| panic!("contract {contract} has no fixture"));
        assert!(counts.0 > 0, "contract {contract} has no valid fixture");
    }
    for contract in ["Job", "JobError", "Settings"] {
        let counts = per_type.get(contract).expect("fixture counts");
        assert!(
            counts.0 > 0 && counts.1 > 0,
            "{contract} needs a valid and an invalid fixture"
        );
    }
}

#[test]
fn nullable_keys_require_presence_but_accept_null() {
    assert!(serde_json::from_value::<ProviderHeaders>(json!({})).is_ok());
    let fixtures = read_json("fixtures.json");
    let job = fixtures["fixtures"]
        .as_array()
        .expect("fixtures")
        .iter()
        .find(|case| case["type"] == json!("Job") && case["valid"] == json!(true))
        .expect("valid job fixture")["value"]
        .clone();
    let with_null = serde_json::from_value::<Job>(job.clone());
    assert!(with_null.is_ok(), "valid job must deserialize");

    let mut missing = job;
    missing.as_object_mut().expect("job object").remove("error");
    assert!(
        serde_json::from_value::<Job>(missing).is_err(),
        "missing nullable key must be rejected"
    );
}

#[test]
fn stage_paths_are_closed_and_end_with_cleanup() {
    let schema = read_json("schema.json");
    let paths = schema["x-transly"]["stage_paths"]
        .as_object()
        .expect("stage_paths");

    let pipelines = [
        Pipeline::Subtitle,
        Pipeline::Audio,
        Pipeline::WebLink,
        Pipeline::Speech,
        Pipeline::Capture,
        Pipeline::VideoLink,
    ];
    assert_eq!(paths.len(), pipelines.len(), "exactly six pipelines");
    for pipeline in pipelines {
        let listed = paths
            .get(pipeline.as_str())
            .unwrap_or_else(|| panic!("missing {} stage paths", pipeline.as_str()))
            .as_array()
            .expect("path list");
        assert!(!listed.is_empty());
        for path in listed {
            let stages: Vec<Stage> = path
                .as_array()
                .expect("stage array")
                .iter()
                .map(|stage| serde_json::from_value(stage.clone()).expect("stage"))
                .collect();
            assert_eq!(
                stages.last(),
                Some(&Stage::Cleanup),
                "{} path must end with cleanup",
                pipeline.as_str()
            );
            validate_stage_path(pipeline, &stages).expect("listed path must validate");
            validate_stage_trace(pipeline, &stages).expect("success trace");
        }
    }

    // No seventh "text" pipeline: plain text is a capture file input.
    assert!(serde_json::from_value::<Pipeline>(json!("text")).is_err());
    assert_eq!(
        stage_paths(Pipeline::Capture)
            .iter()
            .filter(|path| path.contains(&Stage::Ingest))
            .count(),
        6,
        "text, image, comic and PDF inputs are capture paths"
    );
}

#[test]
fn failure_traces_still_run_cleanup() {
    assert!(validate_stage_trace(
        Pipeline::Subtitle,
        &[Stage::Ingest, Stage::ParseSubtitle, Stage::Cleanup]
    )
    .is_ok());
    assert!(
        validate_stage_trace(Pipeline::Subtitle, &[Stage::Ingest, Stage::ParseSubtitle]).is_err(),
        "a failure trace without cleanup is invalid"
    );
    assert!(
        validate_stage_trace(Pipeline::Subtitle, &[Stage::Ocr, Stage::Cleanup]).is_err(),
        "a stage from another pipeline is invalid"
    );
    assert!(
        validate_stage_trace(Pipeline::VideoLink, &[Stage::ProbeMedia, Stage::Cleanup]).is_ok(),
        "probe failure cleans up"
    );
}

#[test]
fn state_transitions_match_the_published_table() {
    let schema = read_json("schema.json");
    let listed = schema["x-transly"]["state_transitions"]
        .as_array()
        .expect("state_transitions");
    let published: Vec<(String, String)> = listed
        .iter()
        .map(|pair| {
            let pair = pair.as_array().expect("pair");
            (
                pair[0].as_str().expect("from").to_string(),
                pair[1].as_str().expect("to").to_string(),
            )
        })
        .collect();
    let expected: Vec<(String, String)> = state_transitions()
        .iter()
        .map(|(from, to)| (from.as_str().to_string(), to.as_str().to_string()))
        .collect();
    assert_eq!(published, expected);

    assert!(!JobState::Succeeded.can_transition_to(JobState::Queued));
    assert!(!JobState::Cancelled.can_transition_to(JobState::Running));
    assert!(JobState::Failed.can_transition_to(JobState::Queued));
    assert!(JobState::Running.can_transition_to(JobState::Cancelling));
    assert!(JobState::Cancelling.can_transition_to(JobState::Cancelled));
}

#[test]
fn segment_bijection_rejects_duplicate_missing_and_foreign_ids() {
    let requested = vec![
        TranslateInputSegment {
            segment_id: id(2),
            source_text: "今日は晴れです。".to_string(),
            source_lang: lang("ja"),
            source_revision: 1,
        },
        TranslateInputSegment {
            segment_id: id(3),
            source_text: "明日は雨です。".to_string(),
            source_lang: lang("ja"),
            source_revision: 1,
        },
    ];
    let produced = |ids: &[(u32, &str)]| {
        ids.iter()
            .map(|(n, text)| TranslateOutputSegment {
                segment_id: id(*n),
                text: (*text).to_string(),
            })
            .collect::<Vec<_>>()
    };

    assert!(check_translation_bijection(&requested, &produced(&[(2, "晴"), (3, "雨")])).is_ok());
    assert_eq!(
        check_translation_bijection(&requested, &produced(&[(2, "晴"), (2, "晴")])),
        Err("DUPLICATE_SEGMENT_ID")
    );
    assert_eq!(
        check_translation_bijection(&requested, &produced(&[(2, "晴")])),
        Err("MISSING_SEGMENT_ID")
    );
    assert_eq!(
        check_translation_bijection(&requested, &produced(&[(2, "晴"), (3, "雨"), (9, "外")])),
        Err("FOREIGN_SEGMENT_ID")
    );
    assert_eq!(
        check_translation_bijection(
            &requested,
            &[
                TranslateOutputSegment {
                    segment_id: id(3),
                    text: "雨".to_string()
                },
                TranslateOutputSegment {
                    segment_id: id(2),
                    text: "晴".to_string()
                }
            ]
        ),
        Ok(()),
        "order does not matter, identity does"
    );
}

#[test]
fn segment_exchange_requires_unique_locators_and_in_bounds_ranges() {
    let requested = SegmentUnit {
        source_text: "今日は晴れです。\n今日は晴れです。".to_string(),
        source_lang: lang("ja"),
    };
    let candidate = |locator: &str, start: u32, end: u32| SegmentCandidate {
        source_text: "今日は晴れです。".to_string(),
        origin_locator: locator.to_string(),
        source_start: start,
        source_end: end,
    };
    let output = |segments: Vec<SegmentCandidate>| SegmentOutput { segments };

    assert!(check_segment_exchange(
        &requested,
        &output(vec![candidate("line:1", 0, 8), candidate("line:2", 9, 17)])
    )
    .is_ok());
    assert_eq!(
        check_segment_exchange(
            &requested,
            &output(vec![candidate("line:1", 0, 8), candidate("line:1", 9, 17)])
        ),
        Err("DUPLICATE_ORIGIN_LOCATOR")
    );
    assert_eq!(
        check_segment_exchange(
            &requested,
            &output(vec![candidate("line:1", 0, 8), candidate("line:2", 9, 18)])
        ),
        Err("INVALID_ARGUMENT")
    );
    assert_eq!(
        check_segment_exchange(
            &requested,
            &output(vec![candidate("line:1", 0, 8), candidate("line:2", 7, 12)])
        ),
        Err("INVALID_ARGUMENT")
    );
    assert_eq!(
        check_segment_exchange(
            &requested,
            &output(vec![candidate("line:1", 0, 8), candidate("line:2", 10, 10)])
        ),
        Err("INVALID_ARGUMENT")
    );
}

#[test]
fn unit_stage_payload_and_output_coupling_is_exclusive() {
    let spec = UnitSpec {
        stage: Stage::Segment,
        unit_key: digest('d'),
        input_fingerprint: digest('1'),
        execution_fingerprint: digest('2'),
        payload: UnitPayload::Segment(SegmentUnit {
            source_text: "今日は晴れです。".to_string(),
            source_lang: lang("ja"),
        }),
    };
    assert!(spec.validate().is_ok());
    let mut wrong_stage = spec.clone();
    wrong_stage.stage = Stage::Translate;
    assert_eq!(wrong_stage.validate(), Err("INVALID_ARGUMENT"));
    let mut wrong_payload = spec.clone();
    wrong_payload.payload = UnitPayload::Empty(EmptyPayload::default());
    assert_eq!(wrong_payload.validate(), Err("INVALID_ARGUMENT"));

    let result = UnitResult {
        schema_version: 1,
        kind: UnitResultKind::UnitResult,
        request_id: id(4),
        job_id: id(3),
        generation: 1,
        unit_key: digest('d'),
        stage: Stage::Segment,
        result: UnitOutput::Segment(SegmentOutput {
            segments: vec![SegmentCandidate {
                source_text: "今日は晴れです。".to_string(),
                origin_locator: "line:1".to_string(),
                source_start: 0,
                source_end: 8,
            }],
        }),
    };
    assert!(result.validate().is_ok());
    let mut wrong_output = result.clone();
    wrong_output.result = UnitOutput::Empty(EmptyPayload::default());
    assert_eq!(wrong_output.validate(), Err("INVALID_ARGUMENT"));
    let mut wrong_stage = result;
    wrong_stage.stage = Stage::Translate;
    assert_eq!(wrong_stage.validate(), Err("INVALID_ARGUMENT"));
}

#[test]
fn asr_stage_requires_the_asr_payload_and_output() {
    let spec = UnitSpec {
        stage: Stage::Transcribe,
        unit_key: digest('d'),
        input_fingerprint: digest('1'),
        execution_fingerprint: digest('2'),
        payload: UnitPayload::Asr(AsrUnit {
            media_path: "/granted/audio.wav".to_string(),
            source_lang: lang("zh"),
            resume_from_ms: 0,
        }),
    };
    assert!(spec.validate().is_ok());
    let mut wrong_payload = spec.clone();
    wrong_payload.payload = UnitPayload::Empty(EmptyPayload::default());
    assert_eq!(wrong_payload.validate(), Err("INVALID_ARGUMENT"));

    let result = UnitResult {
        schema_version: 1,
        kind: UnitResultKind::UnitResult,
        request_id: id(4),
        job_id: id(3),
        generation: 1,
        unit_key: digest('d'),
        stage: Stage::Transcribe,
        result: UnitOutput::Asr(AsrOutput {
            cues: vec![AsrCue {
                text: "你好".to_string(),
                start_ms: 500,
                end_ms: 1500,
                locator: "asr:v1:500-1500".to_string(),
                adapter: "sensevoice".to_string(),
            }],
        }),
    };
    assert!(result.validate().is_ok());
    let mut wrong_output = result.clone();
    wrong_output.result = UnitOutput::Empty(EmptyPayload::default());
    assert_eq!(wrong_output.validate(), Err("INVALID_ARGUMENT"));
    let mut wrong_adapter = result.clone();
    match &mut wrong_adapter.result {
        UnitOutput::Asr(output) => output.cues[0].adapter = "whisper".to_string(),
        _ => unreachable!("asr output"),
    }
    assert_eq!(wrong_adapter.validate(), Err("INVALID_ARGUMENT"));
}

#[test]
fn default_settings_match_the_canonical_defaults() {
    let defaults = read_json("default-settings.json");
    let typed = Settings::default();
    assert_eq!(
        defaults,
        serde_json::to_value(&typed).expect("settings value")
    );
    typed.validate().expect("defaults are valid");

    let bar = &defaults["desktop"]["speech_bar"];
    assert_eq!(bar["width_px"], json!(720));
    assert_eq!(bar["font_scale"], json!(1.0));
    assert_eq!(bar["opacity"], json!(92));
    assert_eq!(bar["text_color"], json!("follow_theme"));
    assert_eq!(bar["position"], Value::Null);
    assert_eq!(bar["locked"], json!(true));
    assert_eq!(bar["calibration_enabled"], json!(false));
    assert_eq!(defaults["theme"], json!("quiet"));
    assert_eq!(defaults["ui_language"], json!("zh-Hans"));
    assert_eq!(defaults["target_lang"], json!("zh-Hans"));
    assert_eq!(defaults["quality"], json!("standard"));
    assert_eq!(defaults["cloud_enabled"], json!(false));
    assert_eq!(defaults["history_enabled"], json!(true));
    assert_eq!(
        defaults["desktop"]["shortcuts"]["launcher"],
        json!("CmdOrCtrl+Shift+Space")
    );
    assert_eq!(
        defaults["desktop"]["shortcuts"]["selection"],
        json!("CmdOrCtrl+Shift+Y")
    );
    assert_eq!(defaults["desktop"]["shortcuts"]["screenshot"], Value::Null);
    assert_eq!(defaults["video_link"]["browser_preference"], json!("firefox"));
    let settings = defaults.as_object().expect("settings object");
    for forbidden in [
        "appearance_mode",
        "permissions",
        "cookie",
        "api_key",
        "api_key_ref",
    ] {
        assert!(!settings.contains_key(forbidden), "{forbidden} must not exist");
    }
}

#[test]
fn error_codes_are_separated_from_transport_and_video_link_codes() {
    assert!(serde_json::from_value::<ErrorCode>(json!("ENGINE_CRASHED")).is_err());
    assert!(serde_json::from_value::<ErrorCode>(json!("VL_TIMEOUT")).is_err());
    assert!(serde_json::from_value::<ErrorCode>(json!("WEB_QUERY_NOT_DURABLE")).is_err());
    assert!(serde_json::from_value::<VideoLinkError>(json!("INVALID_ARGUMENT")).is_err());
    assert!(serde_json::from_value::<VideoLinkError>(json!("WEB_QUERY_NOT_DURABLE")).is_err());
    assert!(serde_json::from_value::<WebLinkError>(json!("VL_TIMEOUT")).is_err());

    let error = JobError {
        code: ErrorCode::LocalInferenceFailed,
        domain: Some(ErrorDomain::VideoLink),
        domain_code: Some(DomainCode::VideoLink(VideoLinkError::Timeout)),
        stage: Stage::ResolveLink,
        retryable: true,
        message_key: Label::try_from("error.vl_timeout").expect("label"),
        details: JobErrorDetails {
            segment_id: None,
            asset_id: None,
            component: None,
            model_download: None,
            model_install_error: None,
        },
    };
    error.validate().expect("video link domain pair");

    let mut web_error = error.clone();
    web_error.code = ErrorCode::InvalidArgument;
    web_error.domain = Some(ErrorDomain::WebLink);
    web_error.domain_code = Some(DomainCode::WebLink(WebLinkError::QueryNotDurable));
    web_error.retryable = false;
    web_error.message_key = Label::try_from("stage.web_query_not_durable").expect("label");
    web_error.validate().expect("web link domain pair");

    let mut broken = error.clone();
    broken.domain_code = None;
    assert_eq!(broken.validate(), Err("INVALID_ARGUMENT"));

    let mut broken = error.clone();
    broken.domain = None;
    assert_eq!(broken.validate(), Err("INVALID_ARGUMENT"));

    // A code from one family cannot be reported under the other domain.
    let mut broken = web_error.clone();
    broken.domain = Some(ErrorDomain::VideoLink);
    assert_eq!(broken.validate(), Err("INVALID_ARGUMENT"));

    assert_eq!(
        transport_job_error(TransportCode::EngineCrashed),
        Some(ErrorCode::InternalError)
    );
    assert_eq!(
        transport_job_error(TransportCode::EngineNotReady),
        Some(ErrorCode::ModelUnavailable)
    );
    assert_eq!(transport_job_error(TransportCode::EventGap), None);
    assert_eq!(transport_job_error(TransportCode::CursorStale), None);
}

#[test]
fn missing_component_is_a_required_nullable_key() {
    let error = TransportError {
        code: TransportCode::EngineNotReady,
        retryable: true,
        domain_code: None,
        component: None,
    };
    let value = serde_json::to_value(&error).expect("transport error serializes");
    assert!(
        value
            .as_object()
            .expect("transport error is an object")
            .contains_key("component"),
        "the component key is always present"
    );
    assert_eq!(value["component"], Value::Null);
    assert_eq!(
        serde_json::from_value::<TransportError>(value).expect("the null key round-trips"),
        error
    );

    // A frame without the key is not the frozen contract, and neither is one
    // with a field the contract never named.
    let absent = json!({"code": "ENGINE_NOT_READY", "retryable": true, "domain_code": null});
    assert!(serde_json::from_value::<TransportError>(absent).is_err());
    let unknown = json!({
        "code": "ENGINE_NOT_READY",
        "retryable": true,
        "domain_code": null,
        "component": null,
        "extra": 1,
    });
    assert!(serde_json::from_value::<TransportError>(unknown).is_err());

    let details = JobErrorDetails {
        segment_id: None,
        asset_id: None,
        component: Some(Label::try_from("onnxruntime".to_owned()).expect("label")),
        model_download: None,
        model_install_error: None,
    };
    let value = serde_json::to_value(&details).expect("details serialize");
    assert_eq!(value["component"], json!("onnxruntime"));
    assert_eq!(
        serde_json::from_value::<JobErrorDetails>(value).expect("details round-trip"),
        details
    );
}

#[test]
fn job_error_keeps_pending_model_download_consent_and_install_cause() {
    let details = JobErrorDetails {
        segment_id: None,
        asset_id: None,
        component: Some(Label::try_from("qwen3-4b-q4_k_m".to_owned()).expect("catalog id")),
        model_download: Some(ModelDownloadConsent {
            catalog_id: Label::try_from("qwen3-4b-q4_k_m".to_owned()).expect("catalog id"),
            generation: 4,
            size_bytes: 2_498_000_000,
            source_url: "https://models.example/commit/model.gguf".to_owned(),
            license: None,
            decision: ModelDownloadDecision::Pending,
        }),
        model_install_error: Some(ModelInstallError {
            code: "DISK_FULL".to_owned(),
            retryable: true,
            message_key: "model.error.disk_full".to_owned(),
            action_ids: vec!["model.cleanup".to_owned(), "model.choose_root".to_owned()],
            diagnostic_id: Some("operation-id".to_owned()),
            dependency: None,
        }),
    };
    let value = serde_json::to_value(&details).expect("details serialize");
    assert_eq!(value["model_download"]["decision"], json!("pending"));
    assert_eq!(value["model_download"]["generation"], json!(4));
    assert_eq!(value["model_install_error"]["code"], json!("DISK_FULL"));
    assert_eq!(
        serde_json::from_value::<JobErrorDetails>(value).expect("details round-trip"),
        details
    );
}

#[test]
fn job_validation_couples_terminal_state_and_cancel() {
    let fixtures = read_json("fixtures.json");
    let job: Job = serde_json::from_value(
        fixtures["fixtures"]
            .as_array()
            .expect("fixtures")
            .iter()
            .find(|case| case["type"] == json!("Job") && case["valid"] == json!(true))
            .expect("job fixture")["value"]
            .clone(),
    )
    .expect("job deserializes");
    job.validate().expect("fixture job is valid");

    let mut queued_with_outcome = job.clone();
    queued_with_outcome.state = JobState::Queued;
    queued_with_outcome.terminal_outcome = Some(TerminalOutcome::Succeeded);
    assert_eq!(queued_with_outcome.validate(), Err("INVALID_ARGUMENT"));

    let mut succeeded_without_outcome = job.clone();
    succeeded_without_outcome.state = JobState::Succeeded;
    assert_eq!(
        succeeded_without_outcome.validate(),
        Err("INVALID_ARGUMENT")
    );

    let mut cancelled_flag = job.clone();
    cancelled_flag.cancel_requested = true;
    assert_eq!(cancelled_flag.validate(), Err("INVALID_ARGUMENT"));

    let mut failed_without_error = job.clone();
    failed_without_error.state = JobState::Failed;
    failed_without_error.terminal_outcome = Some(TerminalOutcome::Failed);
    assert_eq!(failed_without_error.validate(), Err("INVALID_ARGUMENT"));

    let mut bad_stage = job;
    bad_stage.stage = Stage::Ocr;
    assert_eq!(bad_stage.validate(), Err("INVALID_ARGUMENT"));
}
