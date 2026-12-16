// Fault coverage for a real text Job from `docs/implementation.md` T10.
//
// Every case goes through the product commands and the canonical store. The
// late unit commits are injected through `Database::commit_unit` so the
// transaction itself rejects them; nothing here fabricates success state.

use serde_json::json;
use transly_app::jobs::keyword_rules_version;
use transly_core::{ErrorCode, JobState, OutputFormat};

use super::support_text::{
    check, clear_occupied_directory, document_id_of, export_target, inject_late_unit, lang,
    new_client_request_id, new_id, observation_count, occupy_directory, require_revision_conflict,
    require_succeeded, selected_map, DriverRoot, Host, Launch, TextJobSpec,
};
use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario job-recovery --provider-profile <profile.json> --faults all
           [--engine <packaged-engine> | --python <command>] [--data-root <dir>]

Real persist/reopen, cancelled and old-generation late commits rejected by the
canonical transaction, export-only resume with no inference, and a rejected
undelivered pipeline. The credential comes from TRANSLY_SMOKE_PROVIDER_TOKEN.";

const RECOVERY_TEXT: &str = "回復テストです。\n再起動後も読めます。\n";
const CANCELLED_TEXT: &str = "取消テストです。\n二度目の取消です。\n";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "job-recovery",
        description: "real persist/reopen, cancelled and old-generation late commits, export-only resume, undelivered pipeline rejection",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    if super::support_text::wants_help(arguments) {
        println!("{USAGE}");
        return Ok(());
    }
    let (launch, faults) = parse(arguments)?;
    if !faults {
        println!("job-recovery: faults=none (no cases requested)");
        return Ok(());
    }
    execute(&launch)
}

fn parse(arguments: &[String]) -> Result<(Launch, bool), String> {
    let mut faults: Option<bool> = None;
    let mut launch_arguments = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        if arguments[index] == "--faults" {
            let value = arguments
                .get(index + 1)
                .ok_or_else(|| "--faults needs a value".to_owned())?;
            if faults.is_some() {
                return Err("--faults was given twice".to_owned());
            }
            faults = Some(match value.as_str() {
                "all" => true,
                "none" => false,
                other => return Err(format!("unknown --faults value: {other}")),
            });
            index += 2;
        } else {
            launch_arguments.push(arguments[index].clone());
            index += 1;
        }
    }
    let launch = super::support_text::parse_launch(&launch_arguments)?;
    Ok((launch, faults.unwrap_or(false)))
}

