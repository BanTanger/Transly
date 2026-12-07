//! Delivered web routes for the `web_link` pipeline.
//!
//! `resolve_link`, `extract_web` and `fetch_images` run the real Python web
//! capability through the engine. The frozen unit contract carries no payload,
//! so these stages run on the URL the Job layer materialized into the engine
//! workspace (`web-<job>.json`); Rust forwards the empty unit envelope and the
//! engine validates the public target, extracts the ordered body (rendering
//! JavaScript pages in a fresh isolated context when the static body is empty)
//! and downloads the body images. A private target, login wall or missing
//! browser is a classified pause reported through the engine, never a
//! fabricated body; a failed image records an `ASSET_MISSING` warning.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use transly_core::{
    EmptyPayload, EngineRunParams, Id, InputRef, OutputFormat, Pipeline, Stage, UnitOutput,
    UnitPayload, UnitSpec, Validate,
};

use crate::pipeline_registry::{
    InputSubtype, PipelineDispatchError, RouteDescriptor, RouteKey, StageHandler, WebDispatch,
};

pub(crate) static ROUTES: &[RouteDescriptor] = &[
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::ResolveLink,
            InputSubtype::Web,
            OutputFormat::None,
        ),
        handler: StageHandler::ResolveLink(resolve_link),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::ExtractWeb,
            InputSubtype::Web,
            OutputFormat::None,
        ),
        handler: StageHandler::ExtractWeb(extract_web),
    },
    RouteDescriptor {
        key: RouteKey::new(
            Pipeline::WebLink,
            Stage::FetchImages,
            InputSubtype::Web,
            OutputFormat::None,
        ),
        handler: StageHandler::FetchImages(fetch_images),
    },
];

fn resolve_link(call: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ResolveLink)
}

fn extract_web(call: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::ExtractWeb)
}

fn fetch_images(call: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
    run_stage(call, Stage::FetchImages)
}

/// Forward one web unit to the engine and prove the returned envelope matches.
fn run_stage(
    call: WebDispatch<'_>,
    stage: Stage,
) -> Result<EmptyPayload, PipelineDispatchError> {
    let WebDispatch {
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

/// The web manifest the engine's web stages consume (`web-<job>.json`).
///
/// The frozen unit contract carries no web payload, so the Job layer
/// materializes the pasted URL from ``InputRef::Web`` into this manifest before
/// the first web stage runs. The engine then validates and extracts from the
/// workspace instead of pausing on a fabricated empty result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebManifest {
    url: String,
}

/// A missing or malformed web manifest, distinct from a missing model weight.
#[derive(Debug)]
pub enum WebManifestError {
    Missing,
    Malformed(String),
    Io(std::io::Error),
}

impl std::fmt::Display for WebManifestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => formatter.write_str("web URL input is not available"),
            Self::Malformed(detail) => write!(formatter, "web URL input is malformed: {detail}"),
            Self::Io(error) => write!(formatter, "cannot write the web manifest: {error}"),
        }
    }
}

impl std::error::Error for WebManifestError {}

impl From<WebManifestError> for PipelineDispatchError {
    fn from(error: WebManifestError) -> Self {
        PipelineDispatchError::WebManifest(error)
    }
}

impl WebManifest {
    fn from_input_refs(input_refs: &[InputRef]) -> Result<Self, WebManifestError> {
        for input in input_refs {
            if let InputRef::Web(reference) = input {
                if reference.url.trim().is_empty() {
                    return Err(WebManifestError::Malformed("url is empty".to_owned()));
                }
                return Ok(Self {
                    url: reference.url.clone(),
                });
            }
        }
        Err(WebManifestError::Missing)
    }
}

/// Materialize `web-<job>.json` from the pasted URL in ``input_refs``.
///
/// This is the product-side producer the web stages depend on: it reads the
/// canonical pasted URL and writes the manifest the engine resolves. A missing
/// or malformed ``InputRef::Web`` is a distinct `WebManifestError`, never a
/// missing weight, so the dispatch can classify the two pauses differently.
pub fn produce_web_manifest(
    workspace: &Path,
    job_id: &Id,
    input_refs: &[InputRef],
) -> Result<PathBuf, WebManifestError> {
    let manifest = WebManifest::from_input_refs(input_refs)?;
    let path = workspace.join(format!("web-{job_id}.json"));
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| WebManifestError::Malformed(error.to_string()))?;
    std::fs::write(&path, bytes).map_err(WebManifestError::Io)?;
    Ok(path)
}

/// The image-fetch outcome the engine wrote to `fetch_images-<job>.json`.
///
/// The frozen unit contract returns no payload, so the Job layer reads this
/// workspace artifact to surface the ``ASSET_MISSING`` warnings the engine
/// recorded for images that failed to download. The body survives a failed
/// image; this struct names exactly which sources were missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchImagesOutcome {
    pub downloaded: usize,
    pub failed: Vec<String>,
    pub asset_missing: Vec<String>,
}

