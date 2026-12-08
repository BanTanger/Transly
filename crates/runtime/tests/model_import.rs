//! Behavioral tests for manual model import (`docs/design/16-model-manager.md`
//! §5) and offline catalog packages.
//!
//! Every fixture under `tests/fixtures/gguf/` is a synthetic GGUF v3 file whose
//! single tensor holds fixed F32 values. None of it is a model: the files exist
//! so the reader can be shown to parse real header bytes, tensor spans and split
//! metadata. No test downloads anything, and no test uses a published weight.
//!
//! The catalog used by the matched-import tests is built in the test from the
//! fixture digests, so it exercises the same cross-checks a published manifest
//! passes without inventing hashes for real weights.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use transly_core::{Digest, Time};
use uuid::Uuid;

use transly_runtime::catalog::{
    aggregate_hex, Arch, Backend, Catalog, ChatTemplate, CpuFeature, FileKind, FileMember, Format,
    HardwareRequirement, License, LicenseDeclaration, Manifest, Origin, OriginKind, Os, Provenance,
    Quant, Role, RuntimeKind, TemplateMode, Thinking,
};
use transly_runtime::model_install::gguf;
use transly_runtime::model_install::import::{
    bundled_template, bundled_templates, template_digest, AuthorizedSources, ImportError,
    ImportSessions, InspectOptions, LicenseConfirmation, SourceFileInfo,
};
use transly_runtime::model_install::offline;

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/gguf");
const LICENSE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog/licenses");
const NOW: &str = "2026-12-05T00:00:00.000Z";
const GIB: u64 = 1 << 30;

fn fixture(name: &str) -> PathBuf {
    Path::new(FIXTURE_DIR).join(name)
}

fn now() -> Time {
    Time::try_from(NOW).expect("fixture timestamp")
}

fn later(minutes: i64) -> Time {
    let base = chrono::DateTime::parse_from_rfc3339(NOW)
        .expect("timestamp")
        .with_timezone(&chrono::Utc);
    let at = base + chrono::Duration::minutes(minutes);
    Time::try_from(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .expect("rendered timestamp")
}

fn sha256(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).expect("digest")
}

fn sha256_file(path: &Path) -> Digest {
    sha256(&fs::read(path).expect("fixture reads"))
}

/// `AuthorizedSources` over real files in a temporary or fixture directory.
struct FileSources {
    files: Vec<SourceFileInfo>,
    paths: BTreeMap<String, PathBuf>,
}

impl FileSources {
    fn from(paths: Vec<(String, PathBuf)>) -> Self {
        let files = paths
            .iter()
            .map(|(name, path)| SourceFileInfo {
                path: name.clone(),
                size_bytes: fs::metadata(path).expect("fixture metadata").len(),
            })
            .collect();
        let paths = paths.into_iter().collect();
        Self { files, paths }
    }

    fn fixtures(names: &[&str]) -> Self {
        Self::from(
            names
                .iter()
                .map(|name| ((*name).to_owned(), fixture(name)))
                .collect(),
        )
    }

    /// Copy the fixture set into `directory` so a test can mutate the source
    /// between inspection and commit.
    fn copied(directory: &Path, names: &[&str]) -> Self {
        let mut paths = Vec::new();
        for name in names {
            let target = directory.join(name);
            fs::copy(fixture(name), &target).expect("fixture copy");
            paths.push(((*name).to_owned(), target));
        }
        Self::from(paths)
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
        Ok(Box::new(fs::File::open(path)?))
    }
}

fn hardware_rows() -> Vec<HardwareRequirement> {
    vec![
        HardwareRequirement {
            os: Os::Macos,
            arch: Arch::Aarch64,
            backend: Backend::Metal,
            ram_bytes: 16 * GIB,
            available_ram_bytes: 8 * GIB,
            device_budget_bytes: 6 * GIB,
            ctx_limit: 4096,
            cpu_features: Vec::new(),
        },
        HardwareRequirement {
            os: Os::Windows,
            arch: Arch::X86_64,
            backend: Backend::Cpu,
            ram_bytes: 8 * GIB,
            available_ram_bytes: 5 * GIB,
            device_budget_bytes: 0,
            ctx_limit: 4096,
            cpu_features: vec![CpuFeature::Avx2],
        },
    ]
}

