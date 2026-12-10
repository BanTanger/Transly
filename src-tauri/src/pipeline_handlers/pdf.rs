//! Delivered PDF routes for the `capture` pipeline.
//!
//! `render_pages` runs the real Python PDF capability through the engine. The
//! frozen unit contract carries no PDF payload, so the stage runs on the
//! granted source path the Job layer materialized into the workspace manifest
//! (`pdf-<job>.json`); Rust forwards the empty unit envelope and the engine
//! resolves the source, classifies each page (born-digital, scanned or mixed),
//! extracts and normalizes the text layer, assembles cross-page sentences and
//! renders the page images the OCR stages consume. A missing PDF library is a
//! classified pause reported through the engine, never a fabricated page.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use transly_core::{
    EmptyPayload, EngineRunParams, Id, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RenderPagesDispatch, RouteDescriptor, RouteKey,
    StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[RouteDescriptor {
    key: RouteKey::new(
        Pipeline::Capture,
        Stage::RenderPages,
        InputSubtype::Page,
        OutputFormat::None,
    ),
    handler: StageHandler::RenderPages(render_pages),
}];

fn render_pages(call: RenderPagesDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::RenderPages)
}

/// The workspace manifest the engine's `render_pages` stage consumes.
///
/// The frozen unit contract carries no PDF payload, so the Job layer
/// materializes the granted source PDF path into `pdf-<job>.json` before the
/// stage runs. The engine then resolves the source from the workspace instead
/// of pausing on a fabricated empty result. `translations` is the fixture seam:
/// it is only written when a developer driver supplies the test translation
/// map, and the engine honours it only under its own `--test-fixtures` seam.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfManifest {
    pdf_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    translations: Option<BTreeMap<String, String>>,
}

/// A missing or malformed PDF manifest, distinct from a missing model weight.
#[derive(Debug)]
pub enum PdfManifestError {
    Missing,
    Malformed(String),
    Io(std::io::Error),
}

impl std::fmt::Display for PdfManifestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => formatter.write_str("PDF source is not available"),
            Self::Malformed(detail) => write!(formatter, "PDF source path is malformed: {detail}"),
            Self::Io(error) => write!(formatter, "cannot write the PDF manifest: {error}"),
        }
    }
}

impl std::error::Error for PdfManifestError {}

impl From<PdfManifestError> for PipelineDispatchError {
    fn from(error: PdfManifestError) -> Self {
        PipelineDispatchError::PdfManifest(error)
    }
}

/// Materialize `pdf-<job>.json` from the granted source PDF path.
///
/// This is the product-side producer the PDF stage depends on: it validates the
/// granted source and writes the manifest the engine resolves. An empty path is
/// `Malformed`; an absent source file is `Missing`; neither is a missing weight,
/// so the dispatch can classify the pauses differently. `translations` is the
/// developer-driver fixture seam; a product Job passes `None`.
pub fn produce_pdf_manifest(
    workspace: &Path,
    job_id: &Id,
    pdf_path: &str,
    translations: Option<&BTreeMap<String, String>>,
) -> Result<PathBuf, PdfManifestError> {
    if pdf_path.trim().is_empty() {
        return Err(PdfManifestError::Malformed(
            "pdf_path is empty".to_owned(),
        ));
    }
    if !Path::new(pdf_path).is_file() {
        return Err(PdfManifestError::Missing);
    }
    let manifest = PdfManifest {
        pdf_path: pdf_path.to_owned(),
        translations: translations.cloned(),
    };
    let path = workspace.join(format!("pdf-{job_id}.json"));
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| PdfManifestError::Malformed(error.to_string()))?;
    std::fs::write(&path, bytes).map_err(PdfManifestError::Io)?;
    Ok(path)
}

/// Read the developer-driver translation fixture from the workspace, if present.
///
/// The file is `pdf-translations.json`, a JSON object mapping block locators to
/// translated text (or `null` for "no translations this case"). It is absent in
/// a product workspace, so a product manifest carries no `translations` field.
pub fn read_workspace_translations(
    workspace: &Path,
) -> Result<Option<BTreeMap<String, String>>, PdfManifestError> {
    let path = workspace.join("pdf-translations.json");
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path).map_err(PdfManifestError::Io)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| PdfManifestError::Malformed(format!("pdf-translations.json: {error}")))?;
    if value.is_null() {
        return Ok(None);
    }
    let translations = serde_json::from_value(value)
        .map_err(|error| PdfManifestError::Malformed(format!("pdf-translations.json: {error}")))?;
    Ok(Some(translations))
}