fn execute(launch: &Launch) -> Result<(), String> {
    let root = DriverRoot::from_launch(launch)?;
    let mut host = Host::open(launch, root.path())?;
    let mut jobs = 0usize;
    let mut conflicts = 0usize;

    // --- Real job, persist, restart, read the same translations -----------
    let client = new_client_request_id();
    let spec = recovery_spec(&host, &client, RECOVERY_TEXT);
    let baseline = host.create_text_job(&spec)?;
    jobs += 1;
    let baseline_terminal = host.wait_terminal(&baseline.id)?;
    require_succeeded(&baseline_terminal)?;
    let document_id = document_id_of(&baseline_terminal)?;
    let (revision, segments) = host.list_all_segments(&document_id)?;
    let snapshot = selected_map(&host, &segments)?;
    check(!snapshot.is_empty(), || {
        "the baseline Job produced no selected translation".to_owned()
    })?;

    host.shutdown();
    host = Host::open(launch, root.path())?;
    let (restarted_revision, restarted_segments) = host.list_all_segments(&document_id)?;
    check(restarted_revision == revision, || {
        format!("document revision changed across restart: {revision} -> {restarted_revision}")
    })?;
    check(selected_map(&host, &restarted_segments)? == snapshot, || {
        "a restarted service read different translations".to_owned()
    })?;

    let target_lang = lang(host.target_lang());
    let target_segment = restarted_segments
        .first()
        .ok_or_else(|| "the baseline Job produced no Segment".to_owned())?
        .id
        .clone();

    // --- Failed export, then a resume that only re-exports ----------------
    let export_path = export_target(root.path(), &document_id, restarted_revision)?;
    occupy_directory(&export_path)?;
    let export_job = host.export_document(&document_id, OutputFormat::Json)?;
    jobs += 1;
    let failed_export = host.wait_terminal(&export_job.id)?;
    check(failed_export.summary.state == JobState::Failed, || {
        format!(
            "export with an occupied destination ended {}",
            failed_export.summary.state.as_str()
        )
    })?;
    let export_error = failed_export
        .summary
        .error
        .as_ref()
        .ok_or_else(|| "the failed export carries no Job error".to_owned())?;
    check(export_error.code == ErrorCode::StorageError, || {
        format!(
            "failed export reported {} instead of STORAGE_ERROR",
            export_error.code.as_str()
        )
    })?;
    check(export_error.stage == transly_core::Stage::Export, || {
        format!(
            "failed export reported stage {}",
            export_error.stage.as_str()
        )
    })?;
    let failed_generation = failed_export.summary.generation;
    let export_snapshot = selected_map(&host, &restarted_segments)?;
    let calls_before_resume = observation_count(&host.observations());
    check(calls_before_resume == 0, || {
        format!("an export-only Job made {calls_before_resume} model call(s)")
    })?;

    clear_occupied_directory(&export_path)?;
    let resumed = host.resume_job(&failed_export.summary.id)?;
    check(resumed.generation == failed_generation + 1, || {
        format!(
            "resume left generation at {} instead of {}",
            resumed.generation,
            failed_generation + 1
        )
    })?;
    let resumed_terminal = host.wait_terminal(&resumed.id)?;
    require_succeeded(&resumed_terminal)?;
    let calls_after_resume = observation_count(&host.observations());
    check(calls_after_resume == calls_before_resume, || {
        format!(
            "export resume made {} model call(s)",
            calls_after_resume - calls_before_resume
        )
    })?;
    let (after_export_revision, after_export_segments) =
        host.list_all_segments(&document_id)?;
    check(
        selected_map(&host, &after_export_segments)? == export_snapshot,
        || "the export resume changed translations".to_owned(),
    )?;
    check(export_path.is_file(), || {
        format!("the resumed export did not write {}", export_path.display())
    })?;

    // --- Old generation commit rejected by the real transaction -----------
    let export_job_id = failed_export.summary.id.clone();
    let export_generation = failed_generation;
    host.shutdown();
    let outcome = inject_late_unit(
        root.path(),
        &export_job_id,
        export_generation,
        &document_id,
        after_export_revision,
        &target_segment,
        &target_lang,
    )?;
    require_revision_conflict(outcome, "old-generation late unit")?;
    conflicts += 1;
    host = Host::open(launch, root.path())?;
    let (_, after_old_generation) = host.list_all_segments(&document_id)?;
    check(
        selected_map(&host, &after_old_generation)? == export_snapshot,
        || "the rejected old-generation unit changed translations".to_owned(),
    )?;

    // --- Cancelled Job: real in-flight cancel, then a late commit ----------
    let cancel_client = new_client_request_id();
    let cancel_spec = recovery_spec(&host, &cancel_client, CANCELLED_TEXT);
    let hold = std::env::var_os("TRANSLY_TEST_HOLD_REPLY")
        .map(|path| {
            std::fs::File::create_new(&path)
                .map(|_| tempfile::TempPath::from_path(path))
                .map_err(|error| format!("hold fixture response: {error}"))
        })
        .transpose()?;
    let cancel_job = host.create_text_job(&cancel_spec)?;
    jobs += 1;
    let started = host.wait_model_request(&cancel_job.id)?;
    check(started.stage == transly_core::Stage::Translate, || {
        "the cancelled Job never reached the translate stage".to_owned()
    })?;
    let cancelling = host.cancel_job(&cancel_job.id)?;
    check(matches!(cancelling.state, JobState::Cancelling | JobState::Cancelled), || {
        format!("cancel_job left the Job in {}", cancelling.state.as_str())
    })?;
    drop(hold);
    host.wait_model_request_finished(&cancel_job.id)?;
    let cancelled = host.wait_terminal(&cancel_job.id)?;
    super::support_text::require_cancelled(&cancelled)?;
    let cancelled_document = document_id_of(&cancelled)?;
    let (cancelled_revision, cancelled_segments) =
        host.list_all_segments(&cancelled_document)?;
    check(!cancelled_segments.is_empty(), || {
        "the cancelled Job produced no Segment".to_owned()
    })?;
    check(
        cancelled_segments
            .iter()
            .all(|segment| segment.selected_translation.is_none()),
        || "the cancelled Job persisted a Translation before the late result".to_owned(),
    )?;
    let cancelled_segment = cancelled_segments[0].id.clone();
    let cancelled_job_id = cancelled.summary.id.clone();
    let cancelled_generation = cancelled.summary.generation;

    host.shutdown();
    let outcome = inject_late_unit(
        root.path(),
        &cancelled_job_id,
        cancelled_generation,
        &cancelled_document,
        cancelled_revision,
        &cancelled_segment,
        &target_lang,
    )?;
    require_revision_conflict(outcome, "cancelled late unit")?;
    conflicts += 1;
    host = Host::open(launch, root.path())?;
    let (_, after_cancelled) = host.list_all_segments(&cancelled_document)?;
    check(
        after_cancelled
            .iter()
            .all(|segment| segment.selected_translation.is_none()),
        || "the rejected cancelled unit became visible".to_owned(),
    )?;

    // --- Undelivered pipeline never reports pseudo success ----------------
    let probe_document = new_id();
    let probe_options = json!({
        "quality": transly_core::Quality::Standard.as_str(),
        "target_lang": host.target_lang(),
        "provider_profile_id": host.profile_id().as_str(),
        "output_format": OutputFormat::None.as_str(),
        "bilingual": false,
        "polish": false,
        "allow_stale_user": false,
        "rerun_nonce": null,
        "selected_segment_ids": [],
        "keyword_rules_version": keyword_rules_version().as_str(),
        "pipeline_schema_version": 1,
    });
    let probe = host.expect_error(
        "create_job",
        json!({
            "client_request_id": new_client_request_id(),
            "document_id": null,
            "pipeline": "subtitle",
            "input_ref": {
                "type": "document",
                "document_id": probe_document.as_str(),
            },
            "options": probe_options,
        }),
    )?;
    check(probe.code == ErrorCode::InvalidArgument, || {
        format!(
            "undelivered subtitle pipeline returned {}",
            super::support_text::describe_error(&probe)
        )
    })?;
    check(probe.message_key.as_str() == "pipeline.unsupported", || {
        format!(
            "undelivered pipeline message_key is {}",
            probe.message_key.as_str()
        )
    })?;

    let observations = host.observations();
    println!(
        "job-recovery: ok segments={} translations={} jobs={jobs} release_conflicts={conflicts} model_calls_since_reopen={}",
        restarted_segments.len(),
        snapshot.len(),
        observation_count(&observations)
    );
    host.shutdown();
    Ok(())
}

fn recovery_spec<'a>(host: &'a Host, client: &'a str, text: &'a str) -> TextJobSpec<'a> {
    TextJobSpec {
        client_request_id: client,
        text,
        source_lang: host.source_lang(),
        target_lang: host.target_lang(),
        provider_profile_id: host.profile_id().as_str(),
        output_format: OutputFormat::None,
    }
}