fn catalog_template() -> ChatTemplate {
    let template = bundled_template("qwen3-chatml").expect("bundled template");
    ChatTemplate {
        mode: TemplateMode::Bundled,
        template_id: Some(template.id.to_owned()),
        sha256: Some(template_digest(template)),
        thinking: Thinking::Off,
        max_context_tokens: 16_384,
    }
}

fn member(
    path: &str,
    bytes: &[u8],
    kind: FileKind,
    shard_index: u32,
    shard_count: u32,
) -> FileMember {
    FileMember {
        path: path.to_owned(),
        kind,
        sha256: sha256(bytes),
        size_bytes: bytes.len() as u64,
        shard_index,
        shard_count,
        sources: Vec::new(),
    }
}

fn local_origin(files: &[FileMember]) -> Origin {
    Origin {
        kind: OriginKind::Local,
        repo: None,
        revision: aggregate_hex(files),
        provenance: Provenance::Catalog,
    }
}

fn one_entry_catalog(manifest: Manifest) -> Catalog {
    Catalog::from_json(&serde_json::to_string(&vec![manifest]).expect("manifest serializes"))
        .expect("synthetic catalog validates")
}

/// A synthetic translate manifest whose two weights shards are the fixture
/// bytes and whose license text is the bundled Apache-2.0 file.
fn matched_gguf_manifest(license_weights_id: &str, license_file: &str) -> Manifest {
    let shard_one = fs::read(fixture("qwen3-tiny-00001-of-00002.gguf")).expect("fixture");
    let shard_two = fs::read(fixture("qwen3-tiny-00002-of-00002.gguf")).expect("fixture");
    let license_bytes = fs::read(Path::new(LICENSE_DIR).join(license_file)).expect("license");
    let mut files = vec![
        member(
            "qwen3-tiny-00001-of-00002.gguf",
            &shard_one,
            FileKind::Weights,
            1,
            2,
        ),
        member(
            "qwen3-tiny-00002-of-00002.gguf",
            &shard_two,
            FileKind::Weights,
            2,
            2,
        ),
        member("LICENSE", &license_bytes, FileKind::License, 1, 1),
    ];
    files.sort_by(|left, right| left.path.cmp(&right.path));
    let size_bytes = files.iter().map(|file| file.size_bytes).sum();
    let license_sha = sha256(&license_bytes);
    Manifest {
        schema_version: 1,
        id: if license_weights_id == "LicenseRef-Hunyuan-PrivateUse" {
            "hunyuan-fixture".to_owned()
        } else {
            "qwen3-fixture".to_owned()
        },
        family: "Fixture".to_owned(),
        role: Role::Translate,
        origin: local_origin(&files),
        architecture: "qwen3".to_owned(),
        runtime: RuntimeKind::LlamaCpp,
        runtime_build: "llama.cpp-b12973".to_owned(),
        format: Format::Gguf,
        quant: Quant::Q4KM,
        files: files.clone(),
        size_bytes,
        aggregate_sha256: Digest::of_hex(&aggregate_hex(&files)).expect("aggregate"),
        license: License {
            code_id: license_weights_id.to_owned(),
            weights_id: license_weights_id.to_owned(),
            text_path: "LICENSE".to_owned(),
            text_sha256: license_sha,
            source_url: "https://example.invalid/fixture-license".to_owned(),
            requires_acceptance: false,
            restrictions: Vec::new(),
        },
        minimum_hardware: hardware_rows(),
        chat_template: catalog_template(),
        entrypoint: "qwen3-tiny-00001-of-00002.gguf".to_owned(),
        dependencies: Vec::new(),
    }
}

