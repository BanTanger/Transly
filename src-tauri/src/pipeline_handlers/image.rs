//! Delivered image routes for the `capture` pipeline.
//!
//! `repair_image`, `typeset` and `export` run the real Python image capability
//! through the engine. The frozen unit contract carries no image payload, so
//! these stages run on the page state the Job layer materialized into the
//! engine workspace (`page-<job>.json`); Rust forwards the empty unit envelope
//! and the engine resolves the granted image, its OCR blocks, the per-block
//! translations and the keyword-blocked decision, then erases, typesets and
//! exports. A missing LaMa weight is a classified pause reported through the
//! engine, never a fabricated clean plate or a color-fill fallback.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use transly_core::{
    EmptyPayload, EngineRunParams, Id, OutputFormat, Pipeline, Stage, UnitOutput, UnitPayload,
    UnitSpec, Validate,
};

use crate::pipeline_registry::{
    ImageDispatch, InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::RepairImage,
            InputSubtype::Page,
            OutputFormat::None,
        ),
        handler: StageHandler::RepairImage(repair_image),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Typeset,
            InputSubtype::Page,
            OutputFormat::None,
        ),
        handler: StageHandler::Typeset(typeset),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Export,
            InputSubtype::Page,
            OutputFormat::Png,
        ),
        handler: StageHandler::Export(export),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Export,
            InputSubtype::Page,
            OutputFormat::Webp,
        ),
        handler: StageHandler::Export(export),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::Capture,
            Stage::Export,
            InputSubtype::Page,
            OutputFormat::Pdf,
        ),
        handler: StageHandler::Export(export),
    },
];

fn repair_image(call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::RepairImage)
}

fn typeset(call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::Typeset)
}

fn export(call: ImageDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::Export)
}

/// Forward one image unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: ImageDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let ImageDispatch {
        supervisor,
        job_id,
        generation,
        unit_key,
        input_fingerprint,
        execution_fingerprint,
        input_refs,
        options,
        deadline,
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
    let result = supervisor
        .run(params, deadline)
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

/// The page manifest the engine's image stages consume (`page-<job>.json`).
///
/// The frozen unit contract carries no image payload, so the Job layer
/// materializes the canonical OCR blocks (T13 output) plus the per-block
/// translation and keyword decision into this manifest before the first image
/// stage runs. The engine then resolves the granted image, its blocks and their
/// translations from the workspace instead of pausing on a fabricated empty
/// result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageManifest {
    image_path: String,
    width: u32,
    height: u32,
    blocks: Vec<ManifestBlock>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestBlock {
    locator: String,
    source_text: String,
    translation: String,
    polygon: Vec<[f64; 2]>,
    bbox: [f64; 4],
    writing_mode: String,
    #[serde(default)]
    keyword_blocked: bool,
}

/// The T13 OCR output subset the producer reads from `ocr-<job>.json`.
#[derive(Debug, Deserialize)]
struct OcrPage {
    width: u32,
    height: u32,
    #[serde(default)]
    blocks: Vec<OcrBlock>,
}

#[derive(Debug, Deserialize)]
struct OcrBlock {
    #[serde(default)]
    locator: String,
    #[serde(default)]
    source_text: String,
    polygon: Vec<[f64; 2]>,
    bbox: [f64; 4],
    #[serde(default)]
    writing_mode: String,
}

/// A missing or malformed page manifest, distinct from a missing model weight.
#[derive(Debug)]
pub enum PageManifestError {
    Missing,
    Malformed(String),
    Io(std::io::Error),
}

impl std::fmt::Display for PageManifestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => formatter.write_str("OCR page output is not available"),
            Self::Malformed(detail) => write!(formatter, "OCR page output is malformed: {detail}"),
            Self::Io(error) => write!(formatter, "cannot write the page manifest: {error}"),
        }
    }
}

impl std::error::Error for PageManifestError {}

impl From<PageManifestError> for PipelineDispatchError {
    fn from(error: PageManifestError) -> Self {
        PipelineDispatchError::PageManifest(error)
    }
}

impl PageManifest {
    fn from_ocr(
        ocr: &OcrPage,
        image_path: &str,
        translations: &[(String, String)],
        keyword_blocked: &[String],
    ) -> Result<Self, PageManifestError> {
        if image_path.trim().is_empty() {
            return Err(PageManifestError::Malformed(
                "image_path is empty".to_owned(),
            ));
        }
        if ocr.width == 0 || ocr.height == 0 {
            return Err(PageManifestError::Malformed(
                "page width/height must be positive".to_owned(),
            ));
        }
        let blocks = ocr
            .blocks
            .iter()
            .map(|block| {
                let translation = translations
                    .iter()
                    .find(|(locator, _)| locator == &block.locator)
                    .map(|(_, translation)| translation.clone())
                    .unwrap_or_default();
                let keyword = keyword_blocked.iter().any(|locator| locator == &block.locator);
                ManifestBlock {
                    locator: block.locator.clone(),
                    source_text: block.source_text.clone(),
                    translation,
                    polygon: block.polygon.clone(),
                    bbox: block.bbox,
                    writing_mode: block.writing_mode.clone(),
                    keyword_blocked: keyword,
                }
            })
            .collect();
        Ok(Self {
            image_path: image_path.to_owned(),
            width: ocr.width,
            height: ocr.height,
            blocks,
        })
    }
}

