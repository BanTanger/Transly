//! Export payloads and local export files from
//! `docs/design/15-data-model.md` §2.9–§2.10.
//!
//! `DocumentExport` is the `output_format=json` artifact. The three export files
//! share one JSON Schema family but are written one kind at a time.

use crate::enums::{
    DocumentKind, ExportKindDocument, ExportKindGlossary, ExportKindHistory, ExportKindSettings,
    Quality, ReadingDirection, SubtitleSource, Theme,
};
use crate::entities::{GlossaryTerm, HistoryEntry};
use crate::values::{Id, Lang, Label, Time, Validate, Validation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentExport {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub kind: ExportKindDocument,
    pub document_id: Id,
    pub source_lang: Lang,
    pub target_lang: Lang,
    pub quality: Quality,
    pub title: Label,
    pub reading_direction: ReadingDirection,
    pub items: Vec<DocumentExportItem>,
}

impl Validate for DocumentExport {
    fn validate(&self) -> Validation {
        if self.schema_version != 1 || self.target_lang.is_unknown() {
            return Err("INVALID_ARGUMENT");
        }
        for (index, item) in self.items.iter().enumerate() {
            if item.ordinal != index as u32 {
                return Err("INVALID_ARGUMENT");
            }
            item.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentExportItem {
    pub ordinal: u32,
    pub kind: DocumentKind,
    pub source_text: String,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub target_text: Option<String>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub start_ms: Option<u64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub end_ms: Option<u64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub source: Option<SubtitleSource>,
    pub keyword_blocked: bool,
    pub stale: bool,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub page: Option<u32>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub bbox: Option<[f64; 4]>,
}

impl Validate for DocumentExportItem {
    fn validate(&self) -> Validation {
        match (self.start_ms, self.end_ms) {
            (None, None) => {}
            (Some(start), Some(end)) if start < end => {}
            _ => return Err("INVALID_ARGUMENT"),
        }
        if let Some(bbox) = self.bbox {
            let finite = bbox.iter().all(|value| value.is_finite());
            let ordered = finite && bbox[0] < bbox[2] && bbox[1] < bbox[3];
            let inside = bbox
                .iter()
                .all(|value| (0.0..=1.0).contains(value));
            if !ordered || !inside {
                return Err("INVALID_GEOMETRY");
            }
        }
        Ok(())
    }
}

/// Portable subset of Settings. Credentials, Provider references, devices,
/// hotkeys and machine state are never exported.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortableSettings {
    pub ui_language: Lang,
    #[serde(default = "crate::settings::default_source_lang")]
    pub source_lang: Lang,
    pub target_lang: Lang,
    pub quality: Quality,
    pub bilingual: bool,
    pub theme: Theme,
}

impl Validate for PortableSettings {
    fn validate(&self) -> Validation {
        if self.ui_language.is_unknown() || self.target_lang.is_unknown() {
            Err("INVALID_ARGUMENT")
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsExportFile {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub kind: ExportKindSettings,
    pub exported_at: Time,
    pub data: PortableSettings,
}

impl Validate for SettingsExportFile {
    fn validate(&self) -> Validation {
        if self.schema_version != 1 {
            return Err("INVALID_ARGUMENT");
        }
        self.data.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlossaryExportFile {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub kind: ExportKindGlossary,
    pub exported_at: Time,
    pub data: Vec<GlossaryTerm>,
}

impl Validate for GlossaryExportFile {
    fn validate(&self) -> Validation {
        if self.schema_version != 1 {
            return Err("INVALID_ARGUMENT");
        }
        for term in &self.data {
            term.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryExportFile {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub kind: ExportKindHistory,
    pub exported_at: Time,
    pub data: Vec<HistoryEntry>,
}

impl Validate for HistoryExportFile {
    fn validate(&self) -> Validation {
        if self.schema_version != 1 {
            return Err("INVALID_ARGUMENT");
        }
        for entry in &self.data {
            entry.validate()?;
        }
        Ok(())
    }
}

/// Document kind carried by history entries and export items share the same
/// closed set as `Document.kind`, so imports cannot invent a new kind.
pub fn document_kind_of_history(entry: &HistoryEntry) -> DocumentKind {
    entry.kind
}