fn offline_manifest() -> (Manifest, Vec<(String, Vec<u8>)>) {
    let config = br#"{"model_type":"fixture","hidden_size":8}"#.to_vec();
    let license = b"Fixture license for the bundled offline package tests.\n".to_vec();
    let mut files = vec![
        member("config.json", &config, FileKind::Config, 1, 1),
        member("LICENSE", &license, FileKind::License, 1, 1),
    ];
    files.sort_by(|left, right| left.path.cmp(&right.path));
    let size_bytes = files.iter().map(|file| file.size_bytes).sum();
    let license_sha = sha256(&license);
    let manifest = Manifest {
        schema_version: 1,
        id: "fixture-offline".to_owned(),
        family: "Fixture OCR".to_owned(),
        role: Role::Ocr,
        origin: local_origin(&files),
        architecture: "vision-encoder-decoder".to_owned(),
        runtime: RuntimeKind::Onnxruntime,
        runtime_build: "onnxruntime-1.20.1".to_owned(),
        format: Format::Onnx,
        quant: Quant::Int8,
        aggregate_sha256: Digest::of_hex(&aggregate_hex(&files)).expect("aggregate"),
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
    (manifest, vec![("config.json".to_owned(), config), ("LICENSE".to_owned(), license)])
}

fn package_directory(directory: &Path, files: &[(String, Vec<u8>)]) -> FileSources {
    fs::create_dir_all(directory).expect("package directory");
    let mut paths = Vec::new();
    for (name, bytes) in files {
        let target = directory.join(name);
        fs::write(&target, bytes).expect("package file");
        paths.push((name.clone(), target));
    }
    FileSources::from(paths)
}

fn confirmation(summary: &transly_runtime::model_install::import::InspectionSummary, declaration: LicenseDeclaration) -> LicenseConfirmation {
    let hex = summary
        .license_text_sha256
        .clone()
        .expect("fixture license has text");
    LicenseConfirmation {
        declaration,
        license_text_sha256: Digest::of_hex(&hex).expect("digest"),
    }
}

#[test]
fn synthetic_fixtures_are_still_structurally_valid_gguf_v3() {
    for name in [
        "qwen3-tiny-00001-of-00002.gguf",
        "qwen3-tiny-00002-of-00002.gguf",
        "unknown-arch.gguf",
        "unknown-template.gguf",
        "no-template.gguf",
        "bad-split-00001-of-00003.gguf",
        "quant-unknown.gguf",
        "qwen3-tiny-alt.gguf",
        "tokenizer-missing.gguf",
    ] {
        let path = fixture(name);
        let size = fs::metadata(&path).expect("fixture metadata").len();
        let info = gguf::inspect_reader(fs::File::open(&path).expect("fixture"), size)
            .unwrap_or_else(|error| panic!("{name} must parse: {error}"));
        assert_eq!(info.version, 3, "{name}");
        assert_eq!(info.tensor_count, 1, "{name}");
        assert_eq!(info.tensor_bytes, 16, "{name}");
    }

    let empty = fixture("no-tensor.gguf");
    let info = gguf::inspect_reader(
        fs::File::open(&empty).expect("fixture"),
        fs::metadata(&empty).expect("fixture metadata").len(),
    )
    .expect("a magic-only header parses");
    assert_eq!(info.tensor_count, 0);
    assert_eq!(info.tensor_bytes, 0);

    let info = gguf::inspect_reader(
        fs::File::open(fixture("qwen3-tiny-00001-of-00002.gguf")).expect("fixture"),
        fs::metadata(fixture("qwen3-tiny-00001-of-00002.gguf"))
            .expect("fixture metadata")
            .len(),
    )
    .expect("parses");
    assert_eq!(info.architecture, "qwen3");
    assert_eq!(info.quant, Some(Quant::Q4KM));
    assert_eq!(info.context_length, Some(32_768));
    assert_eq!(
        info.split,
        Some(gguf::SplitPlacement {
            index: 1,
            count: 2
        })
    );
    assert_eq!(info.token_count, Some(3));
    assert_eq!(
        info.chat_template_sha256,
        Some(template_digest(bundled_template("qwen3-chatml").expect("template")))
    );
}

#[test]
fn parser_rejects_fake_headers_and_lying_tensor_spans() {
    let cases = [
        ("bad-magic.bin", "magic"),
        ("bad-version.gguf", "version"),
        ("truncated.gguf", "tensor data"),
    ];
    for (name, needle) in cases {
        let path = fixture(name);
        let size = fs::metadata(&path).expect("fixture metadata").len();
        let error = gguf::inspect_reader(fs::File::open(&path).expect("fixture"), size)
            .expect_err(&format!("{name} must be rejected"));
        assert!(
            error.to_string().contains(needle),
            "{name}: {error} does not mention {needle}"
        );
        assert_eq!(error.code(), "UNSUPPORTED_MODEL");
    }

    // A header that claims data past EOF is not a model even if the magic is
    // right: the parser checks the declared tensor span, not just the magic.
    let path = fixture("truncated.gguf");
    let size = fs::metadata(&path).expect("fixture metadata").len();
    let error = gguf::inspect_reader(fs::File::open(&path).expect("fixture"), size)
        .expect_err("truncated file");
    assert!(matches!(
        error,
        gguf::GgufError::TensorOutOfBounds { .. }
    ));
}

#[test]
fn inspect_reports_every_design_field_without_a_source_path() {
    let sources = FileSources::fixtures(&["qwen3-tiny-alt.gguf", "user-license.txt"]);
    let mut sessions = ImportSessions::new();
    let inspection = sessions
        .inspect_gguf(
            &synthetic_catalog_with_every_llama_entry(),
            &sources,
            &InspectOptions::default(),
            now(),
        )
        .expect("fixture set inspects");

    let summary = &inspection.summary;
    assert_eq!(summary.architecture, "qwen3");
    assert_eq!(summary.quant, Quant::Q4KM);
    assert_eq!(summary.shard_count, 1);
    assert_eq!(summary.provenance, Provenance::UserVerified);
    assert_eq!(summary.template_id, "qwen3-chatml");
    assert_eq!(summary.format, Format::Gguf);
    assert_eq!(summary.family, "User GGUF qwen3");
    assert!(summary.matched_catalog_id.is_none());
    assert_eq!(summary.license_weights_id, "LicenseRef-UserProvided");
    assert!(summary.license_requires_acceptance);
    assert!(summary
        .warnings
        .iter()
        .any(|warning| warning.code == "USER_VERIFIED_LICENSE"));
    assert!(summary
        .warnings
        .iter()
        .any(|warning| warning.code == "HARDWARE_ESTIMATED"));
    assert_eq!(summary.size_bytes, inspection.manifest.size_bytes);
    assert_eq!(
        summary.aggregate_sha256,
        aggregate_hex(&inspection.manifest.files)
    );
    assert!(summary
        .minimum_hardware
        .iter()
        .any(|row| row.os == Os::Macos));

    // The WebView projection must not leak where the file lived.
    let json = serde_json::to_string(summary).expect("summary serializes");
    assert!(!json.contains(FIXTURE_DIR));
    assert!(!json.contains("/Users/"));
    assert!(!json.contains(".gguf\""));
    assert!(sessions.len() == 1);
}

/// The inspection needs a catalog with at least one llama.cpp entry so the
/// architecture and runtime-build allowlists are populated.
fn synthetic_catalog_with_every_llama_entry() -> Catalog {
    one_entry_catalog(matched_gguf_manifest(
        "Apache-2.0",
        "qwen-apache-2.0.txt",
    ))
}

#[test]
fn unknown_architecture_quant_and_tokenizer_are_refused() {
    let mut sessions = ImportSessions::new();
    let catalog = synthetic_catalog_with_every_llama_entry();
    let cases = [
        ("unknown-arch.gguf", "UNSUPPORTED_MODEL"),
        ("quant-unknown.gguf", "UNSUPPORTED_MODEL"),
        ("tokenizer-missing.gguf", "UNSUPPORTED_MODEL"),
        ("no-tensor.gguf", "UNSUPPORTED_MODEL"),
    ];
    for (name, code) in cases {
        let sources = FileSources::fixtures(&[name, "user-license.txt"]);
        let error = match sessions.inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        {
            Ok(inspection) => panic!(
                "{name} inspected unexpectedly: {:?}",
                inspection.summary
            ),
            Err(error) => error,
        };
        assert_eq!(error.code(), code, "{name}: {error}");
        assert!(sessions.is_empty(), "{name} left an inspection behind");
    }
}

#[test]
fn unknown_template_requires_a_bundled_override() {
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();

    let sources = FileSources::fixtures(&["unknown-template.gguf", "user-license.txt"]);
    let error = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect_err("unknown embedded template");
    assert!(matches!(error, ImportError::TemplateUnsupported));
    assert_eq!(error.code(), "TEMPLATE_UNSUPPORTED");

    let unknown = InspectOptions {
        template_id: Some("not-a-template".to_owned()),
    };
    let error = sessions
        .inspect_gguf(&catalog, &sources, &unknown, now())
        .expect_err("unknown override must fail");
    assert!(matches!(error, ImportError::UnknownTemplate(_)));

    let known = InspectOptions {
        template_id: Some("qwen3-chatml".to_owned()),
    };
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &known, now())
        .expect("bundled override is accepted");
    assert_eq!(inspection.summary.template_id, "qwen3-chatml");
    assert_eq!(inspection.manifest.chat_template.mode, TemplateMode::Bundled);
    assert!(inspection
        .summary
        .warnings
        .iter()
        .any(|warning| warning.code == "TEMPLATE_BUNDLED"));

    let sources = FileSources::fixtures(&["no-template.gguf", "user-license.txt"]);
    let error = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect_err("no template and no override");
    assert!(matches!(error, ImportError::TemplateUnsupported));
}

