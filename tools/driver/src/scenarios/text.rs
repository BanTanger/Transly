// Real text Job round trip from `docs/implementation.md` T10.
//
// One real DeepSeek route, one real Python engine over IPC, and the product
// commands themselves: idempotent create, stable Segment ids, translation
// versions, restart, source edit, manual version, reorder, version selection,
// explicit retranslate, keyword screening, and a cancel that lands while the
// provider call is in flight.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use transly_app::jobs::{driver_blocked_sentence, keyword_rules_version};
use transly_core::{
    ErrorCode, Id, JobState, OutputFormat, SegmentSummary, StaleReason, TranslationOrigin,
};

use super::support_text::{
    self, check, contexts_of_blocked, document_id_of, first_duplicate_pair, has_han, has_kana,
    is_all_digits, keyword_warning_segments, lang, new_client_request_id, observed_segment_ids,
    observation_count, require_succeeded, selected_text, DriverRoot, Host, Launch, TextJobSpec,
};
use crate::scenario_registry::ScenarioDescriptor;

const USAGE: &str = "\
usage: transly-driver scenario text-roundtrip --provider-profile <profile.json>
           [--engine <packaged-engine> | --python <command>] [--data-root <dir>]

Real text Job acceptance. The profile is a canonical cloud ProviderProfile with
protocol anthropic-messages; the credential is read from
TRANSLY_SMOKE_PROVIDER_TOKEN and never written to disk, the engine, or a log.
--python defaults to TRANSLY_TEST_PYTHON or python3 and runs engine/entry.py.";

const FIXTURE: &str = "今日は晴れです。\n猫が好きです。\n本を読みます。\n猫が好きです。\n";
const EDITED: &str = "今日は雪です。";
const EDITED_MARKER: &str = "本を読みます";
const MANUAL: &str = "手动译文（测试）。";
const CANCELLED_TEXT: &str = "取消测试です。\nもう一度取消です。\n";

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "text-roundtrip",
        description: "real text Job via the product commands: stable IDs, versions, restart, edit, reorder, retranslate, keyword block, in-flight cancel",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    if support_text::wants_help(arguments) {
        println!("{USAGE}");
        return Ok(());
    }
    let launch = support_text::parse_launch(arguments)?;
    execute(&launch)
}

fn spec<'a>(
    host: &'a Host,
    client_request_id: &'a str,
    text: &'a str,
    output_format: OutputFormat,
) -> TextJobSpec<'a> {
    TextJobSpec {
        client_request_id,
        text,
        source_lang: host.source_lang(),
        target_lang: host.target_lang(),
        provider_profile_id: host.profile_id().as_str(),
        output_format,
    }
}

