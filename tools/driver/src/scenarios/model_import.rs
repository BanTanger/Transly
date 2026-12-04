//! Real model-import scenario: inspect, two-phase copy, receipt, failure gates
//! and managed deletion (`docs/design/16-model-manager.md` §4, §5, §11).
//!
//! Everything runs against temporary directories and the checked-in synthetic
//! GGUF fixtures under `tests/fixtures/gguf/`. No test downloads a weight, no
//! test enables Hunyuan, and the fixture tensors are fixed F32 values chosen to
//! prove the parser, not to translate anything.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

use transly_core::{Digest, Time};
use transly_runtime::catalog::{
    aggregate_hex, Arch, Backend, Catalog, ChatTemplate, FileKind, FileMember, Format,
    HardwareRequirement, License, LicenseDeclaration, Manifest, Origin, OriginKind, Os, Provenance,
    Quant, Role, RuntimeKind, TemplateMode, Thinking,
};
use transly_runtime::model_install::gguf::GgufStructureVerifier;
use transly_runtime::model_install::import::{
    AuthorizedSources, ImportError, ImportSessions, InspectionSummary, InspectOptions,
    LicenseConfirmation, SourceFileInfo,
};
use transly_runtime::model_install::manager::{
    AssetReferences, ManagerConfig, ModelManager, ReferenceProbe,
};
use transly_runtime::model_install::offline;
use transly_runtime::model_install::receipt::StructureVerifier;
use transly_runtime::model_install::{HttpClient, NetworkConfig};

use crate::scenario_registry::{ScenarioDescriptor, ScenarioFn};

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/gguf");
const GIB: u64 = 1 << 30;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "model-import",
        description: "manual GGUF import, offline catalog package, tamper gates and managed deletion",
        run: run as ScenarioFn,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    if arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        println!("usage: transly-driver scenario model-import");
        return Ok(());
    }

    gguf_import_writes_a_receipt_and_deletes_only_the_managed_copy()?;
    catalog_offline_package_installs_and_deletes()?;
    failed_inspections_never_create_an_operation()?;
    a_source_changed_after_inspection_is_refused()?;
    a_tampered_staging_file_is_refused()?;

    println!("model-import: ok");
    Ok(())
}

struct FileSources {
    files: Vec<SourceFileInfo>,
    paths: BTreeMap<String, PathBuf>,
}

impl FileSources {
    fn from_directory(directory: &Path, names: &[&str]) -> Result<Self, String> {
        let mut files = Vec::new();
        let mut paths = BTreeMap::new();
        for name in names {
            let path = directory.join(name);
            let size_bytes = fs::metadata(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?
                .len();
            files.push(SourceFileInfo {
                path: (*name).to_owned(),
                size_bytes,
            });
            paths.insert((*name).to_owned(), path);
        }
        Ok(Self { files, paths })
    }

    fn copy_fixtures(
        directory: &Path,
        names: &[&str],
    ) -> Result<Self, String> {
        let mut paths = Vec::new();
        for name in names {
            let target = directory.join(name);
            fs::copy(fixture(name), &target)
                .map_err(|error| format!("copying {name}: {error}"))?;
            paths.push(((*name).to_owned(), target));
        }
        let mut files = Vec::new();
        let mut map = BTreeMap::new();
        for (name, path) in paths {
            let size_bytes = fs::metadata(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?
                .len();
            files.push(SourceFileInfo {
                path: name.clone(),
                size_bytes,
            });
            map.insert(name, path);
        }
        Ok(Self {
            files,
            paths: map,
        })
    }
}

impl AuthorizedSources for FileSources {
    fn files(&self) -> &[SourceFileInfo] {
        &self.files
    }

    fn open(&self, path: &str) -> Result<Box<dyn Read + Send + '_>, ImportError> {
        let path = self
            .paths
            .get(path)
            .ok_or_else(|| ImportError::SourceChanged {
                path: path.to_owned(),
            })?;
        Ok(Box::new(
            fs::File::open(path).map_err(ImportError::Io)?,
        ))
    }
}

struct NoReferences;

impl ReferenceProbe for NoReferences {
    fn references(
        &self,
        _asset_id: &Uuid,
    ) -> Result<AssetReferences, transly_runtime::model_install::ModelError> {
        Ok(AssetReferences::default())
    }
}

fn embedded_catalog() -> Result<Catalog, String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog/models.json");
    let json = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    Catalog::from_json(&json).map_err(|error| format!("catalog: {error}"))
}