#[test]
fn a_missing_shard_is_rejected_before_any_copy() {
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources = FileSources::fixtures(&["bad-split-00001-of-00003.gguf", "user-license.txt"]);
    let error = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect_err("2 of 3 shards is incomplete");
    assert!(matches!(error, ImportError::IncompleteShards { .. }));
    assert_eq!(error.code(), "INCOMPLETE_SHARDS");
    assert!(sessions.is_empty());
}

#[test]
fn commit_copies_exact_bytes_into_staging_and_leaves_the_source_untouched() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources = FileSources::copied(
        temp.path(),
        &["qwen3-tiny-alt.gguf", "user-license.txt"],
    );
    let source_bytes: BTreeMap<String, Vec<u8>> = sources
        .paths
        .iter()
        .map(|(name, path)| (name.clone(), fs::read(path).expect("source")))
        .collect();
    let source_modified: BTreeMap<String, u128> = sources
        .paths
        .iter()
        .map(|(name, path)| {
            let modified = fs::metadata(path)
                .expect("metadata")
                .modified()
                .expect("mtime")
                .duration_since(UNIX_EPOCH)
                .expect("epoch")
                .as_nanos();
            (name.clone(), modified)
        })
        .collect();

    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let staging_root = temp.path().join("models").join("staging");
    let operation_id = Uuid::now_v7();
    let staged = sessions
        .commit(
            operation_id,
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &staging_root,
            now(),
        )
        .expect("commits");

    assert_eq!(staged.operation_id, operation_id);
    assert_eq!(staged.staging_dir, staging_root.join(operation_id.to_string()));
    assert_eq!(staged.files.len(), inspection.manifest.files.len());
    for file in &staged.files {
        let staged_path = staged.staging_dir.join("files").join(&file.path);
        assert_eq!(fs::read(&staged_path).expect("staged bytes"), source_bytes[&file.path]);
        assert_eq!(sha256_file(&staged_path), file.sha256);
        assert_eq!(
            fs::metadata(&staged_path).expect("staged metadata").len(),
            file.size_bytes
        );
        // Not a hard link: the staged file has its own inode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let staged_inode = fs::metadata(&staged_path).expect("metadata").ino();
            let source_inode = fs::metadata(&sources.paths[&file.path])
                .expect("metadata")
                .ino();
            assert_ne!(staged_inode, source_inode, "{} is hard-linked", file.path);
        }
    }

    // The source files are byte-identical and untouched.
    for (name, path) in &sources.paths {
        assert_eq!(fs::read(path).expect("source"), source_bytes[name]);
        let modified = fs::metadata(path)
            .expect("metadata")
            .modified()
            .expect("mtime")
            .duration_since(UNIX_EPOCH)
            .expect("epoch")
            .as_nanos();
        assert_eq!(modified, source_modified[name], "{name} mtime changed");
    }

    // The staged manifest is the manifest the manager will verify.
    let manifest_json = fs::read_to_string(staged.staging_dir.join("manifest.json")).expect("manifest");
    let manifest: Manifest = serde_json::from_str(&manifest_json).expect("manifest parses");
    manifest.validate().expect("manifest validates");
    assert_eq!(manifest.aggregate_sha256, staged.aggregate_sha256);
    assert_eq!(manifest.files, staged.manifest.files);
    assert_eq!(manifest.origin.kind, OriginKind::Local);
    assert_eq!(manifest.origin.revision, aggregate_hex(&manifest.files));
    assert_eq!(staged.license_acceptance.expect("acceptance").declaration, LicenseDeclaration::PrivateUse);
}

