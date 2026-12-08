//! Portable data commands (T23): glossary term editing, the searchable
//! history projection, and Settings/Glossary/History JSON import/export.
//!
//! The WebView never receives a source path, a Job, a cookie or a secret. An
//! export returns JSON content plus a filename; an import parses and validates
//! the whole file before a single write, then merges idempotently in one
//! transaction and reports inserts, no-ops and same-key conflicts.

use serde::Deserialize;
use serde_json::{json, Value};

use transly_core::{ApiError, ErrorCode, GlossaryTerm, Id, Lang, MatchMode};
use transly_store::{
    delete_glossary_term, export_glossary, export_history, export_settings, import_glossary,
    import_history, import_settings, list_glossary_terms, list_history, parse_glossary,
    parse_history, parse_settings, upsert_glossary_term, HISTORY_FIRST_SCREEN,
};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::util::{new_id, now};
use crate::jobs::JobFailure;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PortableKind {
    Settings,
    Glossary,
    History,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GlossaryUpsertArgs {
    #[serde(default)]
    id: Option<Id>,
    source_lang: Lang,
    target_lang: Lang,
    source: String,
    target: String,
    match_mode: MatchMode,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    note: String,
    /// A term added without an explicit `enabled` is active, so a caller that
    /// only fills source/target/match_mode cannot silently disable a term.
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GlossaryListArgs {
    #[serde(default)]
    source_lang: Option<Lang>,
    #[serde(default)]
    target_lang: Option<Lang>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GlossaryDeleteArgs {
    id: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryListArgs {
    #[serde(default)]
    query: Option<String>,
}

/// One page of a History document's rows (`list_history_items`). The §2.9
/// signature makes `cursor` and `limit` optional; the store clamps the page.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryItemsArgs {
    history_id: Id,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default = "default_history_page_limit")]
    limit: u32,
}

fn default_history_page_limit() -> u32 {
    20
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortableExportArgs {
    kind: PortableKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortableImportArgs {
    kind: PortableKind,
    content: String,
}

pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "glossary_list" => {
            let args: GlossaryListArgs = parse(arguments)?;
            let terms = list_glossary_terms(
                host.db.as_ref(),
                args.source_lang.as_ref(),
                args.target_lang.as_ref(),
            )
            .map_err(store_error)?;
            to_value(json!({ "items": terms }))
        }
        "glossary_upsert" => {
            let args: GlossaryUpsertArgs = parse(arguments)?;
            let term = GlossaryTerm {
                id: args.id.unwrap_or_else(new_id),
                source_lang: args.source_lang,
                target_lang: args.target_lang,
                source: args.source,
                target: args.target,
                match_mode: args.match_mode,
                case_sensitive: args.case_sensitive,
                note: args.note,
                enabled: args.enabled,
                revision: 1,
                updated_at: now(),
            };
            let saved = upsert_glossary_term(host.db.as_ref(), term).map_err(store_error)?;
            to_value(saved)
        }
        "glossary_delete" => {
            let args: GlossaryDeleteArgs = parse(arguments)?;
            delete_glossary_term(host.db.as_ref(), &args.id).map_err(store_error)?;
            to_value(json!({ "deleted": true }))
        }
        "history_list" => {
            let args: HistoryListArgs = parse(arguments)?;
            let items = list_history(host.db.as_ref(), args.query.as_deref(), HISTORY_FIRST_SCREEN)
                .map_err(store_error)?;
            to_value(json!({ "items": items }))
        }
        "list_history_items" => {
            let args: HistoryItemsArgs = parse(arguments)?;
            let page = host
                .db
                .list_history_items(&args.history_id, args.cursor, args.limit.clamp(1, 100))
                .map_err(store_error)?;
            to_value(page)
        }
        "portable_export" => {
            let args: PortableExportArgs = parse(arguments)?;
            let (content, file_name) = export(host, &args.kind)?;
            to_value(json!({ "content": content, "file_name": file_name, "kind": kind_name(&args.kind) }))
        }
        "portable_import" => {
            let args: PortableImportArgs = parse(arguments)?;
            import(host, &args.kind, &args.content)
        }
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

fn export(host: &Host, kind: &PortableKind) -> Result<(String, String), ApiError> {
    let db = host.db.as_ref();
    match kind {
        PortableKind::Settings => {
            let file = export_settings(db).map_err(store_error)?;
            Ok((serde_json::to_string(&file).map_err(serialize_error)?, "transly-settings.json".to_owned()))
        }
        PortableKind::Glossary => {
            let file = export_glossary(db).map_err(store_error)?;
            Ok((serde_json::to_string(&file).map_err(serialize_error)?, "transly-glossary.json".to_owned()))
        }
        PortableKind::History => {
            let file = export_history(db).map_err(store_error)?;
            Ok((serde_json::to_string(&file).map_err(serialize_error)?, "transly-history.json".to_owned()))
        }
    }
}

fn import(host: &Host, kind: &PortableKind, content: &str) -> Result<Value, ApiError> {
    let db = host.db.as_ref();
    match kind {
        PortableKind::Settings => {
            let file = parse_settings(content.as_bytes()).map_err(store_error)?;
            let report = import_settings(db, file).map_err(store_error)?;
            to_value(report)
        }
        PortableKind::Glossary => {
            let file = parse_glossary(content.as_bytes()).map_err(store_error)?;
            let report = import_glossary(db, file).map_err(store_error)?;
            to_value(report)
        }
        PortableKind::History => {
            let file = parse_history(content.as_bytes()).map_err(store_error)?;
            let report = import_history(db, file).map_err(store_error)?;
            to_value(report)
        }
    }
}

fn kind_name(kind: &PortableKind) -> &'static str {
    match kind {
        PortableKind::Settings => "settings",
        PortableKind::Glossary => "glossary",
        PortableKind::History => "history",
    }
}

fn parse<T: serde::de::DeserializeOwned>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments).map_err(|_| {
        api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false)
    })
}

fn store_error(error: transly_store::StoreError) -> ApiError {
    JobFailure::from(error).to_api()
}

fn serialize_error(_error: serde_json::Error) -> ApiError {
    api_error(ErrorCode::InternalError, "command.serialize", false)
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(serialize_error)
}
