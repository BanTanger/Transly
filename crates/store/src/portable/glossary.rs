//! Glossary term editing and the glossary export file (§2.6, §2.10).
//!
//! A term change only marks dependent model translations stale: the read-time
//! [`glossary_fingerprint`](crate::queries::glossary_fingerprint) hashes the
//! term's `revision`, so bumping it on every edit invalidates the pair without
//! writing any stale flag. User-authored versions are never touched here.

use serde::Serialize;

use transly_core::{GlossaryExportFile, GlossaryTerm, Id, Lang, Validate};

use crate::database::rows::{row_to_glossary_term, GLOSSARY_TERM_COLUMNS};
use crate::database::{Database, StoreError, WriterTx};
use crate::portable::{check_field, new_id, now_time, parse_checked, MAX_RECORDS};

/// The `UNIQUE` business key of a glossary term.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TermKey {
    source_lang: String,
    target_lang: String,
    source: String,
    match_mode: String,
    case_sensitive: bool,
}

impl TermKey {
    fn of(term: &GlossaryTerm) -> Self {
        Self {
            source_lang: term.source_lang.as_str().to_owned(),
            target_lang: term.target_lang.as_str().to_owned(),
            source: term.source.clone(),
            match_mode: term.match_mode.as_str().to_owned(),
            case_sensitive: term.case_sensitive,
        }
    }
}

/// One same-key conflict: the local row is kept and the two are listed side by
/// side for the user to resolve by editing and importing again.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GlossaryConflict {
    pub local: GlossaryTerm,
    pub imported: GlossaryTerm,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct GlossaryImportReport {
    pub inserted: u32,
    pub unchanged: u32,
    pub conflicts: Vec<GlossaryConflict>,
}

/// Whether the mutable content of a term matches: the business key already
/// matches, so only `target`, `note` and `enabled` can differ.
fn same_content(local: &GlossaryTerm, imported: &GlossaryTerm) -> bool {
    local.target == imported.target && local.note == imported.note && local.enabled == imported.enabled
}

// ---------------------------------------------------------------------------
// Export / parse / import
// ---------------------------------------------------------------------------

/// Export every stored term, ordered by business key.
pub fn export_glossary(db: &Database) -> Result<GlossaryExportFile, StoreError> {
    let terms = db.read(all_terms)?;
    Ok(GlossaryExportFile {
        schema_version: 1,
        kind: transly_core::ExportKindGlossary::Glossary,
        exported_at: now_time(),
        data: terms,
    })
}

/// Parse and fully validate a glossary file: one business key at most, every
/// term valid, and every text field inside the §2.10 limit.
pub fn parse_glossary(bytes: &[u8]) -> Result<GlossaryExportFile, StoreError> {
    let file: GlossaryExportFile = parse_checked(bytes, "glossary")?;
    if file.data.len() > MAX_RECORDS {
        return Err(StoreError::InvalidArgument("too many glossary terms"));
    }
    let mut keys = std::collections::BTreeSet::new();
    for term in &file.data {
        check_field(&term.source, "glossary_term")?;
        check_field(&term.target, "glossary_term")?;
        check_field(&term.note, "glossary_term")?;
        if !keys.insert(TermKey::of(term)) {
            return Err(StoreError::InvalidArgument("duplicate glossary term"));
        }
    }
    Ok(file)
}

/// Idempotent merge. A term whose business key is absent is inserted; an
/// identical term is a no-op; a same-key term with different content is kept
/// locally and reported as a conflict.
pub fn import_glossary(
    db: &Database,
    file: GlossaryExportFile,
) -> Result<GlossaryImportReport, StoreError> {
    let terms = file.data;
    db.write(move |tx| {
        let mut report = GlossaryImportReport::default();
        for imported in terms {
            let key = TermKey::of(&imported);
            match lookup_by_key(tx, &key)? {
                None => {
                    let id = fresh_id(tx, &imported.id)?;
                    let mut local = imported.clone();
                    local.id = id;
                    local.revision = 1;
                    local.updated_at = now_time();
                    tx.insert_glossary_term(&local)?;
                    report.inserted += 1;
                }
                Some(local) => {
                    if same_content(&local, &imported) {
                        report.unchanged += 1;
                    } else {
                        report.conflicts.push(GlossaryConflict {
                            local,
                            imported: imported.clone(),
                        });
                    }
                }
            }
        }
        Ok(report)
    })
}

fn lookup_by_key(tx: &WriterTx<'_>, key: &TermKey) -> Result<Option<GlossaryTerm>, StoreError> {
    let mut statement = tx.connection().prepare(&format!(
        "SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term
         WHERE source_lang = ?1 AND target_lang = ?2 AND source = ?3
           AND match_mode = ?4 AND case_sensitive = ?5"
    ))?;
    let mut rows = statement.query(rusqlite::params![
        key.source_lang,
        key.target_lang,
        key.source,
        key.match_mode,
        if key.case_sensitive { 1i64 } else { 0i64 },
    ])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_glossary_term(&row)?)),
        None => Ok(None),
    }
}