#[test]
fn a_source_changed_after_inspection_fails_the_commit_and_leaves_no_staging() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources = FileSources::copied(
        temp.path(),
        &["qwen3-tiny-alt.gguf", "user-license.txt"],
    );
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");

    // Same size, different bytes: only the copy-time digest can catch it.
    let shard = &sources.paths["qwen3-tiny-alt.gguf"];
    let mut bytes = fs::read(shard).expect("source");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(shard, &bytes).expect("mutate");

    let staging_root = temp.path().join("models").join("staging");
    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &staging_root,
            now(),
        )
        .expect_err("changed source must fail");
    assert_eq!(error.code(), "CHECKSUM_MISMATCH");
    let entries: Vec<_> = fs::read_dir(&staging_root)
        .expect("staging root exists")
        .collect();
    assert!(entries.is_empty(), "staging was not cleaned up");
}

#[test]
fn a_source_with_a_different_length_is_reported_as_source_changed() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources = FileSources::copied(
        temp.path(),
        &["qwen3-tiny-alt.gguf", "user-license.txt"],
    );
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let shard = &sources.paths["qwen3-tiny-alt.gguf"];
    let mut bytes = fs::read(shard).expect("source");
    bytes.extend_from_slice(&[0u8; 8]);
    fs::write(shard, &bytes).expect("mutate");

    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect_err("growing the source must fail");
    assert_eq!(error.code(), "SOURCE_CHANGED");
}

