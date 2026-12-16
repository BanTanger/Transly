//! Emits the frozen cross-language contract artifacts.
//!
//! `cargo run -p transly-core --bin export-contracts [--out <dir>]` writes
//! `contracts/schema.json`, `contracts/fixtures.json` and
//! `contracts/default-settings.json` at the workspace root.
//!
//! Fixtures marked valid are built from typed Rust values before serialization,
//! so a type change breaks generation instead of silently drifting. Every case
//! is re-parsed and validated with the same function the Rust tests use.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use schemars::gen::SchemaSettings;
use serde::Serialize;
use serde_json::{json, Value};

use transly_core::contracts::{
    check_case, collect_schema_defs, job_error_domain_rules, job_state_rules, x_transly, CONTRACTS,
    SCHEMA_ID, TYPES,
};
use transly_core::*;

const SCHEMA_VERSION: u32 = 1;

fn main() {
    if let Err(error) = run() {
        eprintln!("export-contracts: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let output = output_dir()?;
    fs::create_dir_all(&output).map_err(|error| format!("create {}: {error}", output.display()))?;

    let schema = build_schema()?;
    write_json(&output.join("schema.json"), &schema)?;

    let fixtures = build_fixtures()?;
    write_json(&output.join("fixtures.json"), &fixtures)?;

    let defaults = serde_json::to_value(Settings::default())
        .map_err(|error| format!("default settings: {error}"))?;
    check_case("Settings", &defaults).map_err(|error| format!("default settings invalid: {error}"))?;
    write_json(&output.join("default-settings.json"), &defaults)?;

    println!(
        "wrote {} schema definitions, {} fixtures, default settings to {}",
        TYPES.len(),
        fixtures
            .get("fixtures")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0),
        output.display()
    );
    Ok(())
}

fn output_dir() -> Result<PathBuf, String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--out" {
            let value = args.next().ok_or("--out needs a directory")?;
            return Ok(PathBuf::from(value));
        }
        return Err(format!("unknown argument {arg}"));
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(|path| path.parent())
        .ok_or("cannot resolve workspace root")?;
    Ok(root.join("contracts"))
}

fn write_json(path: &PathBuf, value: &Value) -> Result<(), String> {
    let mut body = serde_json::to_string_pretty(value)
        .map_err(|error| format!("serialize {}: {error}", path.display()))?;
    body.push('\n');
    fs::write(path, body).map_err(|error| format!("write {}: {error}", path.display()))
}

fn build_schema() -> Result<Value, String> {
    let mut generator = SchemaSettings::draft07().into_generator();
    collect_schema_defs(&mut generator);
    let definitions = generator.definitions().clone();
    let mut defs = serde_json::to_value(&definitions).map_err(|error| error.to_string())?;
    rewrite_refs(&mut defs);
    require_nullable_properties(&mut defs)?;

    let map = defs
        .as_object_mut()
        .ok_or("definitions are not an object")?;
    for name in TYPES {
        if !map.contains_key(*name) {
            return Err(format!("missing schema definition {name}"));
        }
    }

    let job_error = map
        .get_mut("JobError")
        .and_then(Value::as_object_mut)
        .ok_or("JobError definition missing")?;
    let rules = job_error_domain_rules();
    let all_of = rules.get("allOf").cloned().ok_or("job error rules")?;
    job_error.insert("allOf".to_string(), all_of);

    let job = map
        .get_mut("Job")
        .and_then(Value::as_object_mut)
        .ok_or("Job definition missing")?;
    let rules = job_state_rules();
    let all_of = rules.get("allOf").cloned().ok_or("job state rules")?;
    job.insert("allOf".to_string(), all_of);

    let floating = map.get_mut("FloatingBall")
        .and_then(Value::as_object_mut).ok_or("FloatingBall definition missing")?;
    floating.insert("oneOf".to_owned(), json!([
        {"properties":{"x":{"type":"null"},"y":{"type":"null"}}},
        {"properties":{"x":{"type":"number","minimum":0,"maximum":1},
                       "y":{"type":"number","minimum":0,"maximum":1}}}
    ]));
    map.get_mut("ProviderCapabilities").and_then(|value| value.get_mut("properties"))
        .and_then(|value| value.get_mut("effort_levels"))
        .and_then(Value::as_object_mut).ok_or("effort levels")?
        .insert("uniqueItems".into(), json!(true));
    for (name, field, translated, segmented, ocr, asr) in [
        ("UnitRequest", "payload", "TranslateUnit", "SegmentUnit", "OcrUnit", "AsrUnit"),
        ("UnitSpec", "payload", "TranslateUnit", "SegmentUnit", "OcrUnit", "AsrUnit"),
        ("UnitResult", "result", "TranslateOutput", "SegmentOutput", "OcrOutput", "AsrOutput"),
    ] {
        map.get_mut(name).and_then(Value::as_object_mut).ok_or("unit definition")?
            .insert("allOf".into(), json!([
                {
                    "if":{"properties":{"stage":{"const":"translate"}},"required":["stage"]},
                    "then":{"properties":{field:{"$ref":format!("#/$defs/{translated}")}}}
                },
                {
                    "if":{"properties":{"stage":{"const":"segment"}},"required":["stage"]},
                    "then":{"properties":{field:{"$ref":format!("#/$defs/{segmented}")}}}
                },
                {
                    "if":{"properties":{"stage":{"enum":["detect_text","ocr"]}},"required":["stage"]},
                    "then":{"properties":{field:{"$ref":format!("#/$defs/{ocr}")}}}
                },
                {
                    "if":{"properties":{"stage":{"enum":["vad","transcribe"]}},"required":["stage"]},
                    "then":{"properties":{field:{"$ref":format!("#/$defs/{asr}")}}}
                },
                {
                    "if":{"properties":{"stage":{"not":{"enum":["translate","segment","detect_text","ocr","vad","transcribe"]}}},"required":["stage"]},
                    "then":{"properties":{field:{"$ref":"#/$defs/EmptyPayload"}}}
                }
            ]));
    }
    for definition in map.values_mut() {
        if let Some(target) = definition.get_mut("properties").and_then(Value::as_object_mut)
            .and_then(|properties| properties.get_mut("target_lang")) {
            let original = target.take();
            *target = json!({"allOf":[original,{"not":{"type":"string","pattern":"^[uU][nN][dD]$"}}]});
        }
    }
    for (name, budget) in [("Label", 1024), ("Lang", 35), ("Accelerator", 64)] {
        let definition = map.get_mut(name).and_then(Value::as_object_mut).ok_or("string definition")?;
        definition.insert("maxUtf8Bytes".into(), json!(budget));
        definition.insert("maxLength".into(), json!(budget));
    }
    for (name, field, budget) in [("TextLink", "href", 2048),
        ("Asset", "relative_path", 1024), ("ModelFile", "path", 1024)] {
        map.get_mut(name).and_then(|value| value.get_mut("properties"))
            .and_then(|value| value.get_mut(field)).and_then(Value::as_object_mut)
            .ok_or("budgeted string")?.insert("maxUtf8Bytes".into(), json!(budget));
    }
    for (name, field, budget) in [
        ("SegmentUnit", "source_text", MAX_SEGMENT_SOURCE_BYTES),
        ("SegmentCandidate", "source_text", MAX_SEGMENT_SOURCE_BYTES),
        ("SegmentCandidate", "origin_locator", MAX_SEGMENT_LOCATOR_BYTES),
    ] {
        let definition = map.get_mut(name).and_then(|value| value.get_mut("properties"))
            .and_then(|value| value.get_mut(field)).and_then(Value::as_object_mut)
            .ok_or("segment string budget")?;
        definition.insert("maxUtf8Bytes".into(), json!(budget));
        definition.insert("maxLength".into(), json!(budget));
    }
    for name in ["Settings", "PortableSettings"] {
        map.get_mut(name).and_then(|value| value.get_mut("properties"))
            .and_then(|value| value.get_mut("ui_language")).and_then(Value::as_object_mut)
            .ok_or("UI language")?.insert("not".into(), json!({"type":"string","pattern":"^[uU][nN][dD]$"}));
    }
    for (name, field, min) in [("EngineHelloParams","data_endpoint",1),
        ("TranslateOutputSegment","text",1),
        ("SegmentUnit","source_text",1),
        ("SegmentCandidate","source_text",1),
        ("SegmentCandidate","origin_locator",1)] {
        map.get_mut(name).and_then(|value| value.get_mut("properties"))
            .and_then(|value| value.get_mut(field)).and_then(Value::as_object_mut)
            .ok_or("nonempty string")?.insert("minLength".into(), json!(min));
    }
    for (name, field) in [("EngineRunParams","input_refs"),("TranslateUnit","segments")] {
        map.get_mut(name).and_then(|value| value.get_mut("properties"))
            .and_then(|value| value.get_mut(field)).and_then(Value::as_object_mut)
            .ok_or("nonempty list")?.insert("minItems".into(), json!(1));
    }

    Ok(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": SCHEMA_ID,
        "title": "Transly contract bundle v1",
        "description": "Authoritative boundary types from docs/design/15-data-model.md, 18-video-link.md and 20-desktop-integration.md. Generated by transly-core; do not edit by hand.",
        "$defs": defs,
        "x-transly": x_transly(),
    }))
}