fn execute(launch: &Launch) -> Result<(), String> {
    let root = DriverRoot::from_launch(launch)?;
    let mut host = Host::open(launch, root.path())?;
    let mut jobs = 0usize;

    // --- Idempotent create, idempotent retry, parameter conflict -----------
    let client = new_client_request_id();
    let first_spec = spec(&host, &client, FIXTURE, OutputFormat::None);
    let first = host.create_text_job(&first_spec)?;
    jobs += 1;
    let main = host.wait_terminal(&first.id)?;
    require_succeeded(&main)?;

    let retried = host.create_text_job(&first_spec)?;
    check(retried.id == first.id, || {
        format!(
            "the same client_request_id created job {} after {}",
            retried.id.as_str(),
            first.id.as_str()
        )
    })?;
    let conflicting_text = format!("{FIXTURE}別の文章です。\n");
    let conflict_spec = spec(&host, &client, &conflicting_text, OutputFormat::None);
    let conflict = host.create_text_job_error(&conflict_spec)?;
    check(conflict.code == ErrorCode::RevisionConflict, || {
        format!(
            "same client_request_id with different parameters returned {}",
            support_text::describe_error(&conflict)
        )
    })?;

    let document_id = document_id_of(&main)?;
    let (mut revision, mut segments) = host.list_all_segments(&document_id)?;
    check(segments.len() >= 4, || {
        format!("fixture produced {} segments, expected at least 4", segments.len())
    })?;

    // --- Real translation content and stable duplicate identity ------------
    assert_translations(&host, &segments)?;
    let (left, right) = first_duplicate_pair(&segments)
        .ok_or_else(|| "fixture did not produce the repeated line as two Segments".to_owned())?;
    let left_translation = left
        .selected_translation
        .as_ref()
        .ok_or_else(|| "first repeated Segment has no translation".to_owned())?;
    let right_translation = right
        .selected_translation
        .as_ref()
        .ok_or_else(|| "second repeated Segment has no translation".to_owned())?;
    check(left_translation.id != right_translation.id, || {
        "the two repeated lines share one selected Translation id".to_owned()
    })?;

    let initial_ids: BTreeSet<Id> = segments.iter().map(|segment| segment.id.clone()).collect();
    let initial_translations = translation_map(&host, &segments)?;

    let diagnostics = host.engine_diagnostics();
    check(diagnostics.protocol_version == transly_runtime::engine::PROTOCOL_VERSION, || {
        format!(
            "engine protocol {} does not match {}",
            diagnostics.protocol_version,
            transly_runtime::engine::PROTOCOL_VERSION
        )
    })?;
    check(diagnostics.pid.is_some(), || {
        "no real engine process is running after the first Job".to_owned()
    })?;
    check(
        main.events.iter().any(|event| event.stage == transly_core::Stage::Segment),
        || "Job events never reported the segment stage".to_owned(),
    )?;

    // --- Restart reads the same translations ------------------------------
    host.shutdown();
    host = Host::open(launch, root.path())?;
    let (restart_revision, restarted_segments) = host.list_all_segments(&document_id)?;
    check(
        translation_map(&host, &restarted_segments)? == initial_translations,
        || "a restarted service read different translations".to_owned(),
    )?;
    check(restart_revision >= revision, || {
        format!("document revision moved backwards: {revision} -> {restart_revision}")
    })?;
    revision = restart_revision;
    segments = restarted_segments;

    // --- Source edit keeps the Segment id and stales the model version -----
    let edited_source = segments
        .iter()
        .find(|segment| {
            segment
                .source_text
                .as_deref()
                .map(|text| text.contains(EDITED_MARKER))
                .unwrap_or(false)
        })
        .ok_or_else(|| format!("fixture Segment containing '{EDITED_MARKER}' is missing"))?
        .clone();
    let old_revision = edited_source.source_revision;
    let edited = host.edit_source(&edited_source.id, EDITED, old_revision)?;
    check(edited.id == edited_source.id, || {
        "edit_source changed the Segment id".to_owned()
    })?;
    check(edited.source_revision == old_revision + 1, || {
        format!(
            "edit_source left source_revision at {} instead of {}",
            edited.source_revision,
            old_revision + 1
        )
    })?;
    check(
        edited.source_text.as_deref() == Some(EDITED),
        || "edit_source did not persist the new source text".to_owned(),
    )?;

    let (after_edit_revision, after_edit) = host.list_all_segments(&document_id)?;
    let edited_now = find(&after_edit, &edited.id)?;
    check(
        edited_now.stale_reasons.contains(&StaleReason::SourceChanged),
        || {
            format!(
                "edited Segment is not source_changed: {:?}",
                edited_now.stale_reasons
            )
        },
    )?;
    let neighbour = neighbour_of(&after_edit, edited_now.ordinal)?;
    check(!neighbour.stale_reasons.is_empty(), || {
        format!(
            "context neighbour {} was not staled after the edit",
            neighbour.ordinal
        )
    })?;

    // --- Manual version is selected and survives a reselect ----------------
    let manual_segment = find(&after_edit, &left.id)?.clone();
    let old_model = manual_segment
        .selected_translation
        .clone()
        .ok_or_else(|| "repeated Segment lost its model translation".to_owned())?;
    let manual = host.submit_manual_translation(
        &manual_segment.id,
        MANUAL,
        manual_segment.source_revision,
    )?;
    check(manual.origin == TranslationOrigin::User, || {
        "submit_manual_translation did not create a user version".to_owned()
    })?;
    check(manual.version > old_model.version, || {
        format!(
            "manual version {} is not newer than model version {}",
            manual.version, old_model.version
        )
    })?;
    let (_, after_manual) = host.list_all_segments(&document_id)?;
    let manual_now = find(&after_manual, &manual_segment.id)?;
    check(
        manual_now
            .selected_translation
            .as_ref()
            .map(|translation| translation.id == manual.id)
            .unwrap_or(false),
        || "the manual version is not selected".to_owned(),
    )?;
    check(selected_text(&host, manual_now)? == MANUAL, || {
        "the selected manual text does not match what was submitted".to_owned()
    })?;

    // --- Reading order is explicit and revision guarded --------------------
    let (reorder_revision, ordered) = host.list_all_segments(&document_id)?;
    let ordered_ids: Vec<Id> = ordered.iter().map(|segment| segment.id.clone()).collect();
    let mut reversed_ids = ordered_ids.clone();
    reversed_ids.reverse();
    let reordered_document = host.reorder_segments(&document_id, &reversed_ids, reorder_revision)?;
    check(reordered_document.revision == reorder_revision + 1, || {
        format!(
            "reorder left document revision at {} instead of {}",
            reordered_document.revision,
            reorder_revision + 1
        )
    })?;
    let (_, after_reorder) = host.list_all_segments(&document_id)?;
    let reordered_ids_now: Vec<Id> = after_reorder
        .iter()
        .map(|segment| segment.id.clone())
        .collect();
    check(reordered_ids_now == reversed_ids, || {
        "list_segments did not return the explicit reading order".to_owned()
    })?;
    let stale_reorder = host.expect_error(
        "reorder_segments",
        json!({
            "document_id": document_id.as_str(),
            "ordered_segment_ids": ordered_ids.iter().map(Id::as_str).collect::<Vec<_>>(),
            "expected_document_revision": reorder_revision,
        }),
    )?;
    check(stale_reorder.code == ErrorCode::RevisionConflict, || {
        format!(
            "reorder with a stale revision returned {}",
            support_text::describe_error(&stale_reorder)
        )
    })?;

    // --- Old versions are retained and selectable --------------------------
    let manual_revision = find(&after_reorder, &manual_segment.id)?.source_revision;
    let reselected = host.select_translation(&manual_segment.id, &old_model.id, manual_revision)?;
    check(
        reselected.id == old_model.id && reselected.version == old_model.version,
        || "select_translation did not restore the older model version".to_owned(),
    )?;
    let manual_again = host.select_translation(&manual_segment.id, &manual.id, manual_revision)?;
    check(
        manual_again.id == manual.id && manual_again.origin == TranslationOrigin::User,
        || "the manual version could not be reselected".to_owned(),
    )?;

    // --- Explicit retranslate preserves IDs and the manual version ---------
    let edits_revision = find(&after_reorder, &edited.id)?.source_revision;
    let edited_old_model = find(&after_reorder, &edited.id)?
        .selected_translation
        .clone()
        .ok_or_else(|| "the edited Segment lost its model translation".to_owned())?;
    let before_retranslate = host.observations().len();
    let retranslate_job = host.retranslate(&document_id)?;
    jobs += 1;
    check(retranslate_job.id != first.id, || {
        "retranslate reused the original Job id".to_owned()
    })?;
    let retranslated = host.wait_terminal(&retranslate_job.id)?;
    require_succeeded(&retranslated)?;
    let observations = host.observations();
    check(observation_count(&observations) > before_retranslate, || {
        "retranslate made no model call".to_owned()
    })?;
    let touched = observed_segment_ids(&observations, before_retranslate);
    check(touched.contains(&edited.id), || {
        "retranslate did not re-infer the stale edited Segment".to_owned()
    })?;
    check(!touched.contains(&manual_segment.id), || {
        "retranslate re-inferred a Segment protected by a manual version".to_owned()
    })?;

    let (_, after_retranslate) = host.list_all_segments(&document_id)?;
    let ids_after: BTreeSet<Id> = after_retranslate
        .iter()
        .map(|segment| segment.id.clone())
        .collect();
    check(ids_after == initial_ids, || {
        "retranslate changed the Segment id set".to_owned()
    })?;
    let manual_after = find(&after_retranslate, &manual_segment.id)?;
    let manual_translation = manual_after
        .selected_translation
        .as_ref()
        .ok_or_else(|| "the manual version disappeared after retranslate".to_owned())?;
    check(
        manual_translation.id == manual.id && manual_translation.version == manual.version,
        || "retranslate replaced the manual version".to_owned(),
    )?;
    check(selected_text(&host, manual_after)? == MANUAL, || {
        "the manual text changed after retranslate".to_owned()
    })?;
    let edited_after = find(&after_retranslate, &edited.id)?;
    let new_model = edited_after
        .selected_translation
        .clone()
        .ok_or_else(|| "retranslate left the edited Segment without a version".to_owned())?;
    check(new_model.id != old_model.id, || {
        "retranslate did not create a new version".to_owned()
    })?;
    check(new_model.version > old_model.version, || {
        format!(
            "retranslate version {} is not newer than {}",
            new_model.version, old_model.version
        )
    })?;

    // --- Restart still exposes both versions -------------------------------
    host.shutdown();
    host = Host::open(launch, root.path())?;
    let (_, restarted_again) = host.list_all_segments(&document_id)?;
    let edited_restart = find(&restarted_again, &edited.id)?;
    check(
        edited_restart
            .selected_translation
            .as_ref()
            .map(|translation| translation.id.clone())
            == Some(new_model.id.clone()),
        || "the restarted service lost the retranslated version".to_owned(),
    )?;
    let old_after_restart =
        host.select_translation(&edited.id, &edited_old_model.id, edits_revision)?;
    check(old_after_restart.id == edited_old_model.id, || {
        "the pre-retranslate version did not survive the restart".to_owned()
    })?;
    let back = host.select_translation(&edited.id, &new_model.id, edits_revision)?;
    check(back.id == new_model.id, || {
        "the retranslated version could not be reselected".to_owned()
    })?;
    let manual_restart = find(&restarted_again, &manual_segment.id)?;
    check(
        manual_restart
            .selected_translation
            .as_ref()
            .map(|translation| translation.id.clone())
            == Some(manual.id.clone()),
        || "the restarted service lost the manual selection".to_owned(),
    )?;

    // --- Keyword screening: real rule, zero calls, redacted context --------
    let blocked_sentence = driver_blocked_sentence();
    check(!blocked_sentence.trim().is_empty(), || {
        "the shipped keyword table produced an empty probe sentence".to_owned()
    })?;
    let keyword_text = format!("今日は晴れです。\n{blocked_sentence}\n本を読みます。\n");
    let keyword_client = new_client_request_id();
    let keyword_spec = spec(&host, &keyword_client, &keyword_text, OutputFormat::None);
    let before_keyword = host.observations().len();
    let keyword_job = host.create_text_job(&keyword_spec)?;
    jobs += 1;
    let keyword_terminal = host.wait_terminal(&keyword_job.id)?;
    require_succeeded(&keyword_terminal)?;
    let keyword_document = document_id_of(&keyword_terminal)?;
    let (_, keyword_segments) = host.list_all_segments(&keyword_document)?;
    let blocked: Vec<&SegmentSummary> = keyword_segments
        .iter()
        .filter(|segment| segment.flags.keyword_blocked)
        .collect();
    check(!blocked.is_empty(), || {
        "the real keyword table did not block its own probe sentence".to_owned()
    })?;
    let blocked_ids: BTreeSet<Id> = blocked.iter().map(|segment| segment.id.clone()).collect();
    for segment in &blocked {
        check(segment.selected_translation.is_none(), || {
            format!("blocked Segment {} has a Translation", segment.id.as_str())
        })?;
        check(!segment.flags.matched_rule_ids.is_empty(), || {
            format!("blocked Segment {} recorded no rule id", segment.id.as_str())
        })?;
    }
    let warnings = host.list_job_warnings(&keyword_terminal.summary.id)?;
    let warned = keyword_warning_segments(&warnings);
    check(blocked_ids.is_subset(&warned), || {
        "the blocked Segments are missing from Job warnings".to_owned()
    })?;
    let keyword_document_summary = host.get_document(&keyword_document)?;
    check(keyword_document_summary.flags.keyword_blocked, || {
        "Document.flags.keyword_blocked is false".to_owned()
    })?;
    check(
        keyword_document_summary.flags.keyword_rules_version == keyword_rules_version(),
        || "Document recorded a different keyword rules version".to_owned(),
    )?;
    check(
        keyword_document_summary.flags.blocked_count as usize >= blocked.len(),
        || "Document blocked_count is lower than the blocked Segment count".to_owned(),
    )?;

    let keyword_observations = host.observations();
    check(keyword_observations.len() > before_keyword, || {
        "the unblocked sentences made no model call".to_owned()
    })?;
    let keyword_touched = observed_segment_ids(&keyword_observations, before_keyword);
    check(blocked_ids.is_disjoint(&keyword_touched), || {
        "a blocked Segment id was sent as a translation target".to_owned()
    })?;
    let mut redacted_slots = 0usize;
    for blocked_id in &blocked_ids {
        let (slots, redacted) = contexts_of_blocked(&keyword_observations, before_keyword, blocked_id);
        check(slots == redacted, || {
            format!(
                "blocked Segment {} appeared in {} context slot(s) but only {} were redacted",
                blocked_id.as_str(),
                slots,
                redacted
            )
        })?;
        redacted_slots += redacted;
    }
    check(redacted_slots > 0, || {
        "no blocked Segment id was recorded as a redacted context slot".to_owned()
    })?;
    let unblocked: Vec<&SegmentSummary> = keyword_segments
        .iter()
        .filter(|segment| segment.translatable && !segment.flags.keyword_blocked)
        .collect();
    check(!unblocked.is_empty(), || {
        "the keyword Job produced no unblocked Segment".to_owned()
    })?;
    check(
        unblocked
            .iter()
            .all(|segment| segment.selected_translation.is_some()),
        || "an unblocked Segment was not translated next to a blocked one".to_owned(),
    )?;

    // --- Cancel while the real provider call is in flight ------------------
    let cancel_client = new_client_request_id();
    let cancel_spec = spec(&host, &cancel_client, CANCELLED_TEXT, OutputFormat::None);
    let cancel_job = host.create_text_job(&cancel_spec)?;
    jobs += 1;
    let started = host.wait_model_request(&cancel_job.id)?;
    check(started.stage == transly_core::Stage::Translate, || {
        format!(
            "the model request started in stage {}",
            started.stage.as_str()
        )
    })?;
    check(!started.segment_ids.is_empty(), || {
        "the model request carried no Segment ids".to_owned()
    })?;
    let during_cancel = host.cancel_job(&cancel_job.id)?;
    check(
        during_cancel.state == JobState::Cancelling || during_cancel.state == JobState::Cancelled,
        || {
            format!(
                "cancel_job left the Job in {}",
                during_cancel.state.as_str()
            )
        },
    )?;
    host.wait_model_request_finished(&cancel_job.id)?;
    let cancelled = host.wait_terminal(&cancel_job.id)?;
    support_text::require_cancelled(&cancelled)?;
    let cancelled_document = document_id_of(&cancelled)?;
    let (_, cancelled_segments) = host.list_all_segments(&cancelled_document)?;
    check(!cancelled_segments.is_empty(), || {
        "the cancelled Job produced no Segments before the model call".to_owned()
    })?;
    for segment in &cancelled_segments {
        check(segment.selected_translation.is_none(), || {
            format!(
                "a cancelled Job persisted a Translation for Segment {}",
                segment.id.as_str()
            )
        })?;
    }
    let cancel_again = host.cancel_job(&cancel_job.id)?;
    check(cancel_again.state == JobState::Cancelled, || {
        format!(
            "second cancel_job left the Job in {}",
            cancel_again.state.as_str()
        )
    })?;

    let final_diagnostics = host.engine_diagnostics();
    check(final_diagnostics.ready, || {
        "the engine supervisor is not ready after a real round trip".to_owned()
    })?;
    check(
        final_diagnostics.generation >= diagnostics.generation,
        || "the engine generation moved backwards".to_owned(),
    )?;

    let observations = host.observations();
    let outcomes = support_text::terminal_outcome(&observations);
    println!(
        "text-roundtrip: segments={} translations={} jobs={jobs} model_calls={} outcomes={outcomes:?}",
        restarted_again.len(),
        translations_count(&host, &restarted_again)?,
        observations.len()
    );
    host.shutdown();
    Ok(())
}