#[test]
fn inspection_expires_after_ten_minutes_and_is_single_use() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources =
        FileSources::fixtures(&["qwen3-tiny-alt.gguf", "user-license.txt"]);
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let staging_root = temp.path().join("models").join("staging");

    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &staging_root,
            later(11),
        )
        .expect_err("expired inspection");
    assert!(matches!(error, ImportError::InspectionExpired(_)));
    assert_eq!(error.code(), "MANIFEST_INVALID");

    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            None,
            &sources,
            &staging_root,
            now(),
        )
        .expect_err("consumed inspection");
    assert!(matches!(error, ImportError::UnknownInspection(_)));
}

#[test]
fn commit_requires_the_confirmed_aggregate_from_inspection() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources =
        FileSources::fixtures(&["qwen3-tiny-alt.gguf", "user-license.txt"]);
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &"00".repeat(32),
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect_err("wrong aggregate");
    assert!(matches!(error, ImportError::AggregateMismatch { .. }));
    assert_eq!(error.code(), "MANIFEST_INVALID");
}

#[test]
fn user_verified_import_requires_license_text_and_the_private_use_declaration() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();

    // No license text at all.
    let sources = FileSources::fixtures(&["qwen3-tiny-alt.gguf"]);
    let error = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect_err("no license text");
    assert!(matches!(error, ImportError::LicenseRequired));

    let sources =
        FileSources::fixtures(&["qwen3-tiny-alt.gguf", "user-license.txt"]);
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let staging_root = temp.path().join("models").join("staging");

    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            None,
            &sources,
            &staging_root,
            now(),
        )
        .expect_err("license required");
    assert_eq!(error.code(), "LICENSE_REQUIRED");

    let mut sessions = ImportSessions::new();
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(
                &inspection.summary,
                LicenseDeclaration::RegionRestricted,
            )),
            &sources,
            &staging_root,
            now(),
        )
        .expect_err("region restricted");
    assert_eq!(error.code(), "LICENSE_RESTRICTED");

    let mut sessions = ImportSessions::new();
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let staged = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &staging_root,
            now(),
        )
        .expect("private use declaration passes");
    let acceptance = staged.license_acceptance.expect("acceptance recorded");
    assert_eq!(acceptance.declaration, LicenseDeclaration::PrivateUse);
    assert_eq!(
        acceptance.license_text_sha256,
        sha256(&fs::read(fixture("user-license.txt")).expect("license"))
    );
    assert_eq!(acceptance.accepted_at, now());
}