fn fixture(name: &str) -> PathBuf {
    Path::new(FIXTURE_DIR).join(name)
}

fn bundle_verifier() -> Arc<dyn StructureVerifier> {
    Arc::new(GgufStructureVerifier)
}

fn manager(models_root: &Path, catalog: Catalog) -> Result<ModelManager, String> {
    let client = HttpClient::production(&NetworkConfig::default())
        .map_err(|error| format!("http client: {error:?}"))?;
    let config = ManagerConfig::new(client, bundle_verifier());
    ModelManager::new(models_root, Arc::new(catalog), config)
        .map_err(|error| format!("manager: {error}"))
}

/// Deterministic timestamp. Inspection and commit share it, well inside the
/// ten-minute TTL, so the driver does not depend on a clock crate.
fn now() -> Time {
    Time::try_from("2026-12-05T00:00:00.000Z").expect("timestamp")
}

fn confirmation(summary: &InspectionSummary) -> Result<LicenseConfirmation, String> {
    let hex = summary
        .license_text_sha256
        .clone()
        .ok_or("inspection has no license text digest")?;
    Ok(LicenseConfirmation {
        declaration: LicenseDeclaration::PrivateUse,
        license_text_sha256: Digest::of_hex(&hex).map_err(|error| error.to_string())?,
    })
}

fn sha256_file(path: &Path) -> Result<Digest, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).map_err(|error| error.to_string())
}

fn assert_installed(
    manager: &ModelManager,
    outcome: &transly_runtime::model_install::InstallOutcome,
    expected_files: &[(String, Digest)],
) -> Result<(), String> {
    let completed = &outcome.completed;
    let installed = transly_runtime::model_install::installed_dir(
        manager.models_root(),
        completed.asset_id,
    );
    if !installed.is_dir() {
        return Err(format!(
            "installed directory {} is missing",
            installed.display()
        ));
    }
    for (path, sha256) in expected_files {
        let file = installed.join("files").join(path);
        if sha256_file(&file)? != *sha256 {
            return Err(format!("installed member {path} has the wrong digest"));
        }
    }
    let receipt_path = installed.join("receipt.json");
    let receipt = fs::read_to_string(&receipt_path)
        .map_err(|error| format!("{}: {error}", receipt_path.display()))?;
    let receipt: transly_runtime::model_install::Receipt =
        serde_json::from_str(&receipt).map_err(|error| format!("receipt: {error}"))?;
    if receipt.asset_id != completed.asset_id
        || receipt.aggregate_sha256 != completed.aggregate_sha256
    {
        return Err("receipt does not describe the completed installation".to_owned());
    }
    let manifest = fs::read_to_string(installed.join("manifest.json"))
        .map_err(|error| format!("manifest: {error}"))?;
    let manifest: Manifest =
        serde_json::from_str(&manifest).map_err(|error| format!("manifest: {error}"))?;
    manifest.validate().map_err(|error| error.to_string())?;
    if !manager
        .installed()
        .iter()
        .any(|model| model.asset_id == completed.asset_id && model.complete)
    {
        return Err("manager does not list the installation as complete".to_owned());
    }
    Ok(())
}