fn assert_translations(host: &Host, segments: &[SegmentSummary]) -> Result<(), String> {
    let target = lang(host.target_lang());
    let mut translated = Vec::new();
    for segment in segments.iter().filter(|segment| segment.translatable) {
        let text = selected_text(host, segment)?;
        check(!text.trim().is_empty(), || {
            format!("Segment {} translated to an empty string", segment.id.as_str())
        })?;
        check(
            segment.source_text.as_deref() != Some(text.as_str()),
            || format!("Segment {} was not translated", segment.id.as_str()),
        )?;
        check(!has_kana(&text), || {
            format!(
                "Segment {} translation still contains Japanese kana: {text}",
                segment.id.as_str()
            )
        })?;
        check(has_han(&text), || {
            format!(
                "Segment {} translation has no Han characters: {text}",
                segment.id.as_str()
            )
        })?;
        check(!is_all_digits(&text), || {
            format!(
                "Segment {} translation is only a counter: {text}",
                segment.id.as_str()
            )
        })?;
        let translation = segment
            .selected_translation
            .as_ref()
            .ok_or_else(|| "translatable Segment has no selected translation".to_owned())?;
        check(translation.target_lang == target, || {
            format!(
                "Segment {} selected {} instead of {}",
                segment.id.as_str(),
                translation.target_lang.as_str(),
                target.as_str()
            )
        })?;
        check(translation.origin == TranslationOrigin::Model, || {
            format!("Segment {} did not select a model version", segment.id.as_str())
        })?;
        translated.push(text);
    }
    let distinct: BTreeSet<&String> = translated.iter().collect();
    check(!translated.is_empty(), || "no translatable Segment was produced".to_owned())?;
    check(distinct.len() >= 2, || {
        format!(
            "{} translated Segments share {} distinct texts",
            translated.len(),
            distinct.len()
        )
    })?;
    Ok(())
}