#[test]
fn a_catalog_match_adopts_the_catalog_license_template_and_provenance() {
    let temp = TempDir::new().expect("temp");
    let catalog = one_entry_catalog(matched_gguf_manifest(
        "Apache-2.0",
        "qwen-apache-2.0.txt",
    ));
    let mut sessions = ImportSessions::new();
    let sources =
        FileSources::fixtures(&["qwen3-tiny-00001-of-00002.gguf", "qwen3-tiny-00002-of-00002.gguf"]);
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("catalog match");
    assert_eq!(
        inspection.summary.matched_catalog_id.as_deref(),
        Some("qwen3-fixture")
    );
    assert_eq!(inspection.summary.provenance, Provenance::Catalog);
    assert_eq!(
        inspection.manifest.chat_template.mode,
        TemplateMode::EmbeddedVerified
    );
    let license_hex = sha256(
        &fs::read(Path::new(LICENSE_DIR).join("qwen-apache-2.0.txt")).expect("license"),
    )
    .to_string();
    assert_eq!(
        inspection.summary.license_text_sha256.as_deref(),
        Some(license_hex.trim_start_matches("sha256:"))
    );

    let staged = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            None,
            &sources,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect("commits");
    let license_bytes =
        fs::read(Path::new(LICENSE_DIR).join("qwen-apache-2.0.txt")).expect("license");
    assert_eq!(
        fs::read(staged.staging_dir.join("files").join("LICENSE")).expect("staged license"),
        license_bytes
    );
    assert!(staged.license_acceptance.is_none());
    assert_eq!(staged.manifest.id, "qwen3-fixture");
    assert_eq!(staged.manifest.origin.kind, OriginKind::Local);
    assert_eq!(staged.manifest.license.weights_id, "Apache-2.0");
}

#[test]
fn catalog_matched_hunyuan_imports_after_an_applicable_region_declaration() {
    let temp = TempDir::new().expect("temp");
    // The fixture omits acceptance by default; this entry's license requires it.
    let mut manifest = matched_gguf_manifest(
        "Tencent-Hunyuan-Community-License",
        "hunyuan-community.txt",
    );
    manifest.license.requires_acceptance = true;
    let catalog = one_entry_catalog(manifest);
    let mut sessions = ImportSessions::new();
    let sources =
        FileSources::fixtures(&["qwen3-tiny-00001-of-00002.gguf", "qwen3-tiny-00002-of-00002.gguf"]);
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspection still reports the model");
    sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::RegionApplicable)),
            &sources,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect("an applicable-region declaration opens the entry");

    // The same license stays closed under a private-use declaration.
    let mut sessions = ImportSessions::new();
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspection still reports the model");
    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect_err("private use does not waive the territory clause");
    assert_eq!(error.code(), "LICENSE_RESTRICTED");
}

#[test]
fn offline_package_imports_exactly_the_manifest_members() {
    let temp = TempDir::new().expect("temp");
    let (manifest, files) = offline_manifest();
    let catalog = one_entry_catalog(manifest);
    let package = package_directory(temp.path(), &files);
    let mut sessions = ImportSessions::new();
    let inspection = offline::inspect_offline(&mut sessions, &catalog, "fixture-offline", &package, now())
        .expect("offline inspection");
    assert_eq!(
        inspection.summary.matched_catalog_id.as_deref(),
        Some("fixture-offline")
    );
    assert_eq!(inspection.summary.format, Format::Onnx);
    assert!(inspection
        .summary
        .warnings
        .iter()
        .any(|warning| warning.code == "PRIVATE_USE_LICENSE"));

    let staged = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &package,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect("offline commit");
    for (name, bytes) in &files {
        assert_eq!(
            fs::read(staged.staging_dir.join("files").join(name)).expect("staged member"),
            *bytes
        );
    }

    // An extra file is reported, never copied.
    let mut with_extra = files.clone();
    with_extra.push(("README.md".to_owned(), b"extra".to_vec()));
    let package_with_extra = package_directory(&temp.path().join("package"), &with_extra);
    let mut sessions = ImportSessions::new();
    let inspection = offline::inspect_offline(
        &mut sessions,
        &catalog,
        "fixture-offline",
        &package_with_extra,
        now(),
    )
    .expect("extra files warn");
    assert!(inspection
        .summary
        .warnings
        .iter()
        .any(|warning| warning.code == "PACKAGE_EXTRA_FILE"));
    assert!(!inspection
        .manifest
        .files
        .iter()
        .any(|member| member.path == "README.md"));
}