fn gguf_import_writes_a_receipt_and_deletes_only_the_managed_copy() -> Result<(), String> {
    let temp = TempDir::new().map_err(|error| error.to_string())?;
    let sources_dir = temp.path().join("picked");
    fs::create_dir_all(&sources_dir).map_err(|error| error.to_string())?;
    let source = FileSources::copy_fixtures(
        &sources_dir,
        &["qwen3-tiny-alt.gguf", "user-license.txt"],
    )?;
    let source_bytes: BTreeMap<String, Vec<u8>> = source
        .paths
        .iter()
        .map(|(name, path)| {
            fs::read(path)
                .map(|bytes| (name.clone(), bytes))
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .collect::<Result<_, _>>()?;

    let catalog = embedded_catalog()?;
    let manager = manager(&temp.path().join("models"), catalog)?;

    let mut sessions = ImportSessions::new();
    let catalog = manager.catalog();
    let inspection = sessions
        .inspect_gguf(catalog, &source, &InspectOptions::default(), now())
        .map_err(|error| format!("inspect: {} {}", error.code(), error))?;
    if inspection.summary.matched_catalog_id.is_some() {
        return Err("the synthetic fixture must not match a published entry".to_owned());
    }
    let operation_id = Uuid::now_v7();
    let reservation = manager
        .reserve_import(operation_id, &inspection.manifest.id, &inspection.manifest)
        .map_err(|error| format!("reserve: {error}"))?;
    let staged = sessions
        .commit(
            operation_id,
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary)?),
            &temp.path().join("models").join("staging"),
            now(),
        )
        .map_err(|error| format!("commit: {} {}", error.code(), error))?;
    let expected: Vec<(String, Digest)> = staged
        .files
        .iter()
        .map(|file| (file.path.clone(), file.sha256.clone()))
        .collect();
    let outcome = ModelManager::install_staged(reservation, staged.into_staged_install())
        .map_err(|error| format!("install: {error}"))?;
    assert_installed(&manager, &outcome, &expected)?;

    // Removing the managed copy must leave the picked files alone.
    let references = NoReferences;
    let plan = manager
        .remove_plan(&outcome.completed.asset_id, &references)
        .map_err(|error| format!("remove plan: {error}"))?;
    manager
        .remove(&plan.confirmation_token, &references)
        .map_err(|error| format!("remove: {error}"))?;
    if manager
        .installed()
        .iter()
        .any(|model| model.asset_id == outcome.completed.asset_id)
    {
        return Err("removed installation is still listed".to_owned());
    }
    for (name, path) in &source.paths {
        let current = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if current != source_bytes[name] {
            return Err(format!("managed deletion changed the source file {name}"));
        }
    }
    Ok(())
}

fn catalog_offline_package_installs_and_deletes() -> Result<(), String> {
    let temp = TempDir::new().map_err(|error| error.to_string())?;
    let (manifest, members) = offline_fixture_manifest()?;
    let package_dir = temp.path().join("package");
    fs::create_dir_all(&package_dir).map_err(|error| error.to_string())?;
    for (name, bytes) in &members {
        fs::write(package_dir.join(name), bytes).map_err(|error| error.to_string())?;
    }
    let package = FileSources::from_directory(
        &package_dir,
        &members
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
    )?;
    let catalog = Catalog::from_json(
        &serde_json::to_string(&vec![manifest]).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("catalog: {error}"))?;
    let manager = manager(&temp.path().join("models"), catalog)?;

    let mut sessions = ImportSessions::new();
    let inspection = offline::inspect_offline(
        &mut sessions,
        manager.catalog(),
        "fixture-offline",
        &package,
        now(),
    )
    .map_err(|error| format!("offline inspect: {} {}", error.code(), error))?;
    let operation_id = Uuid::now_v7();
    let reservation = manager
        .reserve_import(operation_id, &inspection.manifest.id, &inspection.manifest)
        .map_err(|error| format!("reserve: {error}"))?;
    let staged = sessions
        .commit(
            operation_id,
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary)?),
            &temp.path().join("models").join("staging"),
            now(),
        )
        .map_err(|error| format!("commit: {} {}", error.code(), error))?;
    let expected: Vec<(String, Digest)> = staged
        .files
        .iter()
        .map(|file| (file.path.clone(), file.sha256.clone()))
        .collect();
    let outcome = ModelManager::install_staged(reservation, staged.into_staged_install())
        .map_err(|error| format!("install: {error}"))?;
    assert_installed(&manager, &outcome, &expected)?;

    let references = NoReferences;
    let plan = manager
        .remove_plan(&outcome.completed.asset_id, &references)
        .map_err(|error| format!("remove plan: {error}"))?;
    manager
        .remove(&plan.confirmation_token, &references)
        .map_err(|error| format!("remove: {error}"))?;
    for (name, bytes) in &members {
        if &fs::read(package_dir.join(name)).map_err(|error| error.to_string())? != bytes {
            return Err(format!("managed deletion changed the package file {name}"));
        }
    }
    Ok(())
}