/// Forward one PDF unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: RenderPagesDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let RenderPagesDispatch {
        supervisor,
        job_id,
        generation,
        unit_key,
        input_fingerprint,
        execution_fingerprint,
        input_refs,
        options,
        deadline,
        progress,
        ..
    } = call;
    let unit = UnitSpec {
        stage,
        unit_key: unit_key.clone(),
        input_fingerprint: input_fingerprint.clone(),
        execution_fingerprint: execution_fingerprint.clone(),
        payload: UnitPayload::Empty(EmptyPayload {}),
    };
    let params = EngineRunParams {
        job_id: job_id.clone(),
        generation,
        input_refs,
        options,
        unit,
    };
    let result = match progress {
        Some(sink) => supervisor.run_with_progress(params, deadline, |event| {
            let payload = &event.payload;
            sink(payload.stage, payload.completed, payload.total);
        }),
        None => supervisor.run(params, deadline),
    }
    .map_err(PipelineDispatchError::Engine)?;
    result
        .validate()
        .map_err(PipelineDispatchError::InvalidOutput)?;
    if result.job_id != job_id
        || result.generation != generation
        || result.unit_key != unit_key
        || result.stage != stage
    {
        return Err(PipelineDispatchError::InvalidOutput(
            "engine returned another unit's result",
        ));
    }
    match result.result {
        UnitOutput::Empty(_) => Ok(EmptyPayload {}),
        _ => Err(PipelineDispatchError::InvalidOutput(
            "engine returned a payload for another stage",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job_id() -> Id {
        Id::try_from(uuid::Uuid::now_v7().to_string()).expect("id")
    }

    #[test]
    fn produces_a_valid_pdf_manifest() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pdf = workspace.path().join("source.pdf");
        std::fs::write(&pdf, b"%PDF-1.4 test").expect("write pdf");
        let id = job_id();
        let path = produce_pdf_manifest(workspace.path(), &id, pdf.to_str().unwrap(), None)
            .expect("produce");
        assert_eq!(path, workspace.path().join(format!("pdf-{id}.json")));
        let manifest: PdfManifest =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(manifest.pdf_path, pdf.to_str().unwrap());
    }

    #[test]
    fn an_empty_pdf_path_is_malformed() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let result = produce_pdf_manifest(workspace.path(), &id, "", None);
        assert!(matches!(result, Err(PdfManifestError::Malformed(_))));
    }

    #[test]
    fn a_missing_source_pdf_is_classified() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let result = produce_pdf_manifest(
            workspace.path(),
            &id,
            workspace.path().join("absent.pdf").to_str().unwrap(),
            None,
        );
        assert!(matches!(result, Err(PdfManifestError::Missing)));
    }

    #[test]
    fn pdf_manifest_error_is_a_distinct_dispatch_class() {
        let missing = PipelineDispatchError::from(PdfManifestError::Missing);
        assert!(matches!(
            missing,
            PipelineDispatchError::PdfManifest(PdfManifestError::Missing)
        ));
        assert!(!matches!(missing, PipelineDispatchError::Engine(_)));
    }

    #[test]
    fn a_translation_map_is_written_into_the_manifest() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pdf = workspace.path().join("source.pdf");
        std::fs::write(&pdf, b"%PDF-1.4 test").expect("write pdf");
        let id = job_id();
        let mut translations = BTreeMap::new();
        translations.insert("pdf:page:0:line:0".to_owned(), "Translated.".to_owned());
        let path = produce_pdf_manifest(
            workspace.path(),
            &id,
            pdf.to_str().unwrap(),
            Some(&translations),
        )
        .expect("produce");
        let manifest: PdfManifest =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(
            manifest.translations.as_ref().and_then(|m| m.get("pdf:page:0:line:0")).map(String::as_str),
            Some("Translated.")
        );
    }

    #[test]
    fn missing_workspace_translations_yields_none() {
        let workspace = tempfile::tempdir().expect("workspace");
        assert!(matches!(
            read_workspace_translations(workspace.path()),
            Ok(None)
        ));
    }
}