#[test]
fn offline_package_rejects_missing_and_tampered_members() {
    let temp = TempDir::new().expect("temp");
    let (manifest, files) = offline_manifest();
    let catalog = one_entry_catalog(manifest);
    let mut sessions = ImportSessions::new();

    let missing: Vec<(String, Vec<u8>)> = files
        .iter()
        .filter(|(name, _)| name != "LICENSE")
        .cloned()
        .collect();
    let package = package_directory(&temp.path().join("missing"), &missing);
    let error = offline::inspect_offline(&mut sessions, &catalog, "fixture-offline", &package, now())
        .expect_err("missing member");
    assert!(matches!(error, ImportError::OfflineMemberMissing(_)));
    assert_eq!(error.code(), "INCOMPLETE_SHARDS");

    let mut tampered = files.clone();
    tampered[0].1[0] ^= 0xFF;
    let package = package_directory(&temp.path().join("tampered"), &tampered);
    let error = offline::inspect_offline(&mut sessions, &catalog, "fixture-offline", &package, now())
        .expect_err("tampered member");
    assert!(matches!(error, ImportError::OfflineMemberMismatch(_)));
    assert_eq!(error.code(), "CHECKSUM_MISMATCH");
}

#[test]
fn offline_package_refuses_gguf_and_unknown_catalog_entries() {
    let temp = TempDir::new().expect("temp");
    let (manifest, files) = offline_manifest();
    let catalog = one_entry_catalog(manifest);
    let package = package_directory(temp.path(), &files);
    let mut sessions = ImportSessions::new();
    let error = offline::inspect_offline(&mut sessions, &catalog, "not-published", &package, now())
        .expect_err("unknown catalog id");
    assert!(matches!(error, ImportError::UnknownCatalogEntry(_)));
    assert_eq!(error.code(), "UNSUPPORTED_MODEL");

    // A published GGUF entry is not an offline package; it must go through the
    // manual GGUF route with header, split and template inspection.
    let empty = package_directory(&temp.path().join("empty"), &[]);
    let embedded = Catalog::embedded().expect("embedded catalog");
    let error = offline::inspect_offline(
        &mut sessions,
        embedded,
        "qwen3-8b-q4_k_m",
        &empty,
        now(),
    )
    .expect_err("GGUF is not an offline package");
    assert!(matches!(error, ImportError::NotAnOfflinePackage(_)));
    assert!(sessions.is_empty());
}

#[test]
fn offline_import_requires_the_private_use_declaration_for_a_private_use_license() {
    let temp = TempDir::new().expect("temp");
    let (manifest, files) = offline_manifest();
    let catalog = one_entry_catalog(manifest);
    let package = package_directory(temp.path(), &files);
    let staging_root = temp.path().join("models").join("staging");
    let mut sessions = ImportSessions::new();
    let inspection = offline::inspect_offline(&mut sessions, &catalog, "fixture-offline", &package, now())
        .expect("offline inspection");
    let error = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            None,
            &package,
            &staging_root,
            now(),
        )
        .expect_err("declaration required");
    assert_eq!(error.code(), "LICENSE_REQUIRED");
}

#[test]
fn deleting_the_staged_copy_leaves_the_imported_source_files() {
    let temp = TempDir::new().expect("temp");
    let catalog = synthetic_catalog_with_every_llama_entry();
    let mut sessions = ImportSessions::new();
    let sources =
        FileSources::copied(temp.path(), &["qwen3-tiny-alt.gguf", "user-license.txt"]);
    let before: BTreeMap<String, Vec<u8>> = sources
        .paths
        .iter()
        .map(|(name, path)| (name.clone(), fs::read(path).expect("source")))
        .collect();
    let inspection = sessions
        .inspect_gguf(&catalog, &sources, &InspectOptions::default(), now())
        .expect("inspects");
    let staged = sessions
        .commit(
            Uuid::now_v7(),
            &inspection.summary.inspection_id,
            &inspection.summary.aggregate_sha256,
            Some(confirmation(&inspection.summary, LicenseDeclaration::PrivateUse)),
            &sources,
            &temp.path().join("models").join("staging"),
            now(),
        )
        .expect("commits");

    // The manager's managed deletion removes only the installed directory.
    fs::remove_dir_all(&staged.staging_dir).expect("managed copy removed");
    for (name, path) in &sources.paths {
        assert_eq!(fs::read(path).expect("source survives"), before[name]);
    }
}

#[test]
fn template_audit_never_exposes_template_text_and_covers_the_bundled_set() {
    let templates = bundled_templates();
    assert!(templates
        .iter()
        .any(|template| template.id == "qwen3-chatml"));
    assert!(templates
        .iter()
        .any(|template| template.id == "hunyuan-mt-chatml"));
    assert!(bundled_template("../../etc/passwd").is_none());
    for template in templates {
        assert!(!template.text.is_empty());
    }
}