fn translation_map(
    host: &Host,
    segments: &[SegmentSummary],
) -> Result<BTreeMap<Id, (Id, u32, String)>, String> {
    let mut map = BTreeMap::new();
    for segment in segments {
        if let Some(translation) = &segment.selected_translation {
            let text = selected_text(host, segment)?;
            map.insert(
                segment.id.clone(),
                (translation.id.clone(), translation.version, text),
            );
        }
    }
    Ok(map)
}

fn translations_count(host: &Host, segments: &[SegmentSummary]) -> Result<usize, String> {
    Ok(translation_map(host, segments)?.len())
}

fn find<'a>(segments: &'a [SegmentSummary], id: &Id) -> Result<&'a SegmentSummary, String> {
    segments
        .iter()
        .find(|segment| &segment.id == id)
        .ok_or_else(|| format!("Segment {} is missing", id.as_str()))
}

fn neighbour_of(segments: &[SegmentSummary], ordinal: u32) -> Result<&SegmentSummary, String> {
    segments
        .iter()
        .find(|segment| Some(segment.ordinal) == ordinal.checked_add(1))
        .or_else(|| {
            ordinal
                .checked_sub(1)
                .and_then(|previous| segments.iter().find(|segment| segment.ordinal == previous))
        })
        .ok_or_else(|| format!("Segment at ordinal {ordinal} has no neighbour"))
}