fn rewrite_refs(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(target)) = map.get_mut("$ref") {
                if let Some(rest) = target.strip_prefix("#/definitions/") {
                    *target = format!("#/$defs/{rest}");
                }
            }
            for (_, child) in map.iter_mut() {
                rewrite_refs(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_refs(item);
            }
        }
        _ => {}
    }
}

/// `docs/design/15-data-model.md` §2.2: `?` means "the key MUST be present and
/// MAY be null". Serde already rejects a missing `Option` field, so the schema
/// must list every nullable property as required. `ProviderHeaders` is the one
/// exception: its fields carry `#[serde(default)]` and are genuinely optional.
fn require_nullable_properties(defs: &mut Value) -> Result<(), String> {
    let map = defs
        .as_object_mut()
        .ok_or("definitions are not an object")?;
    for (name, definition) in map.iter_mut() {
        // Provider headers predate the required-nullable rule and may be
        // absent. `ApiError.detail` is the envelope's documented optional
        // `detail:string?`, so it stays absent when the failure names nothing.
        if name == "ProviderHeaders" || name == "ApiError" {
            continue;
        }
        close_nullable_properties(definition);
    }
    Ok(())
}

fn close_nullable_properties(schema: &mut Value) {
    let object = match schema.as_object_mut() {
        Some(object) => object,
        None => return,
    };

    let mut required: Vec<String> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    if let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) {
        let mut nullable: Vec<String> = properties
            .iter()
            .filter(|(_, property)| accepts_null(property))
            .map(|(key, _)| key.clone())
            .collect();
        nullable.sort();
        for key in nullable {
            if !required.contains(&key) {
                required.push(key);
            }
        }
    }

    if !required.is_empty() {
        required.sort();
        object.insert(
            "required".to_string(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }

    if let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) {
        for (_, child) in properties.iter_mut() {
            close_nullable_properties(child);
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(items) = object.get_mut(key).and_then(Value::as_array_mut) {
            for item in items {
                close_nullable_properties(item);
            }
        }
    }
    if let Some(items) = object.get_mut("items") {
        match items {
            Value::Array(list) => {
                for item in list {
                    close_nullable_properties(item);
                }
            }
            single => close_nullable_properties(single),
        }
    }
}

fn accepts_null(schema: &Value) -> bool {
    if let Some(kind) = schema.get("type") {
        match kind {
            Value::String(text) => text == "null",
            Value::Array(kinds) => kinds.iter().any(|kind| kind.as_str() == Some("null")),
            _ => false,
        }
    } else if let Some(any) = schema.get("anyOf").and_then(Value::as_array) {
        any.iter().any(accepts_null)
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct Fixtures {
    cases: Vec<Value>,
    names: BTreeSet<String>,
    per_type: BTreeMap<String, (u32, u32)>,
}

impl Fixtures {
    fn new() -> Self {
        Self {
            cases: Vec::new(),
            names: BTreeSet::new(),
            per_type: BTreeMap::new(),
        }
    }

    fn valid(&mut self, name: &str, type_name: &str, value: Value) -> Result<(), String> {
        check_case(type_name, &value)
            .map_err(|error| format!("fixture {name} ({type_name}) should be valid: {error}"))?;
        self.push(name, type_name, true, value)
    }

    fn invalid(&mut self, name: &str, type_name: &str, value: Value) -> Result<(), String> {
        if check_case(type_name, &value).is_ok() {
            return Err(format!(
                "fixture {name} ({type_name}) is marked invalid but the core accepted it"
            ));
        }
        self.push(name, type_name, false, value)
    }

    fn push(
        &mut self,
        name: &str,
        type_name: &str,
        valid: bool,
        value: Value,
    ) -> Result<(), String> {
        if !self.names.insert(name.to_string()) {
            return Err(format!("duplicate fixture name {name}"));
        }
        if !CONTRACTS.contains(&type_name) {
            return Err(format!("fixture {name} uses non-public type {type_name}"));
        }
        let counts = self.per_type.entry(type_name.to_string()).or_insert((0, 0));
        if valid {
            counts.0 += 1;
        } else {
            counts.1 += 1;
        }
        self.cases.push(json!({
            "name": name,
            "type": type_name,
            "valid": valid,
            "value": value,
        }));
        Ok(())
    }

    fn finish(mut self) -> Result<Value, String> {
        for contract in CONTRACTS {
            match self.per_type.get(*contract) {
                None => return Err(format!("contract {contract} has no fixture")),
                Some((0, _)) => return Err(format!("contract {contract} has no valid fixture")),
                Some(_) => {}
            }
        }
        for contract in ["Job", "JobError", "Settings"] {
            match self.per_type.get(contract) {
                Some((valid, invalid)) if *valid > 0 && *invalid > 0 => {}
                _ => return Err(format!("{contract} needs a valid and an invalid fixture")),
            }
        }
        self.cases
            .sort_by(|left, right| {
                let left = left.get("name").and_then(Value::as_str).unwrap_or("");
                let right = right.get("name").and_then(Value::as_str).unwrap_or("");
                left.cmp(right)
            });
        Ok(json!({
            "schema_version": SCHEMA_VERSION,
            "fixtures": Value::Array(self.cases),
        }))
    }
}

fn value_of<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn build_fixtures() -> Result<Value, String> {
    let mut fixtures = Fixtures::new();
    let graph = Sample::new();

    // Value types.
    fixtures.valid("value.id", "Id", json!(graph.id(1)))?;
    fixtures.valid("value.time", "Time", json!(graph.now()))?;
    fixtures.valid("value.lang", "Lang", json!("zh-Hans"))?;
    fixtures.valid("value.digest", "Digest", json!(graph.digest('a')))?;
    fixtures.valid("value.bbox", "BBox", value_of(&graph.bbox)?)?;
    fixtures.valid("value.point", "Point", value_of(&graph.point)?)?;
    fixtures.valid("value.polygon", "Polygon", value_of(&graph.polygon)?)?;
    fixtures.valid("value.range", "Range", value_of(&graph.range)?)?;
    fixtures.valid("value.container_path", "ContainerPath", value_of(&graph.container)?)?;

    fixtures.invalid("invalid.id.uppercase", "Id", json!("019BA100-0000-7000-8000-000000000001"))?;
    fixtures.invalid("invalid.id.v4", "Id", json!("019ba100-0000-4000-8000-000000000001"))?;
    fixtures.invalid("invalid.time.no_millis", "Time", json!("2026-12-04T00:00:00Z"))?;
    fixtures.invalid("invalid.time.bad_day", "Time", json!("2026-02-30T00:00:00.000Z"))?;
    fixtures.invalid("invalid.digest.short", "Digest", json!("sha256:abc"))?;
    fixtures.invalid("invalid.lang.too_short", "Lang", json!("j"))?;
    for (type_name, value) in [
        ("Id", graph.id(1)), ("Lang", "en".to_string()),
        ("Time", graph.now()), ("Digest", graph.digest('a')),
    ] {
        fixtures.invalid(
            &format!("invalid.{}.trailing_newline", type_name.to_lowercase()),
            type_name, json!(format!("{value}\n")),
        )?;
    }
    fixtures.invalid("invalid.point.out_of_range", "Point", json!([1.5, 0.2]))?;
    fixtures.invalid(
        "invalid.polygon.two_points",
        "Polygon",
        json!([[0.0, 0.0], [1.0, 1.0]]),
    )?;

    // Enumerations.
    for (type_name, value) in [
        ("Quality", "fast"),
        ("Pipeline", "video_link"),
        ("DocumentKind", "pdf"),
        ("Theme", "quiet"),
        ("Browser", "firefox"),
        ("ErrorCode", "INVALID_ARGUMENT"),
        ("WarningCode", "KEYWORD_BLOCKED"),
        ("VideoLinkError", "VL_LOGIN_REQUIRED"),
        ("WebLinkError", "WEB_QUERY_NOT_DURABLE"),
        ("TransportCode", "ENGINE_NOT_READY"),
        ("JobState", "queued"),
        ("Stage", "translate"),
    ] {
        fixtures.valid(&format!("enum.{type_name}"), type_name, json!(value))?;
    }
    fixtures.invalid("invalid.quality.unknown", "Quality", json!("ultra"))?;
    fixtures.invalid("invalid.theme.dark", "Theme", json!("dark"))?;
    fixtures.invalid("invalid.browser.opera", "Browser", json!("opera"))?;
    fixtures.invalid("invalid.stage.unknown", "Stage", json!("rewrite"))?;
    fixtures.invalid("invalid.job_state.unknown", "JobState", json!("paused"))?;
    fixtures.invalid(
        "invalid.error_code.transport",
        "ErrorCode",
        json!("ENGINE_CRASHED"),
    )?;
    fixtures.invalid(
        "invalid.error_code.video_link",
        "ErrorCode",
        json!("VL_TIMEOUT"),
    )?;
    fixtures.invalid(
        "invalid.video_link_error.error_code",
        "VideoLinkError",
        json!("INVALID_ARGUMENT"),
    )?;
    fixtures.invalid(
        "invalid.web_link_error.video_link_code",
        "WebLinkError",
        json!("VL_TIMEOUT"),
    )?;
    fixtures.invalid(
        "invalid.transport_code.error_code",
        "TransportCode",
        json!("CANCELLED"),
    )?;

    // Stage graph and state machine.
    let subtitle_path = stage_paths(Pipeline::Subtitle)
        .first().ok_or("subtitle has no stage path")?.clone();
    fixtures.valid(
        "stage_path.subtitle",
        "StagePath",
        value_of(&StagePath {
            pipeline: Pipeline::Subtitle,
            stages: subtitle_path.clone(),
        })?,
    )?;
    fixtures.valid(
        "stage_path.video_link",
        "StagePath",
        value_of(&StagePath {
            pipeline: Pipeline::VideoLink,
            stages: stage_paths(Pipeline::VideoLink)
                .first().ok_or("video_link has no stage path")?.clone(),
        })?,
    )?;
    fixtures.valid(
        "state_transition.queued_running",
        "StateTransition",
        value_of(&StateTransition {
            from: JobState::Queued,
            to: JobState::Running,
        })?,
    )?;
    fixtures.valid(
        "state_transition.running_cancelling",
        "StateTransition",
        value_of(&StateTransition {
            from: JobState::Running,
            to: JobState::Cancelling,
        })?,
    )?;

    let mut missing = subtitle_path.clone();
    missing.retain(|stage| *stage != Stage::Export);
    fixtures.invalid(
        "invalid.stage_path.missing_stage",
        "StagePath",
        value_of(&StagePath {
            pipeline: Pipeline::Subtitle,
            stages: missing,
        })?,
    )?;
    let mut duplicate = subtitle_path.clone();
    duplicate.insert(1, Stage::Ingest);
    fixtures.invalid(
        "invalid.stage_path.duplicate_stage",
        "StagePath",
        value_of(&StagePath {
            pipeline: Pipeline::Subtitle,
            stages: duplicate,
        })?,
    )?;
    fixtures.invalid(
        "invalid.stage_path.foreign_stage",
        "StagePath",
        value_of(&StagePath {
            pipeline: Pipeline::Subtitle,
            stages: vec![Stage::Ingest, Stage::Ocr, Stage::Cleanup],
        })?,
    )?;
    fixtures.invalid(
        "invalid.state_transition.succeeded_queued",
        "StateTransition",
        json!({"from": "succeeded", "to": "queued"}),
    )?;
    fixtures.invalid(
        "invalid.state_transition.cancelled_running",
        "StateTransition",
        json!({"from": "cancelled", "to": "running"}),
    )?;

    // Entities.
    fixtures.valid(
        "source_ref.asset",
        "SourceRef",
        value_of(&graph.source_ref())?,
    )?;
    fixtures.invalid(
        "invalid.source_ref.unknown_type",
        "SourceRef",
        json!({"type": "file", "asset_id": graph.id(1)}),
    )?;
    fixtures.invalid(
        "invalid.source_ref.extra_field",
        "SourceRef",
        json!({"type": "asset", "asset_id": graph.id(1), "path": "/tmp/a.pdf"}),
    )?;
    fixtures.valid("document", "Document", value_of(&graph.document())?)?;
    fixtures.valid(
        "document_summary",
        "DocumentSummary",
        value_of(&graph.document_summary())?,
    )?;
    fixtures.valid("segment", "Segment", value_of(&graph.segment())?)?;
    fixtures.valid(
        "segment_summary",
        "SegmentSummary",
        value_of(&graph.segment_summary())?,
    )?;
    fixtures.valid("text_ref", "TextRef", value_of(&graph.text_ref())?)?;
    fixtures.valid("text_block", "TextBlock", value_of(&graph.text_block())?)?;
    fixtures.valid("translation", "Translation", value_of(&graph.translation())?)?;
    fixtures.valid("subtitle_cue", "SubtitleCue", value_of(&graph.cue())?)?;
    fixtures.valid(
        "subtitle_cue_segment",
        "SubtitleCueSegment",
        value_of(&graph.cue_segment())?,
    )?;
    fixtures.valid("asset", "Asset", value_of(&graph.asset())?)?;
    fixtures.valid(
        "provider_profile",
        "ProviderProfile",
        value_of(&graph.provider())?,
    )?;
    fixtures.valid("glossary_term", "GlossaryTerm", value_of(&graph.term())?)?;
    fixtures.valid("history_entry", "HistoryEntry", value_of(&graph.history())?)?;
    fixtures.valid("warning", "Warning", value_of(&graph.warning())?)?;
    fixtures.valid("progress", "Progress", value_of(&graph.progress())?)?;

    let mut invalid_document = value_of(&graph.document())?;
    invalid_document["revision"] = json!(0);
    fixtures.invalid("invalid.document.revision_zero", "Document", invalid_document)?;
    let mut invalid_segment = value_of(&graph.segment())?;
    invalid_segment["kind"] = json!("paragraph");
    fixtures.invalid("invalid.segment.unknown_kind", "Segment", invalid_segment)?;
    let mut invalid_segment = value_of(&graph.segment())?;
    invalid_segment["text"] = json!("duplicate payload");
    fixtures.invalid("invalid.segment.extra_field", "Segment", invalid_segment)?;
    let mut invalid_cue = value_of(&graph.cue())?;
    invalid_cue["lines"] = json!([]);
    fixtures.invalid("invalid.subtitle_cue.no_lines", "SubtitleCue", invalid_cue)?;
    let mut invalid_asset = value_of(&graph.asset())?;
    invalid_asset["relative_path"] = json!("/absolute/page.png");
    fixtures.invalid("invalid.asset.absolute_path", "Asset", invalid_asset)?;
    let mut invalid_warning = value_of(&graph.warning())?;
    invalid_warning["message_key"] = json!("");
    fixtures.invalid("invalid.warning.empty_message_key", "Warning", invalid_warning)?;

    // Job.
    fixtures.valid("job", "Job", value_of(&graph.job())?)?;
    fixtures.valid("job_error.none", "JobError", value_of(&graph.job_error())?)?;
    fixtures.valid("job_options", "JobOptions", value_of(&graph.options())?)?;
    fixtures.valid("job_summary", "JobSummary", value_of(&graph.job_summary())?)?;
    fixtures.valid("job_event", "JobEvent", value_of(&graph.job_event())?)?;

    let mut invalid_job = value_of(&graph.job())?;
    invalid_job["attempt"] = json!(0);
    fixtures.invalid("invalid.job.attempt_zero", "Job", invalid_job)?;
    let mut invalid_job = value_of(&graph.job())?;
    invalid_job["state"] = json!("paused");
    fixtures.invalid("invalid.job.unknown_state", "Job", invalid_job)?;
    let mut invalid_job = value_of(&graph.job())?;
    invalid_job["state"] = json!("queued");
    invalid_job["terminal_outcome"] = json!("succeeded");
    fixtures.invalid(
        "invalid.job.terminal_outcome_on_queued",
        "Job",
        invalid_job,
    )?;
    let mut invalid_job = value_of(&graph.job())?;
    invalid_job["cancel_requested"] = json!(true);
    fixtures.invalid("invalid.job.cancel_requested_running", "Job", invalid_job)?;
    let mut missing_nullable = value_of(&graph.job())?;
    if let Some(object) = missing_nullable.as_object_mut() {
        object.remove("error");
    }
    fixtures.invalid(
        "invalid.job.missing_nullable_error",
        "Job",
        missing_nullable,
    )?;
    let mut invalid_options = value_of(&graph.options())?;
    invalid_options["output_format"] = json!("docx");
    fixtures.invalid(
        "invalid.job_options.unknown_output_format",
        "JobOptions",
        invalid_options,
    )?;

    let mut video_error = value_of(&graph.job_error())?;
    video_error["domain"] = json!("video_link");
    video_error["domain_code"] = json!(null);
    fixtures.invalid(
        "invalid.job_error.video_link_without_code",
        "JobError",
        video_error,
    )?;
    let mut video_error = value_of(&graph.job_error())?;
    video_error["domain"] = json!(null);
    video_error["domain_code"] = json!("VL_TIMEOUT");
    fixtures.invalid(
        "invalid.job_error.code_without_domain",
        "JobError",
        video_error,
    )?;
    let mut video_error = value_of(&graph.job_error())?;
    video_error["domain"] = json!("desktop");
    video_error["domain_code"] = json!("VL_TIMEOUT");
    fixtures.invalid(
        "invalid.job_error.unknown_domain",
        "JobError",
        video_error,
    )?;
    let mut video_error = value_of(&graph.job_error())?;
    video_error["code"] = json!("ENGINE_CRASHED");
    fixtures.invalid("invalid.job_error.transport_code", "JobError", video_error)?;

    // A web-link rejection carries its own closed WEB_* family; the domain and
    // the code must agree, exactly like the video-link pair above.
    let mut web_error = value_of(&graph.job_error())?;
    web_error["domain"] = json!("web_link");
    web_error["domain_code"] = json!("WEB_QUERY_NOT_DURABLE");
    web_error["code"] = json!("INVALID_ARGUMENT");
    web_error["retryable"] = json!(false);
    web_error["message_key"] = json!("stage.web_query_not_durable");
    fixtures.valid("job_error.web_link", "JobError", web_error)?;
    let mut web_error = value_of(&graph.job_error())?;
    web_error["domain"] = json!("web_link");
    web_error["domain_code"] = json!(null);
    fixtures.invalid(
        "invalid.job_error.web_link_without_code",
        "JobError",
        web_error,
    )?;
    let mut web_error = value_of(&graph.job_error())?;
    web_error["domain"] = json!("video_link");
    web_error["domain_code"] = json!("WEB_QUERY_NOT_DURABLE");
    fixtures.invalid(
        "invalid.job_error.domain_code_mismatch",
        "JobError",
        web_error,
    )?;

    let mut invalid_event = value_of(&graph.job_event())?;
    invalid_event["event"] = json!("job.done");
    fixtures.invalid("invalid.job_event.unknown_event", "JobEvent", invalid_event)?;

    // Settings.
    fixtures.valid("settings", "Settings", value_of(&Settings::default())?)?;
    fixtures.valid("speech_bar", "SpeechBar", value_of(&SpeechBar::default())?)?;
    fixtures.valid(
        "portable_settings",
        "PortableSettings",
        value_of(&PortableSettings {
            ui_language: graph.lang("zh-Hans"),
            source_lang: graph.lang("auto"),
            target_lang: graph.lang("zh-Hans"),
            quality: Quality::Standard,
            bilingual: false,
            theme: Theme::Quiet,
        })?,
    )?;
    fixtures.valid(
        "settings_export_file",
        "SettingsExportFile",
        value_of(&SettingsExportFile {
            schema_version: 1,
            kind: ExportKindSettings::Settings,
            exported_at: graph.time(&graph.now()),
            data: PortableSettings {
                ui_language: graph.lang("zh-Hans"),
                source_lang: graph.lang("auto"),
                target_lang: graph.lang("zh-Hans"),
                quality: Quality::Standard,
                bilingual: false,
                theme: Theme::Quiet,
            },
        })?,
    )?;

    let mut invalid_settings = value_of(&Settings::default())?;
    invalid_settings["appearance_mode"] = json!("dark");
    fixtures.invalid(
        "invalid.settings.second_config_source",
        "Settings",
        invalid_settings,
    )?;
    let mut invalid_settings = value_of(&Settings::default())?;
    invalid_settings["desktop"]["speech_bar"]["width_px"] = json!(200);
    fixtures.invalid(
        "invalid.settings.speech_bar_width",
        "Settings",
        invalid_settings,
    )?;
    let mut invalid_settings = value_of(&Settings::default())?;
    invalid_settings["desktop"]["speech_bar"]["opacity"] = json!(20);
    fixtures.invalid(
        "invalid.settings.speech_bar_opacity",
        "Settings",
        invalid_settings,
    )?;
    let mut invalid_settings = value_of(&Settings::default())?;
    invalid_settings["theme"] = json!("dark");
    fixtures.invalid("invalid.settings.unknown_theme", "Settings", invalid_settings)?;
    let mut permission_settings = value_of(&Settings::default())?;
    permission_settings["desktop"]["screen_recording_authorized"] = json!(true);
    fixtures.invalid(
        "invalid.settings.permanent_permission",
        "Settings",
        permission_settings,
    )?;
    let mut missing_device = value_of(&Settings::default())?;
    if let Some(desktop) = missing_device["desktop"].as_object_mut() {
        desktop.remove("audio_device_id");
    }
    fixtures.invalid(
        "invalid.settings.missing_nullable_device",
        "Settings",
        missing_device,
    )?;
    for (name, accelerator) in [("plus", "+"), ("leading_plus", "+x"), ("trailing_plus", "x+"), ("consecutive_plus", "x++y"), ("trailing_newline", "x\n")] {
        let mut invalid_shortcut = value_of(&Settings::default())?;
        invalid_shortcut["desktop"]["shortcuts"]["launcher"] = json!(accelerator);
        fixtures.invalid(
            &format!("invalid.settings.accelerator.{name}"),
            "Settings",
            invalid_shortcut,
        )?;
    }
    let mut single_key = value_of(&Settings::default())?;
    single_key["desktop"]["shortcuts"]["launcher"] = json!("x");
    fixtures.valid("settings.single_key_accelerator", "Settings", single_key)?;
    let mut empty_link = value_of(&graph.text_block())?;
    empty_link["structure"]["links"] = json!([{
        "range": {"start": 0, "end": 1}, "href": ""
    }]);
    fixtures.invalid("invalid.text_block.empty_link", "TextBlock", empty_link)?;
    let mut invalid_bar = value_of(&SpeechBar::default())?;
    invalid_bar["font_scale"] = json!(2.0);
    fixtures.invalid(
        "invalid.speech_bar.font_scale",
        "SpeechBar",
        invalid_bar,
    )?;
    let mut invalid_bar = value_of(&SpeechBar::default())?;
    invalid_bar["text_color"] = json!("purple");
    fixtures.invalid("invalid.speech_bar.text_color", "SpeechBar", invalid_bar)?;

    // Export.
    fixtures.valid(
        "document_export",
        "DocumentExport",
        value_of(&graph.document_export())?,
    )?;
    fixtures.valid(
        "document_export_item",
        "DocumentExportItem",
        value_of(&graph.document_export_item())?,
    )?;
    let mut invalid_export = value_of(&graph.document_export())?;
    invalid_export["items"][0]["ordinal"] = json!(-1);
    fixtures.invalid(
        "invalid.document_export.negative_ordinal",
        "DocumentExport",
        invalid_export,
    )?;

    // Boundary projections.
    fixtures.valid("api_error", "ApiError", value_of(&graph.api_error())?)?;
    fixtures.valid(
        "input_ref.asset",
        "InputRef",
        value_of(&graph.input_ref())?,
    )?;
    fixtures.invalid(
        "invalid.input_ref.unknown_type",
        "InputRef",
        json!({"type": "file", "asset_id": graph.id(1)}),
    )?;

    // Unit payloads.
    fixtures.valid("unit_request", "UnitRequest", value_of(&graph.unit_request())?)?;
    fixtures.valid("unit_spec", "UnitSpec", value_of(&graph.unit_spec())?)?;
    fixtures.valid("unit_payload", "UnitPayload", value_of(&graph.unit_payload())?)?;
    fixtures.valid("translate_unit", "TranslateUnit", value_of(&graph.translate_unit())?)?;
    fixtures.valid(
        "translate_output",
        "TranslateOutput",
        value_of(&graph.translate_output())?,
    )?;
    fixtures.valid("segment_unit", "SegmentUnit", value_of(&graph.segment_unit())?)?;
    fixtures.valid(
        "segment_candidate",
        "SegmentCandidate",
        value_of(&graph.segment_candidate())?,
    )?;
    fixtures.valid("segment_output", "SegmentOutput", value_of(&graph.segment_output())?)?;
    fixtures.valid("unit_request.segment", "UnitRequest", value_of(&graph.segment_request())?)?;
    fixtures.valid("unit_spec.segment", "UnitSpec", value_of(&graph.segment_spec())?)?;
    fixtures.valid("unit_result.segment", "UnitResult", value_of(&graph.segment_result())?)?;
    fixtures.valid(
        "unit_exchange.segment",
        "UnitExchange",
        value_of(&graph.segment_exchange())?,
    )?;
    fixtures.valid("unit_result", "UnitResult", value_of(&graph.unit_result())?)?;
    fixtures.valid("unit_exchange", "UnitExchange", value_of(&graph.unit_exchange())?)?;
    let mut foreign = value_of(&graph.unit_exchange())?;
    foreign["result"]["result"]["segments"][0]["segment_id"] = json!(graph.id(99));
    fixtures.invalid("invalid.unit_exchange.foreign_id", "UnitExchange", foreign)?;
    let mut missing = value_of(&graph.unit_exchange())?;
    missing["result"]["result"]["segments"] = json!([]);
    fixtures.invalid("invalid.unit_exchange.missing_id", "UnitExchange", missing)?;
    let mut duplicate = value_of(&graph.unit_exchange())?;
    let first = duplicate["result"]["result"]["segments"][0].clone();
    duplicate["result"]["result"]["segments"].as_array_mut().ok_or("segments")?.push(first);
    fixtures.invalid("invalid.unit_exchange.duplicate_id", "UnitExchange", duplicate)?;
    let mut generation = value_of(&graph.unit_exchange())?;
    generation["result"]["generation"] = json!(2);
    fixtures.invalid("invalid.unit_exchange.generation", "UnitExchange", generation)?;
    let mut position = value_of(&Settings::default())?;
    position["desktop"]["floating_ball"]["x"] = json!(0.2);
    fixtures.invalid("invalid.settings.unpaired_position", "Settings", position)?;

    let mut wrong_type = value_of(&graph.unit_request())?;
    wrong_type["type"] = json!("unit_result");
    fixtures.invalid(
        "invalid.unit_request.wrong_type",
        "UnitRequest",
        wrong_type,
    )?;
    let mut nested_payload = value_of(&graph.unit_request())?;
    nested_payload["payload"]["segments"][0]["text"] = json!("not part of a request");
    fixtures.invalid(
        "invalid.unit_request.payload_unknown_field",
        "UnitRequest",
        nested_payload,
    )?;
    let mut spec_field = value_of(&graph.unit_spec())?;
    spec_field["temperature"] = json!(0.2);
    fixtures.invalid("invalid.unit_spec.unknown_field", "UnitSpec", spec_field)?;
    let mut empty_output = value_of(&graph.translate_output())?;
    empty_output["segments"] = json!([]);
    fixtures.invalid(
        "invalid.translate_output.empty",
        "TranslateOutput",
        empty_output,
    )?;

    let mut segment_field = value_of(&graph.segment_unit())?;
    segment_field["text"] = json!("not part of a segment request");
    fixtures.invalid(
        "invalid.segment_unit.unknown_field",
        "SegmentUnit",
        segment_field,
    )?;
    let mut empty_segment = value_of(&graph.segment_unit())?;
    empty_segment["source_text"] = json!("");
    fixtures.invalid(
        "invalid.segment_unit.empty_text",
        "SegmentUnit",
        empty_segment,
    )?;
    let mut candidate_field = value_of(&graph.segment_candidate())?;
    candidate_field["segment_id"] = json!(graph.id(2));
    fixtures.invalid(
        "invalid.segment_candidate.segment_id",
        "SegmentCandidate",
        candidate_field,
    )?;
    let mut empty_candidates = value_of(&graph.segment_output())?;
    empty_candidates["segments"] = json!([]);
    fixtures.invalid(
        "invalid.segment_output.empty",
        "SegmentOutput",
        empty_candidates,
    )?;
    let mut duplicate_locator = value_of(&graph.segment_output())?;
    let locator = duplicate_locator["segments"][0]["origin_locator"].clone();
    duplicate_locator["segments"][1]["origin_locator"] = locator;
    fixtures.invalid(
        "invalid.segment_output.duplicate_locator",
        "SegmentOutput",
        duplicate_locator,
    )?;
    let mut overlap = value_of(&graph.segment_output())?;
    overlap["segments"][1]["source_start"] = json!(7);
    fixtures.invalid("invalid.segment_output.overlap", "SegmentOutput", overlap)?;
    let mut bad_range = value_of(&graph.segment_output())?;
    bad_range["segments"][1]["source_start"] = json!(10);
    bad_range["segments"][1]["source_end"] = json!(10);
    fixtures.invalid(
        "invalid.segment_output.bad_range",
        "SegmentOutput",
        bad_range,
    )?;
    let mut translate_payload = value_of(&graph.segment_request())?;
    translate_payload["payload"] = value_of(&graph.translate_unit())?;
    fixtures.invalid(
        "invalid.unit_request.segment_translate_payload",
        "UnitRequest",
        translate_payload,
    )?;
    let mut translate_output = value_of(&graph.segment_result())?;
    translate_output["result"] = value_of(&graph.translate_output())?;
    fixtures.invalid(
        "invalid.unit_result.segment_translate_output",
        "UnitResult",
        translate_output,
    )?;
    let mut out_of_bounds = value_of(&graph.segment_exchange())?;
    out_of_bounds["result"]["result"]["segments"][1]["source_end"] = json!(18);
    fixtures.invalid(
        "invalid.unit_exchange.segment_out_of_bounds",
        "UnitExchange",
        out_of_bounds,
    )?;
    let mut exchange_duplicate = value_of(&graph.segment_exchange())?;
    let locator = exchange_duplicate["result"]["result"]["segments"][0]["origin_locator"].clone();
    exchange_duplicate["result"]["result"]["segments"][1]["origin_locator"] = locator;
    fixtures.invalid(
        "invalid.unit_exchange.segment_duplicate_locator",
        "UnitExchange",
        exchange_duplicate,
    )?;
    let mut stage_mismatch = value_of(&graph.segment_exchange())?;
    stage_mismatch["request"]["stage"] = json!("translate");
    fixtures.invalid(
        "invalid.unit_exchange.segment_stage_mismatch",
        "UnitExchange",
        stage_mismatch,
    )?;

    // Engine envelopes.
    fixtures.valid(
        "engine_run_request",
        "EngineRunRequest",
        value_of(&graph.engine_run_request())?,
    )?;
    fixtures.valid(
        "engine_request",
        "EngineRequest",
        value_of(&EngineRequest::Run(graph.engine_run_request()))?,
    )?;
    fixtures.valid(
        "engine_response",
        "EngineResponse",
        value_of(&graph.engine_response())?,
    )?;
    let mut unit_response = graph.engine_response();
    unit_response.result = EngineResult::Unit(graph.unit_result());
    unit_response.request_id = graph.unit_result().request_id;
    fixtures.valid("engine_response.unit_result", "EngineResponse", value_of(&unit_response)?)?;
    let mut segment_response = graph.engine_response();
    segment_response.result = EngineResult::Unit(graph.segment_result());
    segment_response.request_id = graph.segment_result().request_id;
    fixtures.valid(
        "engine_response.segment_result",
        "EngineResponse",
        value_of(&segment_response)?,
    )?;
    fixtures.valid(
        "engine_error_frame",
        "EngineErrorFrame",
        value_of(&graph.engine_error_frame())?,
    )?;
    fixtures.valid("engine_event", "EngineEvent", value_of(&graph.engine_event())?)?;

    let mut extra_param = value_of(&graph.engine_run_request())?;
    extra_param["params"]["temperature"] = json!(0.2);
    fixtures.invalid(
        "invalid.engine_run.unknown_param",
        "EngineRunRequest",
        extra_param,
    )?;
    let mut unknown_method = value_of(&EngineRequest::Run(graph.engine_run_request()))?;
    unknown_method["method"] = json!("engine.pause");
    fixtures.invalid(
        "invalid.engine_request.unknown_method",
        "EngineRequest",
        unknown_method,
    )?;
    let mut wrong_version = value_of(&graph.engine_run_request())?;
    wrong_version["v"] = json!(2);
    fixtures.invalid(
        "invalid.engine_run.wrong_version",
        "EngineRunRequest",
        wrong_version,
    )?;

    fixtures.valid("stage_trace.failure_cleanup", "StageTrace",
        json!({"pipeline":"subtitle","stages":["ingest","cleanup"]}))?;
    fixtures.invalid("invalid.stage_trace.no_cleanup", "StageTrace",
        json!({"pipeline":"subtitle","stages":["ingest"]}))?;
    let mut duplicate_unit = value_of(&graph.translate_unit())?;
    let first = duplicate_unit["segments"][0].clone();
    duplicate_unit["segments"].as_array_mut().ok_or("segments")?.push(first);
    fixtures.invalid("invalid.translate_unit.duplicate", "TranslateUnit", duplicate_unit.clone())?;
    fixtures.invalid("invalid.unit_payload.duplicate", "UnitPayload", duplicate_unit)?;
    let mut empty_request = value_of(&graph.unit_request())?;
    empty_request["payload"] = json!({});
    fixtures.invalid("invalid.unit_request.empty_translate", "UnitRequest", empty_request)?;
    let mut empty_spec = value_of(&graph.unit_spec())?;
    empty_spec["payload"] = json!({});
    fixtures.invalid("invalid.unit_spec.empty_translate", "UnitSpec", empty_spec)?;
    let mut empty_result = value_of(&graph.unit_result())?;
    empty_result["result"] = json!({});
    fixtures.invalid("invalid.unit_result.empty_translate", "UnitResult", empty_result)?;
    let mut wrong_response = value_of(&unit_response)?;
    wrong_response["request_id"] = json!(graph.id(99));
    fixtures.invalid("invalid.engine_response.request_id", "EngineResponse", wrong_response)?;
    let mut malformed = value_of(&graph.unit_exchange())?;
    malformed["result"]["result"]["segments"][0]["segment_id"] = json!([]);
    fixtures.invalid("invalid.unit_exchange.non_string_id", "UnitExchange", malformed)?;
    let mut deleted_profile = value_of(&graph.translation())?;
    deleted_profile["provider_profile_id"] = Value::Null;
    fixtures.valid("translation.deleted_profile_snapshot", "Translation", deleted_profile)?;
    let mut windows_path = value_of(&graph.asset())?;
    windows_path["relative_path"] = json!("C:/Users/test/private.png");
    fixtures.invalid("invalid.asset.drive_path", "Asset", windows_path)?;
    let mut und_target = value_of(&Settings::default())?;
    und_target["target_lang"] = json!("und");
    fixtures.invalid("invalid.settings.unknown_target", "Settings", und_target)?;

    let mut label_cap = value_of(&graph.job_error())?;
    label_cap["message_key"] = json!("界".repeat(342));
    fixtures.invalid("invalid.job_error.utf8_budget", "JobError", label_cap)?;
    fixtures.invalid("invalid.lang.byte_budget", "Lang", json!(format!("en-{}", ["abcdefgh"; 5].join("-"))))?;
    let mut path_cap = value_of(&graph.asset())?;
    path_cap["relative_path"] = json!("a".repeat(1025));
    fixtures.invalid("invalid.asset.path_budget", "Asset", path_cap)?;
    let mut accelerator = value_of(&Settings::default())?;
    accelerator["desktop"]["shortcuts"]["launcher"] = json!("⌘".repeat(64));
    fixtures.invalid("invalid.settings.accelerator_bytes", "Settings", accelerator)?;
    let mut terminal = value_of(&graph.job())?;
    terminal["state"] = json!("succeeded");
    terminal["terminal_outcome"] = json!("succeeded");
    terminal["stage"] = json!("translate");
    terminal["finished_at"] = Value::Null;
    fixtures.invalid("invalid.job.terminal_before_cleanup", "Job", terminal)?;
    let mut language = value_of(&Settings::default())?;
    language["ui_language"] = json!("und");
    fixtures.invalid("invalid.settings.unknown_ui_language", "Settings", language)?;

    fixtures.finish()
}

// ---------------------------------------------------------------------------
// Sample graph
// ---------------------------------------------------------------------------

struct Sample {
    point: Point,
    polygon: Polygon,
    range: Range,
    container: ContainerPath,
    bbox: BBox,
}

impl Sample {
    fn new() -> Self {
        Self {
            point: Point::new(0.1, 0.2).expect("point"),
            polygon: Polygon::new(vec![
                Point::new(0.1, 0.1).expect("point"),
                Point::new(0.9, 0.1).expect("point"),
                Point::new(0.5, 0.9).expect("point"),
            ])
            .expect("polygon"),
            range: Range::new(0, 5).expect("range"),
            container: ContainerPath::new(vec![0, 0, 0]).expect("path"),
            bbox: BBox::new(0.1, 0.1, 0.9, 0.9).expect("bbox"),
        }
    }

    fn id(&self, n: u32) -> String {
        format!("019ba100-0000-7000-8000-{n:012}")
    }

    fn now(&self) -> String {
        "2026-12-04T00:00:00.000Z".to_string()
    }

    fn later(&self) -> String {
        "2026-12-04T00:00:01.000Z".to_string()
    }

    fn digest(&self, c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    fn lang(&self, tag: &str) -> Lang {
        Lang::try_from(tag).expect("lang")
    }

    fn label(&self, text: &str) -> Label {
        Label::try_from(text).expect("label")
    }

    fn time(&self, text: &str) -> Time {
        Time::try_from(text).expect("time")
    }

    fn hash(&self, c: char) -> Digest {
        Digest::of_hex(&c.to_string().repeat(64)).expect("digest")
    }

    fn ids(&self, n: u32) -> Id {
        Id::try_from(self.id(n)).expect("id")
    }

    fn source_ref(&self) -> SourceRef {
        SourceRef::Asset(AssetSourceRef {
            kind: SourceAssetTag::Asset,
            asset_id: self.ids(9),
        })
    }

    fn flags(&self) -> DocumentFlags {
        DocumentFlags {
            keyword_blocked: false,
            blocked_count: 0,
            keyword_rules_version: self.label("1"),
        }
    }

    fn segment_flags(&self) -> SegmentFlags {
        SegmentFlags {
            keyword_blocked: false,
            matched_rule_ids: Vec::new(),
            keyword_rules_version: self.label("1"),
            needs_review: false,
        }
    }

    fn metadata(&self) -> DocumentMetadata {
        DocumentMetadata {
            author: None,
            published_at: None,
            site_name: Some(self.label("Example")),
            description: None,
            page_count: Some(1),
            reading_direction: ReadingDirection::Ltr,
            extractor_version: self.label("v1"),
            pipeline_schema_version: 1,
        }
    }

    fn document(&self) -> Document {
        Document {
            id: self.ids(1),
            kind: DocumentKind::Pdf,
            title: self.label("样本"),
            source_lang: self.lang("ja"),
            target_lang: self.lang("zh-Hans"),
            source_ref: self.source_ref(),
            source_fingerprint: self.hash('f'),
            revision: 1,
            flags: self.flags(),
            metadata: self.metadata(),
            created_at: self.time(&self.now()),
            updated_at: self.time(&self.later()),
        }
    }

    fn document_summary(&self) -> DocumentSummary {
        DocumentSummary {
            id: self.ids(1),
            kind: DocumentKind::Pdf,
            title: self.label("样本"),
            source_lang: self.lang("ja"),
            target_lang: self.lang("zh-Hans"),
            revision: 1,
            segment_count: 10,
            translated_count: 5,
            stale_count: 0,
            flags: self.flags(),
            updated_at: self.time(&self.later()),
        }
    }

    fn segment(&self) -> Segment {
        Segment {
            id: self.ids(2),
            document_id: self.ids(1),
            ordinal: 0,
            kind: SegmentKind::Sentence,
            source_text: "今日は晴れです。".to_string(),
            source_lang: self.lang("ja"),
            source_revision: 1,
            origin_key: self.label("v1:pdf:page:0:paragraph:0:sentence:0"),
            translatable: true,
            flags: self.segment_flags(),
            created_at: self.time(&self.now()),
            updated_at: self.time(&self.later()),
        }
    }

    fn text_ref(&self) -> TextRef {
        TextRef {
            entity_kind: TextEntityKind::Segment,
            entity_id: self.ids(2),
            field: self.label("source_text"),
            version: 1,
            total_scalars: 9,
        }
    }

    fn selected_translation(&self) -> SelectedTranslationSummary {
        SelectedTranslationSummary {
            id: self.ids(7),
            target_lang: self.lang("zh-Hans"),
            version: 1,
            text: Some("今天天气晴朗。".to_string()),
            text_ref: None,
            quality: Quality::Standard,
            origin: TranslationOrigin::Model,
            input_fingerprint: self.hash('1'),
            execution_fingerprint: self.hash('2'),
        }
    }

    fn segment_summary(&self) -> SegmentSummary {
        SegmentSummary {
            id: self.ids(2),
            ordinal: 0,
            kind: SegmentKind::Sentence,
            source_text: Some("今日は晴れです。".to_string()),
            source_text_ref: None,
            source_lang: self.lang("ja"),
            source_revision: 1,
            translatable: true,
            flags: self.segment_flags(),
            block_count: 1,
            start_ms: None,
            end_ms: None,
            selected_translation: Some(self.selected_translation()),
            stale_reasons: Vec::new(),
        }
    }

    fn text_block(&self) -> TextBlock {
        TextBlock {
            id: self.ids(8),
            segment_id: self.ids(2),
            asset_id: Some(self.ids(9)),
            page_index: Some(0),
            ordinal: 0,
            container_path: self.container.clone(),
            source_start: 0,
            source_end: 9,
            bbox: Some(self.bbox),
            polygon: Some(self.polygon.clone()),
            writing_mode: WritingMode::HorizontalLtr,
            order_source: OrderSource::Extractor,
            confidence: Some(0.98),
            style: TextBlockStyle {
                font_family: None,
                font_size_norm: Some(0.05),
                foreground: Some("#000000".to_string()),
                background: None,
                stroke_color: None,
                stroke_width_norm: None,
                rotation_deg: 0.0,
                align: TextAlign::Start,
                bubble_polygon: None,
                mask_asset_id: None,
            },
            structure: TextBlockStructure {
                block_type: BlockType::Text,
                heading_level: None,
                list_ordered: None,
                list_index: None,
                row: None,
                column: None,
                language: Some(self.label("ja")),
                links: Vec::new(),
                alt: None,
                title: None,
            },
        }
    }

    fn translation(&self) -> Translation {
        Translation {
            id: self.ids(7),
            segment_id: self.ids(2),
            target_lang: self.lang("zh-Hans"),
            version: 1,
            text: "今天天气晴朗。".to_string(),
            origin: TranslationOrigin::Model,
            quality: Quality::Standard,
            provider_profile_id: None,
            provider_profile_revision: None,
            job_id: Some(self.ids(3)),
            source_revision: 1,
            input_fingerprint: self.hash('1'),
            execution_fingerprint: self.hash('2'),
            glossary_fingerprint: self.hash('3'),
            context: TranslationContext {
                mode: ContextMode::SentenceWindow,
                segment_ids: vec![self.ids(2)],
                source_revisions: vec![1],
                context_hash: self.hash('4'),
                prompt_template_version: self.label("v1"),
            },
            provenance: TranslationProvenance {
                model_label: self.label("qwen3-8b"),
                model_sha256: Some(self.hash('5')),
                runtime_version: Some(self.label("metal")),
                model_files: vec![ModelProvenanceFile {
                    path: "models/qwen3-8b/Qwen3-8B-Q4_K_M.gguf".to_string(),
                    sha256: self.hash('6'),
                }],
                template_hash: Some(self.hash('7')),
                requested_execution_fingerprint: self.hash('8'),
                parameters: TranslationParameters {
                    temperature: 0.2,
                    top_p: Some(0.9),
                    top_k: Some(40),
                    thinking: false,
                    effort: EffortLevel::None,
                },
                usage: TranslationUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(12),
                },
                provider_kind: ProvenanceKind::Local,
                source_text_hash: self.hash('9'),
            },
            qa: TranslationQa {
                back_translation: None,
                flags: Vec::new(),
                reviewed: false,
            },
            is_selected: true,
            created_at: self.time(&self.now()),
        }
    }

    fn cue(&self) -> SubtitleCue {
        SubtitleCue {
            id: self.ids(10),
            document_id: self.ids(1),
            track_key: self.label("target:zh-Hans:1"),
            role: SubtitleRole::Target,
            source: Some(SubtitleSource::Srt),
            ordinal: 0,
            start_ms: 0,
            end_ms: 1800,
            lines: vec!["今天天气晴朗。".to_string()],
            speaker: None,
            alignment: SubtitleAlignment::Source,
            fingerprint: self.hash('a'),
            settings: SubtitleCueSettings {
                language: self.lang("zh-Hans"),
                bilingual: false,
                cps_limit: 17.0,
                max_line_chars: 42,
                min_duration_ms: 700,
                max_duration_ms: 7000,
                gap_ms: 80,
                qa_flags: Vec::new(),
            },
        }
    }

    fn cue_segment(&self) -> SubtitleCueSegment {
        SubtitleCueSegment {
            cue_id: self.ids(10),
            segment_id: self.ids(2),
            ordinal: 0,
            translation_id: Some(self.ids(7)),
            source_start: 0,
            source_end: 9,
            target_start: Some(0),
            target_end: Some(8),
        }
    }

    fn asset(&self) -> Asset {
        Asset {
            id: self.ids(9),
            document_id: Some(self.ids(1)),
            job_id: Some(self.ids(3)),
            parent_asset_id: None,
            kind: AssetKind::Page,
            retention: Retention::Persistent,
            relative_path: format!("assets/{}/page-0.png", self.id(9)),
            sha256: Some(self.hash('b')),
            mime_type: "image/png".to_string(),
            byte_size: 1024,
            page_index: Some(0),
            width_px: Some(1000),
            height_px: Some(1400),
            duration_ms: None,
            metadata: AssetMetadata {
                coordinate_space: Some(CoordinateSpace {
                    unit: CoordinateUnit::Pixel,
                    width: 1000.0,
                    height: 1400.0,
                    crop_box: [0.0, 0.0, 1000.0, 1400.0],
                    rotation_deg: RotationDeg::try_from(0).expect("rotation"),
                    source_to_upright: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                }),
                derivation: None,
                translation_ids: Vec::new(),
                model: None,
            },
            created_at: self.time(&self.now()),
        }
    }

    fn defaults(&self) -> ProviderDefaults {
        ProviderDefaults {
            temperature: 0.2,
            max_tokens: 4096,
            thinking: false,
            effort: EffortLevel::None,
            response_format: ResponseFormat::None,
        }
    }

    fn provider(&self) -> ProviderProfile {
        ProviderProfile {
            id: self.ids(11),
            name: self.label("OpenAI"),
            kind: ProviderKind::Cloud,
            revision: 1,
            enabled: true,
            protocol: Protocol::OpenaiChat,
            base_url: Some("https://api.example.com/v1".to_string()),
            api_key_ref: Some("keychain:transly/openai".to_string()),
            auth_style: AuthStyle::Bearer,
            model_ref: None,
            models: ProviderModels {
                translate: Some(self.label("gpt")),
                structured: None,
                fast: None,
                vision: None,
            },
            capabilities: ProviderCapabilities {
                stream: true,
                json_object: true,
                json_schema: true,
                thinking_toggle: false,
                effort_levels: vec![EffortLevel::None, EffortLevel::Low],
                vision: false,
                max_context: Some(128000),
            },
            pricing: ProviderPricing {
                input: Some(1.0),
                output: Some(2.0),
                cache_read: None,
                currency: self.label("USD"),
            },
            limits: ProviderLimits {
                rpm: Some(60),
                tpm: None,
                concurrency: Some(2),
                rpd: None,
            },
            defaults: self.defaults(),
            transport: ProviderTransport {
                timeout_ms: 60000,
                max_retries: 2,
                proxy_ref: None,
            },
            headers: ProviderHeaders {
                http_referer: None,
                x_title: None,
                subscription_region: None,
            },
            runtime: None,
            created_at: self.time(&self.now()),
            updated_at: self.time(&self.later()),
        }
    }

    fn term(&self) -> GlossaryTerm {
        GlossaryTerm {
            id: self.ids(12),
            source_lang: self.lang("ja"),
            target_lang: self.lang("zh-Hans"),
            source: "猫".to_string(),
            target: "猫".to_string(),
            match_mode: MatchMode::Exact,
            case_sensitive: false,
            note: String::new(),
            enabled: true,
            revision: 1,
            updated_at: self.time(&self.now()),
        }
    }

    fn history(&self) -> HistoryEntry {
        HistoryEntry {
            id: self.ids(13),
            document_id: Some(self.ids(1)),
            kind: DocumentKind::Pdf,
            title: self.label("样本"),
            snapshot: HistorySnapshot {
                source_lang: self.lang("ja"),
                target_lang: self.lang("zh-Hans"),
                quality: Quality::Standard,
                items: vec![HistoryItem {
                    ordinal: 0,
                    source: "今日は晴れです。".to_string(),
                    target: Some("今天天气晴朗。".to_string()),
                    start_ms: None,
                    end_ms: None,
                    keyword_blocked: false,
                }],
            },
            snapshot_hash: self.hash('c'),
            saved_at: self.time(&self.now()),
        }
    }

    fn warning(&self) -> Warning {
        Warning {
            code: WarningCode::KeywordBlocked,
            stage: Stage::Translate,
            segment_ids: vec![self.ids(2)],
            asset_ids: Vec::new(),
            message_key: self.label("warning.keyword_blocked"),
        }
    }

    fn progress(&self) -> Progress {
        Progress {
            completed: 1,
            total: Some(2),
            unit: ProgressUnit::Segment,
        }
    }

    fn options(&self) -> JobOptions {
        JobOptions {
            quality: Quality::Standard,
            target_lang: self.lang("zh-Hans"),
            provider_profile_id: None,
            source_lang: None,
            output_format: OutputFormat::Srt,
            bilingual: false,
            polish: false,
            allow_stale_user: false,
            rerun_nonce: None,
            selected_segment_ids: Vec::new(),
            keyword_rules_version: self.label("1"),
            pipeline_schema_version: 1,
        }
    }

    fn job(&self) -> Job {
        Job {
            id: self.ids(3),
            document_id: Some(self.ids(1)),
            pipeline: Pipeline::Subtitle,
            state: JobState::Running,
            stage: Stage::Translate,
            attempt: 1,
            generation: 1,
            client_request_id: self.ids(4),
            idempotency_key: self.hash('d'),
            input_fingerprint: self.hash('1'),
            options_fingerprint: self.hash('2'),
            provider_profile_id: None,
            provider_profile_revision: None,
            execution_fingerprint: self.hash('3'),
            execution: JobExecution {
                requested_fingerprint: self.hash('3'),
                attempts: vec![JobAttempt {
                    attempt: 1,
                    generation: 1,
                    effective_fingerprint: self.hash('3'),
                    model_asset_id: None,
                    model_manifest_hash: None,
                    model_file_hashes: Vec::new(),
                    parameters: JobAttemptParameters {
                        runtime: None,
                        defaults: self.defaults(),
                        quality: Quality::Standard,
                    },
                    reason: AttemptReason::Initial,
                    committed_any: false,
                }],
            },
            options: self.options(),
            checkpoint: JobCheckpoint {
                version: 1,
                stage: Stage::Translate,
                input_fingerprint: self.hash('1'),
                options_fingerprint: self.hash('2'),
                document_revision: Some(1),
                committed_units: Vec::new(),
                asr: None,
                volatile_input_required: false,
            },
            progress: self.progress(),
            warnings: Vec::new(),
            error: None,
            cancel_requested: false,
            terminal_outcome: None,
            event_seq: 3,
            created_at: self.time(&self.now()),
            updated_at: self.time(&self.later()),
            finished_at: None,
        }
    }

    fn job_error(&self) -> JobError {
        JobError {
            code: ErrorCode::LocalInferenceFailed,
            domain: None,
            domain_code: None,
            stage: Stage::Translate,
            retryable: true,
            message_key: self.label("error.local_inference_failed"),
            details: JobErrorDetails {
                segment_id: Some(self.ids(2)),
                asset_id: None,
                component: None,
                model_download: None,
                model_install_error: None,
            },
        }
    }

    fn job_summary(&self) -> JobSummary {
        JobSummary {
            id: self.ids(3),
            document_id: Some(self.ids(1)),
            provider_profile_id: Some(self.ids(4)),
            pipeline: Pipeline::Subtitle,
            state: JobState::Running,
            stage: Stage::Translate,
            attempt: 1,
            generation: 1,
            progress: self.progress(),
            warnings_count: 0,
            error: None,
            event_seq: 3,
            created_at: self.time(&self.later()),
            updated_at: self.time(&self.later()),
        }
    }

    fn job_event(&self) -> JobEvent {
        JobEvent {
            schema_version: 1,
            event: JobEventKind::Progress,
            job_id: self.ids(3),
            document_id: Some(self.ids(1)),
            generation: 1,
            event_seq: 4,
            state: JobState::Running,
            stage: Stage::Translate,
            progress: self.progress(),
            warnings: Vec::new(),
            warnings_count: 0,
            error: None,
            updated_at: self.time(&self.later()),
        }
    }

    fn document_export_item(&self) -> DocumentExportItem {
        DocumentExportItem {
            ordinal: 0,
            kind: DocumentKind::Subtitle,
            source_text: "今日は晴れです。".to_string(),
            target_text: Some("今天天气晴朗。".to_string()),
            start_ms: Some(0),
            end_ms: Some(1800),
            source: Some(SubtitleSource::Srt),
            keyword_blocked: false,
            stale: false,
            page: Some(0),
            bbox: Some([0.1, 0.1, 0.9, 0.9]),
        }
    }

    fn document_export(&self) -> DocumentExport {
        DocumentExport {
            schema_version: 1,
            kind: ExportKindDocument::DocumentExport,
            document_id: self.ids(1),
            source_lang: self.lang("ja"),
            target_lang: self.lang("zh-Hans"),
            quality: Quality::Standard,
            title: self.label("样本"),
            reading_direction: ReadingDirection::Ltr,
            items: vec![self.document_export_item()],
        }
    }

    fn api_error(&self) -> ApiError {
        ApiError {
            code: ErrorCode::InvalidArgument,
            message_key: self.label("error.invalid_argument"),
            retryable: false,
            detail: None,
        }
    }

    fn input_ref(&self) -> InputRef {
        InputRef::Asset(InputAssetRef {
            kind: InputAssetTag::Asset,
            asset_id: self.ids(1),
        })
    }

    fn translate_input(&self) -> TranslateInputSegment {
        TranslateInputSegment {
            segment_id: self.ids(2),
            source_text: "今日は晴れです。".to_string(),
            source_lang: self.lang("ja"),
            source_revision: 1,
        }
    }

    fn translate_unit(&self) -> TranslateUnit {
        TranslateUnit {
            segments: vec![self.translate_input()],
        }
    }

    fn translate_output(&self) -> TranslateOutput {
        TranslateOutput {
            segments: vec![TranslateOutputSegment {
                segment_id: self.ids(2),
                text: "今天天气晴朗。".to_string(),
            }],
        }
    }

    fn segment_unit(&self) -> SegmentUnit {
        SegmentUnit {
            source_text: "今日は晴れです。\n今日は晴れです。".to_string(),
            source_lang: self.lang("ja"),
        }
    }

    fn segment_candidate(&self) -> SegmentCandidate {
        SegmentCandidate {
            source_text: "今日は晴れです。".to_string(),
            origin_locator: "capture:selection:0:8".to_string(),
            source_start: 0,
            source_end: 8,
        }
    }

    fn segment_candidate_second(&self) -> SegmentCandidate {
        SegmentCandidate {
            source_text: "今日は晴れです。".to_string(),
            origin_locator: "capture:selection:9:17".to_string(),
            source_start: 9,
            source_end: 17,
        }
    }

    fn segment_output(&self) -> SegmentOutput {
        SegmentOutput {
            segments: vec![self.segment_candidate(), self.segment_candidate_second()],
        }
    }

    fn segment_spec(&self) -> UnitSpec {
        UnitSpec {
            stage: Stage::Segment,
            unit_key: self.hash('d'),
            input_fingerprint: self.hash('1'),
            execution_fingerprint: self.hash('2'),
            payload: UnitPayload::Segment(self.segment_unit()),
        }
    }

    fn segment_request(&self) -> UnitRequest {
        UnitRequest {
            schema_version: 1,
            kind: UnitRequestKind::UnitRequest,
            request_id: self.ids(4),
            job_id: self.ids(3),
            generation: 1,
            unit_key: self.hash('d'),
            stage: Stage::Segment,
            input_fingerprint: self.hash('1'),
            execution_fingerprint: self.hash('2'),
            payload: UnitPayload::Segment(self.segment_unit()),
        }
    }

    fn segment_result(&self) -> UnitResult {
        UnitResult {
            schema_version: 1,
            kind: UnitResultKind::UnitResult,
            request_id: self.ids(4),
            job_id: self.ids(3),
            generation: 1,
            unit_key: self.hash('d'),
            stage: Stage::Segment,
            result: UnitOutput::Segment(self.segment_output()),
        }
    }

    fn segment_exchange(&self) -> UnitExchange {
        UnitExchange {
            request: self.segment_request(),
            result: self.segment_result(),
        }
    }

    fn unit_payload(&self) -> UnitPayload {
        UnitPayload::Translate(self.translate_unit())
    }

    fn unit_spec(&self) -> UnitSpec {
        UnitSpec {
            stage: Stage::Translate,
            unit_key: self.hash('d'),
            input_fingerprint: self.hash('1'),
            execution_fingerprint: self.hash('2'),
            payload: self.unit_payload(),
        }
    }

    fn unit_request(&self) -> UnitRequest {
        UnitRequest {
            schema_version: 1,
            kind: UnitRequestKind::UnitRequest,
            request_id: self.ids(4),
            job_id: self.ids(3),
            generation: 1,
            unit_key: self.hash('d'),
            stage: Stage::Translate,
            input_fingerprint: self.hash('1'),
            execution_fingerprint: self.hash('2'),
            payload: self.unit_payload(),
        }
    }

    fn unit_result(&self) -> UnitResult {
        UnitResult {
            schema_version: 1,
            kind: UnitResultKind::UnitResult,
            request_id: self.ids(4),
            job_id: self.ids(3),
            generation: 1,
            unit_key: self.hash('d'),
            stage: Stage::Translate,
            result: UnitOutput::Translate(self.translate_output()),
        }
    }

    fn unit_exchange(&self) -> UnitExchange {
        UnitExchange {
            request: self.unit_request(),
            result: self.unit_result(),
        }
    }

    fn engine_run_request(&self) -> EngineRunRequest {
        EngineRunRequest {
            version: 1,
            kind: FrameRequest::Request,
            request_id: self.ids(5),
            engine_generation: 3,
            method: MethodRun::EngineRun,
            params: EngineRunParams {
                job_id: self.ids(3),
                generation: 1,
                input_refs: vec![self.input_ref()],
                options: self.options(),
                unit: self.unit_spec(),
            },
        }
    }

    fn engine_response(&self) -> EngineResponse {
        EngineResponse {
            version: 1,
            kind: FrameResponse::Response,
            request_id: self.ids(5),
            engine_generation: 3,
            result: EngineResult::State(EngineStateResult {
                state: EngineState::Ready,
            }),
        }
    }

    fn engine_error_frame(&self) -> EngineErrorFrame {
        EngineErrorFrame {
            version: 1,
            kind: FrameError::Error,
            request_id: self.ids(5),
            engine_generation: 3,
            error: TransportError {
                code: TransportCode::EngineNotReady,
                retryable: true,
                domain_code: None,
                component: None,
            },
        }
    }

    fn engine_event(&self) -> EngineEvent {
        EngineEvent {
            version: 1,
            kind: FrameEvent::Event,
            engine_generation: 3,
            job_id: self.ids(3),
            generation: 1,
            source_seq: 1,
            event: EngineEventProgress::JobProgress,
            payload: EngineProgressPayload {
                stage: Stage::Ocr,
                completed: 2,
                total: Some(8),
            },
        }
    }
}