/// Read `fetch_images-<job>.json` and return its download outcome.
///
/// A missing or malformed artifact is a distinct `WebManifestError`, so a
/// failed image (a warning) is never confused with a failed stage.
pub fn read_fetch_images_outcome(
    workspace: &Path,
    job_id: &Id,
) -> Result<FetchImagesOutcome, WebManifestError> {
    let path = workspace.join(format!("fetch_images-{job_id}.json"));
    let text = std::fs::read_to_string(&path).map_err(|_| WebManifestError::Missing)?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| WebManifestError::Malformed(error.to_string()))?;
    let downloaded = value
        .get("downloaded")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let failed = value
        .get("failed")
        .and_then(serde_json::Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let asset_missing = value
        .get("warnings")
        .and_then(serde_json::Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|warning| {
                    let code = warning.get("code").and_then(serde_json::Value::as_str);
                    if code == Some("ASSET_MISSING") {
                        warning
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(FetchImagesOutcome {
        downloaded,
        failed,
        asset_missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline_registry::{PipelineRegistry, RouteKey};

    fn stub_web(_: WebDispatch<'_>) -> Result<EmptyPayload, PipelineDispatchError> {
        Err(PipelineDispatchError::RegistryInvalid)
    }

    fn route(stage: Stage) -> RouteDescriptor {
        RouteDescriptor {
            key: RouteKey::new(
                Pipeline::WebLink,
                stage,
                InputSubtype::Web,
                OutputFormat::None,
            ),
            handler: match stage {
                Stage::ResolveLink => StageHandler::ResolveLink(stub_web),
                Stage::ExtractWeb => StageHandler::ExtractWeb(stub_web),
                Stage::FetchImages => StageHandler::FetchImages(stub_web),
                _ => unreachable!("web test route"),
            },
        }
    }

    #[test]
    fn delivered_registry_serves_the_web_routes() {
        let registry = PipelineRegistry::builtin().expect("builtin registry");
        for stage in [Stage::ResolveLink, Stage::ExtractWeb, Stage::FetchImages] {
            let handler = registry
                .resolve(RouteKey::new(
                    Pipeline::WebLink,
                    stage,
                    InputSubtype::Web,
                    OutputFormat::None,
                ))
                .expect("web route");
            assert_eq!(handler.stage(), stage);
        }
    }

    #[test]
    fn a_web_stage_outside_web_link_is_rejected() {
        let routes: &[RouteDescriptor] = &[RouteDescriptor {
            key: RouteKey::new(
                Pipeline::Capture,
                Stage::ExtractWeb,
                InputSubtype::Web,
                OutputFormat::None,
            ),
            handler: StageHandler::ExtractWeb(stub_web),
        }];
        assert!(matches!(
            PipelineRegistry::from_groups(&[routes]),
            Err(PipelineDispatchError::StageNotInPipeline(_))
        ));
    }

    #[test]
    fn a_duplicate_web_route_is_rejected() {
        let routes: &[RouteDescriptor] = &[
            route(Stage::ResolveLink),
            route(Stage::ResolveLink),
        ];
        assert!(matches!(
            PipelineRegistry::from_groups(&[routes]),
            Err(PipelineDispatchError::DuplicateRoute(_))
        ));
    }

    fn job_id() -> Id {
        Id::try_from(uuid::Uuid::now_v7().to_string()).expect("id")
    }

    fn web_input(url: &str) -> InputRef {
        InputRef::Web(transly_core::InputWebRef {
            kind: transly_core::InputWebTag::Web,
            url: url.to_owned(),
        })
    }

    #[test]
    fn produces_a_valid_web_manifest() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let path = produce_web_manifest(
            workspace.path(),
            &id,
            &[web_input("https://article.test/static")],
        )
        .expect("produce");
        assert_eq!(path, workspace.path().join(format!("web-{id}.json")));
        let manifest: WebManifest =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(manifest.url, "https://article.test/static");
    }

    #[test]
    fn missing_web_input_is_classified() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let result = produce_web_manifest(workspace.path(), &id, &[]);
        assert!(matches!(result, Err(WebManifestError::Missing)));
    }

    #[test]
    fn empty_web_url_is_classified() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let result = produce_web_manifest(workspace.path(), &id, &[web_input("  ")]);
        assert!(matches!(result, Err(WebManifestError::Malformed(_))));
    }

    #[test]
    fn web_manifest_error_is_a_distinct_dispatch_class() {
        let missing = PipelineDispatchError::from(WebManifestError::Missing);
        assert!(matches!(
            missing,
            PipelineDispatchError::WebManifest(WebManifestError::Missing)
        ));
        assert!(!matches!(missing, PipelineDispatchError::Engine(_)));
    }

    #[test]
    fn reads_asset_missing_warnings_from_fetch_images_outcome() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        std::fs::write(
            workspace.path().join(format!("fetch_images-{id}.json")),
            serde_json::json!({
                "downloaded": [{"src": "https://cdn.test/a.png", "byte_size": 4}],
                "failed": ["https://cdn.test/missing.png"],
                "warnings": [{"code": "ASSET_MISSING", "message": "https://cdn.test/missing.png"}]
            })
            .to_string(),
        )
        .expect("write");
        let outcome = read_fetch_images_outcome(workspace.path(), &id).expect("read");
        assert_eq!(outcome.downloaded, 1);
        assert_eq!(outcome.failed, vec!["https://cdn.test/missing.png"]);
        assert_eq!(outcome.asset_missing, vec!["https://cdn.test/missing.png"]);
    }

    #[test]
    fn missing_fetch_images_outcome_is_classified() {
        let workspace = tempfile::tempdir().expect("workspace");
        let id = job_id();
        let result = read_fetch_images_outcome(workspace.path(), &id);
        assert!(matches!(result, Err(WebManifestError::Missing)));
    }
}