/// A term id that does not collide with a different business key. The incoming
/// id is kept when it is free; otherwise a fresh UUIDv7 is assigned.
fn fresh_id(tx: &WriterTx<'_>, incoming: &Id) -> Result<Id, StoreError> {
    if tx.glossary_term(incoming)?.is_none() {
        return Ok(incoming.clone());
    }
    Ok(new_id())
}

// ---------------------------------------------------------------------------
// Editing
// ---------------------------------------------------------------------------

/// All terms across every language pair, ordered by business key.
fn all_terms(connection: &rusqlite::Connection) -> Result<Vec<GlossaryTerm>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term
         ORDER BY source_lang, target_lang, source, match_mode, case_sensitive"
    ))?;
    let mut rows = statement.query([])?;
    let mut terms = Vec::new();
    while let Some(row) = rows.next()? {
        terms.push(row_to_glossary_term(&row)?);
    }
    Ok(terms)
}

/// Terms for one language pair (or every term when a language is omitted),
/// ordered by business key.
pub fn list_glossary_terms(
    db: &Database,
    source_lang: Option<&Lang>,
    target_lang: Option<&Lang>,
) -> Result<Vec<GlossaryTerm>, StoreError> {
    let source = source_lang.cloned();
    let target = target_lang.cloned();
    db.read(move |connection| {
        match (source, target) {
            (Some(source_lang), Some(target_lang)) => {
                let mut statement = connection.prepare(&format!(
                    "SELECT {GLOSSARY_TERM_COLUMNS} FROM glossary_term
                     WHERE source_lang = ?1 AND target_lang = ?2
                     ORDER BY source, match_mode, case_sensitive"
                ))?;
                let mut rows = statement.query(rusqlite::params![
                    source_lang.as_str(),
                    target_lang.as_str()
                ])?;
                let mut terms = Vec::new();
                while let Some(row) = rows.next()? {
                    terms.push(row_to_glossary_term(&row)?);
                }
                Ok(terms)
            }
            _ => all_terms(connection),
        }
    })
}

/// Insert a new term or update an existing one by id. An update bumps the
/// stored revision, so the pair's glossary fingerprint changes and only the
/// dependent model translations become stale.
pub fn upsert_glossary_term(
    db: &Database,
    term: GlossaryTerm,
) -> Result<GlossaryTerm, StoreError> {
    db.write(move |tx| {
        match tx.glossary_term(&term.id)? {
            Some(existing) => {
                let mut updated = term;
                updated.revision = existing.revision.saturating_add(1).max(1);
                updated.updated_at = now_time();
                updated
                    .validate()
                    .map_err(|code| StoreError::InvalidEntity {
                        entity: "glossary_term",
                        code,
                    })?;
                let changed = tx.connection().execute(
                    "UPDATE glossary_term SET
                        source_lang = ?2, target_lang = ?3, source = ?4, target = ?5,
                        match_mode = ?6, case_sensitive = ?7, note = ?8, enabled = ?9,
                        revision = ?10, updated_at = ?11
                     WHERE id = ?1",
                    rusqlite::params![
                        updated.id.as_str(),
                        updated.source_lang.as_str(),
                        updated.target_lang.as_str(),
                        updated.source.as_str(),
                        updated.target.as_str(),
                        updated.match_mode.as_str(),
                        if updated.case_sensitive { 1i64 } else { 0i64 },
                        updated.note.as_str(),
                        if updated.enabled { 1i64 } else { 0i64 },
                        i64::from(updated.revision),
                        updated.updated_at.as_str(),
                    ],
                )?;
                if changed == 0 {
                    return Err(StoreError::NotFound("glossary_term"));
                }
                Ok(updated)
            }
            None => {
                let mut local = term;
                local.revision = 1;
                local.updated_at = now_time();
                tx.insert_glossary_term(&local)?;
                Ok(local)
            }
        }
    })
}

/// Delete one term by id. Removing an enabled term changes the pair's glossary
/// fingerprint; user-authored versions are never rewritten.
pub fn delete_glossary_term(db: &Database, id: &Id) -> Result<(), StoreError> {
    let id = id.clone();
    db.write(move |tx| {
        let changed = tx
            .connection()
            .execute("DELETE FROM glossary_term WHERE id = ?1", rusqlite::params![id.as_str()])?;
        if changed == 0 {
            return Err(StoreError::NotFound("glossary_term"));
        }
        Ok(())
    })
}