fn failed_inspections_never_create_an_operation() -> Result<(), String> {
    let temp = TempDir::new().map_err(|error| error.to_string())?;
    let catalog = embedded_catalog()?;
    let manager = manager(&temp.path().join("models"), catalog)?;
    let mut sessions = ImportSessions::new();

    let missing_split = FileSources::copy_fixtures(
        &{
            let directory = temp.path().join("split");
            fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
            directory
        },
        &["bad-split-00001-of-00003.gguf", "user-license.txt"],
    )?;
    let error = sessions
        .inspect_gguf(manager.catalog(), &missing_split, &InspectOptions::default(), now())
        .expect_err("missing split must fail");
    if error.code() != "INCOMPLETE_SHARDS" {
        return Err(format!(
            "missing split produced {} instead of INCOMPLETE_SHARDS",
            error.code()
        ));
    }

    let template_dir = temp.path().join("template");
    fs::create_dir_all(&template_dir).map_err(|error| error.to_string())?;
    let unknown_template = FileSources::copy_fixtures(
        &template_dir,
        &["unknown-template.gguf", "user-license.txt"],
    )?;
    let error = sessions
        .inspect_gguf(
            manager.catalog(),
            &unknown_template,
            &InspectOptions::default(),
            now(),
        )
        .expect_err("unknown template must fail");
    if error.code() != "TEMPLATE_UNSUPPORTED" {
        return Err(format!(
            "unknown template produced {} instead of TEMPLATE_UNSUPPORTED",
            error.code()
        ));
    }

    if !manager.operations().is_empty() {
        return Err("a failed inspection created an operation".to_owned());
    }
    if manager.installed().iter().any(|model| model.complete) {
        return Err("a failed inspection installed a model".to_owned());
    }
    Ok(())
}

fn a_source_changed_after_inspection_is_refused() -> Result<(), String> {
    let temp = TempDir::new().map_err(|error| error.to_string())?;
    let source_dir = temp.path().join("picked");
    fs::create_dir_all(&source_dir).map_err(|error| error.to_string())?;
    let source = FileSources::copy_fixtures(
        &source_dir,
        &["qwen3-tiny-alt.gguf", "user-license.txt"],
    )?;
    let catalog = embedded_catalog()?;
    let manager = manager(&temp.path().join("models"), catalog)?;
    let mut sessions = ImportSessions::new();
    let inspection = sessions
        .inspect_gguf(
            manager.catalog(),
            &source,
            &InspectOptions::default(),
            now(),
        )
        .map_err(|error| format!("inspect: {error}"))?;

    let shard = &source.paths["qwen3-tiny-alt.gguf"];
    let mut bytes = fs::read(shard).map_err(|error| error.to_string())?;
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(shard, bytes).map_err(|error| error.to_string())?;

    let operation_id = Uuid::now_v7();
    let reservation = manager
        .reserve_import(operation_id, &inspection.manifest.id, &inspection.manifest)
        .map_err(|error| format!("reserve: {error}"))?;
    let error = sessions
        .commit(
            operation_id,
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary)?),
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect_err("changed source must fail the copy");
    let mapped = transly_runtime::model_install::ModelError::from_import_code(
        error.code(),
        error.to_string(),
    );
    manager
        .fail_import(operation_id, &mapped)
        .map_err(|error| format!("fail import: {error}"))?;
    drop(reservation);
    if error.code() != "CHECKSUM_MISMATCH" && error.code() != "SOURCE_CHANGED" {
        return Err(format!(
            "changed source produced {} instead of a source failure",
            error.code()
        ));
    }
    if manager.installed().iter().any(|model| model.complete) {
        return Err("a changed source installed a model".to_owned());
    }
    Ok(())
}