/// Materialize `page-<job>.json` from the T13 OCR output in the workspace.
///
/// This is the product-side producer the image stages depend on: it reads the
/// canonical OCR blocks, attaches the per-block translation and keyword
/// decision, and writes the manifest the engine resolves. A missing or
/// malformed OCR output is a distinct `PageManifestError`, never a missing
/// weight, so the dispatch can classify the two pauses differently.
pub fn produce_page_manifest(
    workspace: &Path,
    job_id: &Id,
    image_path: &str,
    translations: &[(String, String)],
    keyword_blocked: &[String],
) -> Result<PathBuf, PageManifestError> {
    let ocr_path = workspace.join(format!("ocr-{job_id}.json"));
    let text = std::fs::read_to_string(&ocr_path).map_err(|_| PageManifestError::Missing)?;
    let ocr: OcrPage = serde_json::from_str(&text)
        .map_err(|error| PageManifestError::Malformed(error.to_string()))?;
    let manifest = PageManifest::from_ocr(&ocr, image_path, translations, keyword_blocked)?;
    let path = workspace.join(format!("page-{job_id}.json"));
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| PageManifestError::Malformed(error.to_string()))?;
    std::fs::write(&path, bytes).map_err(PageManifestError::Io)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job_id() -> Id {
        Id::try_from(uuid::Uuid::now_v7().to_string()).expect("id")
    }

    fn ocr_json() -> String {
        serde_json::json!({
            "page_index": 0,
            "width": 400,
            "height": 500,
            "reading_direction": "rtl",
            "needs_review": false,
            "blocks": [
                {
                    "source_text": "こんにちは",
                    "polygon": [[20.0, 20.0], [200.0, 20.0], [200.0, 60.0], [20.0, 60.0]],
                    "bbox": [0.05, 0.04, 0.5, 0.12],
                    "writing_mode": "horizontal_ltr",
                    "confidence": 0.95,
                    "locator": "image:v1:block:0",
                    "ordinal": 0,
                    "order_source": "rtl_sort",
                    "container_path": [0, 0, 0, 0],
                    "page_index": 0,
                    "source_start": 0,
                    "source_end": 5
                }
            ],
            "warnings": []
        })
        .to_string()
    }

    #[test]
    fn produces_a_valid_page_manifest() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        std::fs::write(
            workspace.path().join(format!("ocr-{id}.json")),
            ocr_json(),
        )
        .expect("write ocr");
        let path = produce_page_manifest(
            workspace.path(),
            &id,
            "/granted/page.png",
            &[("image:v1:block:0".to_owned(), "你好".to_owned())],
            &[],
        )
        .expect("produce");
        assert_eq!(path, workspace.path().join(format!("page-{id}.json")));
        let manifest: PageManifest =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(manifest.image_path, "/granted/page.png");
        assert_eq!(manifest.width, 400);
        assert_eq!(manifest.height, 500);
        assert_eq!(manifest.blocks.len(), 1);
        assert_eq!(manifest.blocks[0].locator, "image:v1:block:0");
        assert_eq!(manifest.blocks[0].translation, "你好");
        assert!(!manifest.blocks[0].keyword_blocked);
    }

    #[test]
    fn keyword_blocked_blocks_are_marked() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        std::fs::write(
            workspace.path().join(format!("ocr-{id}.json")),
            ocr_json(),
        )
        .expect("write ocr");
        let path = produce_page_manifest(
            workspace.path(),
            &id,
            "/granted/page.png",
            &[],
            &["image:v1:block:0".to_owned()],
        )
        .expect("produce");
        let manifest: PageManifest =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert!(manifest.blocks[0].keyword_blocked);
        assert_eq!(manifest.blocks[0].translation, "");
    }

    #[test]
    fn missing_ocr_is_classified() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let result = produce_page_manifest(workspace.path(), &id, "/page.png", &[], &[]);
        assert!(matches!(result, Err(PageManifestError::Missing)));
    }

    #[test]
    fn malformed_ocr_is_classified() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        std::fs::write(
            workspace.path().join(format!("ocr-{id}.json")),
            "{ not json",
        )
        .expect("write ocr");
        let result = produce_page_manifest(workspace.path(), &id, "/page.png", &[], &[]);
        assert!(matches!(result, Err(PageManifestError::Malformed(_))));
    }

    #[test]
    fn page_manifest_error_is_a_distinct_dispatch_class() {
        let missing = PipelineDispatchError::from(PageManifestError::Missing);
        assert!(matches!(
            missing,
            PipelineDispatchError::PageManifest(PageManifestError::Missing)
        ));
        assert!(!matches!(missing, PipelineDispatchError::Engine(_)));
    }
}