fn a_tampered_staging_file_is_refused() -> Result<(), String> {
    let temp = TempDir::new().map_err(|error| error.to_string())?;
    let source_dir = temp.path().join("picked");
    fs::create_dir_all(&source_dir).map_err(|error| error.to_string())?;
    let source = FileSources::copy_fixtures(
        &source_dir,
        &["qwen3-tiny-alt.gguf", "user-license.txt"],
    )?;
    let catalog = embedded_catalog()?;
    let manager = manager(&temp.path().join("models"), catalog)?;
    let mut sessions = ImportSessions::new();
    let inspection = sessions
        .inspect_gguf(
            manager.catalog(),
            &source,
            &InspectOptions::default(),
            now(),
        )
        .map_err(|error| format!("inspect: {error}"))?;
    let operation_id = Uuid::now_v7();
    let reservation = manager
        .reserve_import(operation_id, &inspection.manifest.id, &inspection.manifest)
        .map_err(|error| format!("reserve: {error}"))?;
    let staged = sessions
        .commit(
            operation_id,
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary)?),
            &temp.path().join("models").join("staging"),
            now(),
        )
        .map_err(|error| format!("commit: {error}"))?;

    // Flip a byte in the staged copy after the import module verified it. The
    // manager's boundary re-hash must catch it before any receipt exists.
    let target = staged.staging_dir.join("files").join("qwen3-tiny-alt.gguf");
    let mut bytes = fs::read(&target).map_err(|error| error.to_string())?;
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&target, bytes).map_err(|error| error.to_string())?;

    let error = ModelManager::install_staged(reservation, staged.into_staged_install())
        .expect_err("tampered staging must fail");
    if error.code() != "CHECKSUM_MISMATCH" {
        return Err(format!(
            "tampered staging produced {} instead of CHECKSUM_MISMATCH",
            error.code()
        ));
    }
    if manager.installed().iter().any(|model| model.complete) {
        return Err("a tampered staging file installed a model".to_owned());
    }
    Ok(())
}

fn offline_fixture_manifest() -> Result<(Manifest, Vec<(String, Vec<u8>)>), String> {
    let config = br#"{"model_type":"fixture","hidden_size":8}"#.to_vec();
    let license = b"Fixture license for the driver offline package.\n".to_vec();
    let files = vec![
        file_member("LICENSE", &license, FileKind::License, 1, 1),
        file_member("config.json", &config, FileKind::Config, 1, 1),
    ];
    let size_bytes = files.iter().map(|member| member.size_bytes).sum();
    let license_sha = digest_bytes(&license);
    let manifest = Manifest {
        schema_version: 1,
        id: "fixture-offline".to_owned(),
        family: "Fixture OCR".to_owned(),
        role: Role::Ocr,
        origin: Origin {
            kind: OriginKind::Local,
            repo: None,
            revision: aggregate_hex(&files),
            provenance: Provenance::Catalog,
        },
        architecture: "vision-encoder-decoder".to_owned(),
        runtime: RuntimeKind::Onnxruntime,
        runtime_build: "onnxruntime-1.20.1".to_owned(),
        format: Format::Onnx,
        quant: Quant::Int8,
        aggregate_sha256: Digest::of_hex(&aggregate_hex(&files)).map_err(|error| error)?,
        files,
        size_bytes,
        license: License {
            code_id: "LicenseRef-CTD-PrivateUse".to_owned(),
            weights_id: "LicenseRef-CTD-PrivateUse".to_owned(),
            text_path: "LICENSE".to_owned(),
            text_sha256: license_sha,
            source_url: "https://example.invalid/fixture-license".to_owned(),
            requires_acceptance: true,
            restrictions: vec!["private use only".to_owned()],
        },
        minimum_hardware: vec![HardwareRequirement {
            os: Os::Macos,
            arch: Arch::Aarch64,
            backend: Backend::Cpu,
            ram_bytes: 4 * GIB,
            available_ram_bytes: 2 * GIB,
            device_budget_bytes: 0,
            ctx_limit: 0,
            cpu_features: Vec::new(),
        }],
        chat_template: ChatTemplate {
            mode: TemplateMode::None,
            template_id: None,
            sha256: None,
            thinking: Thinking::NotApplicable,
            max_context_tokens: 0,
        },
        entrypoint: "config.json".to_owned(),
        dependencies: Vec::new(),
    };
    manifest.validate().map_err(|error| error.to_string())?;
    Ok((
        manifest,
        vec![("config.json".to_owned(), config), ("LICENSE".to_owned(), license)],
    ))
}

fn file_member(
    path: &str,
    bytes: &[u8],
    kind: FileKind,
    shard_index: u32,
    shard_count: u32,
) -> FileMember {
    FileMember {
        path: path.to_owned(),
        kind,
        sha256: digest_bytes(bytes),
        size_bytes: bytes.len() as u64,
        shard_index,
        shard_count,
        sources: Vec::new(),
    }
}

fn digest_bytes(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).expect("sha256")
}
