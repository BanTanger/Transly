//! Two-phase manual GGUF import (`docs/design/16-model-manager.md` §5).
//!
//! Phase one is `ImportSessions::inspect_gguf`: read every header, hash every
//! byte, resolve catalog provenance, license text, chat template and hardware
//! row, then park the plan for ten minutes. Phase two is
//! `ImportSessions::commit`: re-open every source through the authorized
//! handle, copy into a private staging directory while hashing again, and
//! refuse a source whose bytes, size or identity changed since inspection.
//!
//! What this module deliberately does not do:
//!
//! * it never writes SQLite, a receipt or the installed directory; the manager
//!   owns receipt.json and the atomic rename,
//! * it never links, moves or rewrites a user's file,
//! * it never executes an embedded Jinja template, and it accepts only the
//!   audited templates bundled at `catalog/templates/`,
//! * it never quantizes a model.
//!
//! The `AuthorizedSources` seam is implemented by the app crate over the T06
//! `FileGrants`; tests implement it over temporary files. Runtime code sees no
//! raw path, only names the picker handed over and re-verified handles.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use uuid::Uuid;

use transly_core::{validate_relative_path, Digest, Time};

use crate::catalog::{
    admission::requires_applicable_territory, aggregate_hex, Arch, Backend, Catalog, ChatTemplate,
    CpuFeature, FileKind, FileMember, Format, HardwareRequirement, License, LicenseDeclaration,
    Manifest, ManifestError, Origin, OriginKind, Os, Provenance, Quant, Role, RuntimeKind,
    TemplateMode, Thinking,
};

use super::gguf::{self, GgufError, GgufInfo, SplitPlacement};

/// An inspection may be committed for ten minutes after it is produced.
pub const INSPECTION_TTL: Duration = Duration::from_secs(600);
/// Extra room kept free on top of an offline copy's declared size.
pub const RESERVE_FLOOR: u64 = 512 << 20;
const COPY_BUFFER: usize = 256 * 1024;
const GIB: u64 = 1 << 30;
/// Default translate context: the same default the bundled Qwen entries use.
const DEFAULT_CONTEXT_TOKENS: u32 = 16_384;
const CPU_CONTEXT_TOKENS: u32 = 4_096;
const USER_PROVIDED_LICENSE: &str = "LicenseRef-UserProvided";
const KNOWN_TOKENIZERS: [&str; 6] = ["gpt2", "llama", "spm", "bpe", "wordpiece", "t5"];

/// One file the picker authorized. The grant already captured the file's
/// bytes; `open` re-verifies identity and size before handing them back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFileInfo {
    pub path: String,
    pub size_bytes: u64,
}

/// The buffer between the native picker and this module.
///
/// `open` must return a fresh handle whose identity and size the app
/// re-verified against the grant; a replaced or rewritten file must fail there
/// with a `SOURCE_CHANGED` error rather than yield different bytes.
pub trait AuthorizedSources {
    fn files(&self) -> &[SourceFileInfo];
    fn open(&self, path: &str) -> Result<Box<dyn Read + Send + '_>, ImportError>;
}

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Gguf(#[from] GgufError),
    #[error("no file was selected")]
    NoFiles,
    #[error("two selected files share the path {0:?}")]
    DuplicateSource(String),
    #[error("selected file {0:?} is not a safe model file name")]
    InvalidSourceName(String),
    #[error("selected file {0:?} is empty")]
    EmptySource(String),
    #[error("selected file {0:?} is not a GGUF file")]
    NotGguf(String),
    #[error("more than one license text file was selected")]
    TooManyLicenseFiles,
    #[error("the GGUF split set is incomplete: {reason}")]
    IncompleteShards { reason: String },
    #[error("GGUF shards disagree on {field}")]
    ShardMismatch { field: &'static str },
    #[error("architecture {0:?} is outside the bundled compatibility table")]
    UnsupportedArchitecture(String),
    #[error("GGUF file type {0:?} does not map onto a supported quantization")]
    UnsupportedQuant(Option<u32>),
    #[error("the GGUF header declares no recognizable tokenizer")]
    UnrecognizedTokenizer,
    #[error("the declared context length is missing or out of range")]
    UnsupportedContextLength,
    #[error("the embedded chat template is not one of the audited bundled templates")]
    TemplateUnsupported,
    #[error("unknown bundled template id {0:?}")]
    UnknownTemplate(String),
    #[error("the bundled llama.cpp build required by manual import is missing")]
    MissingRuntimeBuild,
    #[error("license text is required for a user-verified model")]
    LicenseRequired,
    #[error("the license text for digest {0} is not bundled with this build")]
    LicenseTextMissing(String),
    #[error("the license text digest changed since inspection")]
    LicenseTextChanged,
    #[error("license acceptance was declined by the declaration")]
    LicenseRestricted,
    #[error("this private-use license requires the private-use declaration")]
    PrivateUseDeclarationRequired,
    #[error("aggregate_sha256 {confirmed:?} does not match the inspected {expected}")]
    AggregateMismatch { confirmed: String, expected: String },
    #[error("inspection {0:?} does not exist or was already consumed")]
    UnknownInspection(String),
    #[error("inspection {0:?} expired")]
    InspectionExpired(String),
    #[error("source {path:?} changed since inspection")]
    SourceChanged { path: String },
    #[error("source {path:?} hashed to {actual}, inspection recorded {expected}")]
    ChecksumMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("need {required} bytes free to install, {available} available")]
    DiskFull { required: u64, available: u64 },
    #[error("manifest: {0}")]
    Manifest(#[from] ManifestError),
    #[error("catalog entry {0:?} does not exist")]
    UnknownCatalogEntry(String),
    #[error("catalog entry {0:?} is not a bundled offline package")]
    NotAnOfflinePackage(String),
    #[error("offline package is missing manifest member {0:?}")]
    OfflineMemberMissing(String),
    #[error("offline package member {0:?} does not match the manifest")]
    OfflineMemberMismatch(String),
    #[error("the selected package does not match the {0:?} manifest")]
    PackageMismatch(String),
}

impl ImportError {
    /// Design §11 code for the IPC boundary.
    pub fn code(&self) -> &'static str {
        match self {
            ImportError::Io(_) => "SOURCE_UNAVAILABLE",
            ImportError::Gguf(error) => error.code(),
            ImportError::NoFiles
            | ImportError::DuplicateSource(_)
            | ImportError::InvalidSourceName(_)
            | ImportError::EmptySource(_)
            | ImportError::NotGguf(_)
            | ImportError::TooManyLicenseFiles => "INVALID_ARGUMENT",
            ImportError::IncompleteShards { .. }
            | ImportError::ShardMismatch { .. }
            | ImportError::OfflineMemberMissing(_) => "INCOMPLETE_SHARDS",
            ImportError::UnsupportedArchitecture(_)
            | ImportError::UnsupportedQuant(_)
            | ImportError::UnrecognizedTokenizer
            | ImportError::UnsupportedContextLength
            | ImportError::MissingRuntimeBuild
            | ImportError::NotAnOfflinePackage(_)
            | ImportError::UnknownCatalogEntry(_) => "UNSUPPORTED_MODEL",
            ImportError::TemplateUnsupported | ImportError::UnknownTemplate(_) => {
                "TEMPLATE_UNSUPPORTED"
            }
            ImportError::LicenseRequired
            | ImportError::PrivateUseDeclarationRequired
            | ImportError::LicenseTextChanged => "LICENSE_REQUIRED",
            ImportError::LicenseRestricted => "LICENSE_RESTRICTED",
            ImportError::SourceChanged { .. } => "SOURCE_CHANGED",
            ImportError::ChecksumMismatch { .. }
            | ImportError::OfflineMemberMismatch(_)
            | ImportError::PackageMismatch(_)
            | ImportError::LicenseTextMissing(_) => "CHECKSUM_MISMATCH",
            ImportError::DiskFull { .. } => "DISK_FULL",
            ImportError::AggregateMismatch { .. }
            | ImportError::UnknownInspection(_)
            | ImportError::InspectionExpired(_)
            | ImportError::Manifest(_) => "MANIFEST_INVALID",
        }
    }

    /// Retrying without a user choice cannot fix any import failure. The UI
    /// offers the remedy from design §11 instead.
    pub fn retryable(&self) -> bool {
        false
    }
}

/// Options the picker flow supplies for phase one.
#[derive(Clone, Debug, Default)]
pub struct InspectOptions {
    /// A bundled template to use when the file embeds none, or embeds one this
    /// build has not audited. Never a path and never template text.
    pub template_id: Option<String>,
}

/// A warning shown on the second confirmation screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportWarning {
    pub code: &'static str,
    pub message: String,
}

/// The design §5 inspection response. It carries no file-system path.
#[derive(Clone, Debug, Serialize)]
pub struct InspectionSummary {
    pub inspection_id: String,
    pub expires_at: Time,
    pub family: String,
    pub architecture: String,
    pub quant: Quant,
    pub format: Format,
    pub shard_count: u32,
    pub size_bytes: u64,
    /// Bare lower-case hex, the form `commit` echoes back.
    pub aggregate_sha256: String,
    pub matched_catalog_id: Option<String>,
    pub template_id: String,
    pub minimum_hardware: Vec<HardwareRequirement>,
    pub provenance: Provenance,
    pub warnings: Vec<ImportWarning>,
    /// Bare lower-case hex, `null` when the license ships no text.
    pub license_text_sha256: Option<String>,
    pub license_weights_id: String,
    pub license_requires_acceptance: bool,
    pub license_restrictions: Vec<String>,
}

/// Phase-one result: the response plus the local manifest the manager uses to
/// reserve space. The manifest holds model-relative member names only.
#[derive(Clone, Debug)]
pub struct Inspection {
    pub summary: InspectionSummary,
    pub manifest: Manifest,
}

/// What the user confirms at phase two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseConfirmation {
    pub declaration: LicenseDeclaration,
    /// Digest of the exact license text the user read.
    pub license_text_sha256: Digest,
}

/// A filed acceptance, ready for the receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceptedLicense {
    pub license_text_sha256: Digest,
    pub declaration: LicenseDeclaration,
    pub accepted_at: Time,
}

/// One staged member. The manager re-verifies these against the manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedFile {
    pub path: String,
    pub sha256: Digest,
    pub size_bytes: u64,
}

/// Everything the manager needs to write the receipt and rename the directory.
#[derive(Debug)]
pub struct StagedImport {
    pub operation_id: Uuid,
    pub staging_dir: PathBuf,
    pub manifest: Manifest,
    pub manifest_json: String,
    pub files: Vec<StagedFile>,
    pub aggregate_sha256: Digest,
    pub provenance: Provenance,
    pub license_acceptance: Option<AcceptedLicense>,
    pub warnings: Vec<ImportWarning>,
}

impl StagedImport {
    /// Hand the copy to the manager. The manager owns the receipt, the rename
    /// and the completion event; this conversion only renames the shapes.
    pub fn into_staged_install(self) -> super::receipt::StagedInstall {
        let license_acceptance = self.license_acceptance.map(|accepted| {
            super::receipt::LicenseAcceptanceRecord {
                catalog_id: self.manifest.id.clone(),
                license_text_sha256: accepted.license_text_sha256,
                accepted_at: parse_time(&accepted.accepted_at),
                declaration: accepted.declaration,
            }
        });
        super::receipt::StagedInstall {
            operation_id: self.operation_id,
            catalog_id: self.manifest.id.clone(),
            files: self
                .files
                .into_iter()
                .map(|file| super::receipt::StagedFile {
                    path: file.path,
                    sha256: file.sha256,
                    size_bytes: file.size_bytes,
                })
                .collect(),
            manifest: self.manifest,
            manifest_json: self.manifest_json,
            staging_dir: self.staging_dir,
            aggregate_sha256: self.aggregate_sha256,
            provenance: self.provenance,
            license_acceptance,
        }
    }
}

#[derive(Debug)]
pub(crate) enum StageOrigin {
    /// Re-opened through the app's authorized handle.
    Selected(String),
    /// Bytes bundled with the application (catalog license text).
    Bundled(Vec<u8>),
}

#[derive(Debug)]
pub(crate) struct StageFile {
    pub member: FileMember,
    pub origin: StageOrigin,
}

#[derive(Debug)]
struct InspectionPlan {
    summary: InspectionSummary,
    expires_at: DateTime<Utc>,
    manifest: Manifest,
    license: License,
    stage: Vec<StageFile>,
    aggregate: Digest,
}

/// Live inspections keyed by opaque id. Single-use: `commit` takes the plan out
/// before touching the disk, so a failure means the user re-inspects.
#[derive(Debug, Default)]
pub struct ImportSessions {
    plans: BTreeMap<String, InspectionPlan>,
}

impl ImportSessions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.plans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plans.is_empty()
    }

    /// Phase one for a manual GGUF selection.
    pub fn inspect_gguf(
        &mut self,
        catalog: &Catalog,
        sources: &dyn AuthorizedSources,
        options: &InspectOptions,
        now: Time,
    ) -> Result<Inspection, ImportError> {
        let now_utc = parse_time(&now);
        let files = sources.files();
        if files.is_empty() {
            return Err(ImportError::NoFiles);
        }
        let mut seen = HashSet::new();
        for file in files {
            if file.size_bytes == 0 {
                return Err(ImportError::EmptySource(file.path.clone()));
            }
            if !seen.insert(file.path.as_str()) {
                return Err(ImportError::DuplicateSource(file.path.clone()));
            }
        }

        let gguf_files: Vec<&SourceFileInfo> = files
            .iter()
            .filter(|file| file.path.to_ascii_lowercase().ends_with(".gguf"))
            .collect();
        let license_files: Vec<&SourceFileInfo> = files
            .iter()
            .filter(|file| !file.path.to_ascii_lowercase().ends_with(".gguf"))
            .collect();
        if gguf_files.is_empty() {
            return Err(ImportError::NotGguf(
                files.first().map(|file| file.path.clone()).unwrap_or_default(),
            ));
        }
        if license_files.len() > 1 {
            return Err(ImportError::TooManyLicenseFiles);
        }

        let mut headers: Vec<(&SourceFileInfo, GgufInfo, Digest)> =
            Vec::with_capacity(gguf_files.len());
        for file in &gguf_files {
            validate_source_name(&file.path)?;
            let mut reader = sources.open(&file.path)?;
            let header = gguf::inspect_reader(&mut reader, file.size_bytes)?;
            // Hash the exact bytes the parser just read plus the rest of the
            // file; this is the digest the catalog match and commit compare.
            drop(reader);
            let sha256 = digest_of_source(sources, file)?;
            headers.push((file, header, sha256));
        }
        let placement = validate_split_set(
            &headers
                .iter()
                .map(|(file, header, _)| (*file, header.clone()))
                .collect::<Vec<_>>(),
            gguf_files.len(),
        )?;
        let first = headers[0].1.clone();
        for (_, header, _) in &headers[1..] {
            if header.architecture != first.architecture {
                return Err(ImportError::ShardMismatch {
                    field: "architecture",
                });
            }
            if header.quant != first.quant || header.file_type != first.file_type {
                return Err(ImportError::ShardMismatch { field: "quant" });
            }
            if header.context_length != first.context_length {
                return Err(ImportError::ShardMismatch {
                    field: "context_length",
                });
            }
            if header.chat_template_sha256 != first.chat_template_sha256 {
                return Err(ImportError::ShardMismatch {
                    field: "chat_template",
                });
            }
        }

        let architecture = first.architecture.clone();
        if !compatible_architectures(catalog).contains(architecture.as_str()) {
            return Err(ImportError::UnsupportedArchitecture(architecture));
        }
        let quant = first
            .quant
            .ok_or(ImportError::UnsupportedQuant(first.file_type))?;
        let context_length = first
            .context_length
            .filter(|value| *value > 0)
            .ok_or(ImportError::UnsupportedContextLength)?;
        let tokenizer = first
            .tokenizer_model
            .as_deref()
            .ok_or(ImportError::UnrecognizedTokenizer)?;
        if !KNOWN_TOKENIZERS.contains(&tokenizer) || first.token_count.unwrap_or(0) == 0 {
            return Err(ImportError::UnrecognizedTokenizer);
        }
        if first.tensor_count == 0 {
            return Err(ImportError::Gguf(GgufError::TensorCount(0)));
        }

        let shard_count = placement.map(|placement| placement.count).unwrap_or(1);
        let shards: Vec<(Digest, u64, &SourceFileInfo)> = headers
            .iter()
            .map(|(file, _, sha256)| (sha256.clone(), file.size_bytes, *file))
            .collect();
        let candidate = find_catalog_match(catalog, &architecture, quant, shard_count, &shards)?;

        let (manifest, license, stage, warnings) = match candidate {
            Some(candidate) => {
                let (mode, template_id, template_digest, warnings) = resolve_template(
                    Some(&candidate.chat_template),
                    first.chat_template_sha256.clone(),
                    options,
                )?;
                let license = candidate.license.clone();
                let license_text = bundled_license(&license.text_sha256)
                    .ok_or_else(|| ImportError::LicenseTextMissing(license.text_sha256.to_string()))?;
                let mut members = Vec::new();
                let mut stage = Vec::new();
                for (sha256, size_bytes, file) in &shards {
                    let weights = candidate
                        .files
                        .iter()
                        .find(|member| {
                            member.kind == FileKind::Weights
                                && member.sha256 == *sha256
                                && member.size_bytes == *size_bytes
                        })
                        .ok_or_else(|| ImportError::PackageMismatch(candidate.id.clone()))?;
                    let member = with_digest(weights, sha256, *size_bytes);
                    members.push(member.clone());
                    stage.push(StageFile {
                        member,
                        origin: StageOrigin::Selected(file.path.clone()),
                    });
                }
                for member in candidate
                    .files
                    .iter()
                    .filter(|member| member.kind != FileKind::Weights)
                {
                    if member.kind != FileKind::License
                        || member.sha256 != license.text_sha256
                    {
                        return Err(ImportError::PackageMismatch(candidate.id.clone()));
                    }
                    let member = with_digest(member, &member.sha256, member.size_bytes);
                    members.push(member.clone());
                    stage.push(StageFile {
                        member,
                        origin: StageOrigin::Bundled(license_text.to_vec()),
                    });
                }
                members.sort_by(|left, right| left.path.cmp(&right.path));
                stage.sort_by(|left, right| left.member.path.cmp(&right.member.path));
                let aggregate = aggregate_digest(&members)?;
                if hex_of(&aggregate) != hex_of(&candidate.aggregate_sha256) {
                    return Err(ImportError::PackageMismatch(candidate.id.clone()));
                }
                let mut manifest = candidate.clone();
                manifest.origin = Origin {
                    kind: OriginKind::Local,
                    repo: None,
                    revision: aggregate_hex(&members),
                    provenance: Provenance::Catalog,
                };
                manifest.files = members;
                manifest.chat_template = ChatTemplate {
                    mode,
                    template_id: Some(template_id.clone()),
                    sha256: Some(template_digest),
                    thinking: Thinking::Off,
                    max_context_tokens: candidate.chat_template.max_context_tokens,
                };
                manifest.validate()?;
                (manifest, license, stage, warnings)
            }
            None => {
                let (mode, template_id, template_digest, mut warnings) =
                    resolve_template(None, first.chat_template_sha256.clone(), options)?;
                let license_file = license_files
                    .first()
                    .ok_or(ImportError::LicenseRequired)?;
                validate_source_name(&license_file.path)?;
                let license_text_sha256 = digest_of_source(sources, license_file)?;
                let license = License {
                    code_id: USER_PROVIDED_LICENSE.to_owned(),
                    weights_id: USER_PROVIDED_LICENSE.to_owned(),
                    text_path: license_file.path.clone(),
                    text_sha256: license_text_sha256.clone(),
                    source_url: "https://example.invalid/user-provided-license-text".to_owned(),
                    requires_acceptance: true,
                    restrictions: vec![
                        "The license text was supplied by the user; this build has not audited it."
                            .to_owned(),
                    ],
                };
                warnings.push(ImportWarning {
                    code: "USER_VERIFIED_LICENSE",
                    message: "The model was not matched to the bundled catalog; the digest proves the bytes, not their author.".to_owned(),
                });
                warnings.push(ImportWarning {
                    code: "HARDWARE_ESTIMATED",
                    message: "The minimum hardware rows are a conservative estimate from the file size.".to_owned(),
                });

                let mut members = Vec::new();
                let mut stage = Vec::new();
                for (sha256, size_bytes, file) in &shards {
                    let split = placement
                        .map(|_| {
                            gguf::split_of_file_name(&file.path).ok_or_else(|| {
                                ImportError::IncompleteShards {
                                    reason: "shard file name does not name its split".to_owned(),
                                }
                            })
                        })
                        .transpose()?;
                    let member = FileMember {
                        path: file.path.clone(),
                        kind: FileKind::Weights,
                        sha256: sha256.clone(),
                        size_bytes: *size_bytes,
                        shard_index: split.map(|split| split.index).unwrap_or(1),
                        shard_count: split.map(|split| split.count).unwrap_or(1),
                        sources: Vec::new(),
                    };
                    members.push(member.clone());
                    stage.push(StageFile {
                        member,
                        origin: StageOrigin::Selected(file.path.clone()),
                    });
                }
                let license_member = FileMember {
                    path: license_file.path.clone(),
                    kind: FileKind::License,
                    sha256: license_text_sha256.clone(),
                    size_bytes: license_file.size_bytes,
                    shard_index: 1,
                    shard_count: 1,
                    sources: Vec::new(),
                };
                members.push(license_member.clone());
                stage.push(StageFile {
                    member: license_member,
                    origin: StageOrigin::Selected(license_file.path.clone()),
                });
                members.sort_by(|left, right| left.path.cmp(&right.path));
                stage.sort_by(|left, right| left.member.path.cmp(&right.member.path));
                let size_bytes = members.iter().map(|member| member.size_bytes).sum();
                let aggregate = aggregate_digest(&members)?;
                let entrypoint = members
                    .iter()
                    .find(|member| member.kind == FileKind::Weights)
                    .map(|member| member.path.clone())
                    .ok_or(ImportError::UnrecognizedTokenizer)?;
                let runtime_build = bundled_llama_build(catalog)
                    .ok_or(ImportError::MissingRuntimeBuild)?
                    .to_owned();
                let manifest = Manifest {
                    schema_version: 1,
                    id: format!("local-{}", &hex_of(&aggregate)[..12]),
                    family: format!("User GGUF {architecture}"),
                    role: Role::Translate,
                    origin: Origin {
                        kind: OriginKind::Local,
                        repo: None,
                        revision: aggregate_hex(&members),
                        provenance: Provenance::UserVerified,
                    },
                    architecture: architecture.clone(),
                    runtime: RuntimeKind::LlamaCpp,
                    runtime_build,
                    format: Format::Gguf,
                    quant,
                    files: members,
                    size_bytes,
                    aggregate_sha256: aggregate.clone(),
                    license: license.clone(),
                    minimum_hardware: estimated_hardware(size_bytes, context_length),
                    chat_template: ChatTemplate {
                        mode,
                        template_id: Some(template_id),
                        sha256: Some(template_digest),
                        thinking: Thinking::Off,
                        max_context_tokens: context_length.min(DEFAULT_CONTEXT_TOKENS),
                    },
                    entrypoint,
                    dependencies: Vec::new(),
                };
                manifest.validate()?;
                (manifest, license, stage, warnings)
            }
        };

        let aggregate = aggregate_digest(&manifest.files)?;
        let family = manifest.family.clone();
        let architecture = manifest.architecture.clone();
        let summary = InspectionSummary {
            inspection_id: String::new(),
            expires_at: Time::try_from("1970-01-01T00:00:00.000Z").expect("epoch"),
            family,
            architecture,
            quant: manifest.quant,
            format: manifest.format,
            shard_count,
            size_bytes: manifest.size_bytes,
            aggregate_sha256: hex_of(&aggregate),
            matched_catalog_id: candidate.map(|candidate| candidate.id.clone()),
            template_id: manifest
                .chat_template
                .template_id
                .clone()
                .unwrap_or_default(),
            minimum_hardware: manifest.minimum_hardware.clone(),
            provenance: manifest.origin.provenance,
            warnings,
            license_text_sha256: Some(hex_of(&manifest.license.text_sha256)),
            license_weights_id: manifest.license.weights_id.clone(),
            license_requires_acceptance: manifest.license.requires_acceptance,
            license_restrictions: manifest.license.restrictions.clone(),
        };
        self.finish_plan(summary, manifest, license, stage, now_utc)
    }

    /// Phase two: copy into staging after re-verifying every source.
    ///
    /// `staging_root` is `<models>/staging`; the plan lands in
    /// `<staging_root>/<operation_id>`. The caller reserves space and the
    /// operation lock for the same `operation_id` before calling this.
    #[allow(clippy::too_many_arguments)]
    pub fn commit(
        &mut self,
        operation_id: Uuid,
        inspection_id: &str,
        confirmed_aggregate_sha256: &str,
        license: Option<LicenseConfirmation>,
        sources: &dyn AuthorizedSources,
        staging_root: &Path,
        now: Time,
    ) -> Result<StagedImport, ImportError> {
        let now_utc = parse_time(&now);
        let plan = self
            .plans
            .remove(inspection_id)
            .ok_or_else(|| ImportError::UnknownInspection(inspection_id.to_owned()))?;
        if now_utc > plan.expires_at {
            return Err(ImportError::InspectionExpired(inspection_id.to_owned()));
        }
        let expected = hex_of(&plan.aggregate);
        if confirmed_aggregate_sha256 != expected {
            return Err(ImportError::AggregateMismatch {
                confirmed: confirmed_aggregate_sha256.to_owned(),
                expected,
            });
        }
        // The plan is the only truth: recompute the aggregate before staging so
        // a corrupted in-memory plan cannot install something else.
        if aggregate_digest(&plan.manifest.files)? != plan.aggregate {
            return Err(ImportError::AggregateMismatch {
                confirmed: confirmed_aggregate_sha256.to_owned(),
                expected: hex_of(&plan.aggregate),
            });
        }
        let acceptance = gate_license(&plan.license, license.as_ref(), &now)?;

        let total: u64 = plan.stage.iter().map(|file| file.member.size_bytes).sum();
        let required = total.saturating_add((total / 10).max(RESERVE_FLOOR));
        fs::create_dir_all(staging_root)?;
        let available = fs2::available_space(staging_root)?;
        if available < required {
            return Err(ImportError::DiskFull {
                required,
                available,
            });
        }

        let staging_dir = staging_root.join(operation_id.to_string());
        let files_root = staging_dir.join("files");
        fs::create_dir_all(&files_root)?;

        let staged_files = match copy_stage(&plan, sources, &files_root) {
            Ok(files) => files,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(error);
            }
        };

        let manifest_json = match serde_json::to_string_pretty(&plan.manifest) {
            Ok(json) => json,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(ImportError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    error,
                )));
            }
        };
        if let Err(error) = write_atomic(&staging_dir.join("manifest.json"), manifest_json.as_bytes())
        {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(error);
        }
        sync_directory(&files_root)?;
        sync_directory(&staging_dir)?;

        Ok(StagedImport {
            operation_id,
            staging_dir,
            files: staged_files,
            aggregate_sha256: plan.aggregate,
            provenance: plan.summary.provenance,
            license_acceptance: acceptance,
            warnings: plan.summary.warnings,
            manifest_json,
            manifest: plan.manifest,
        })
    }

    /// Registers an offline inspection produced by `super::offline`.
    pub(crate) fn register(&mut self, plan: OfflinePlan) -> Result<Inspection, ImportError> {
        let OfflinePlan {
            manifest,
            license,
            stage,
            warnings,
            now,
            matched_catalog_id,
        } = plan;
        let aggregate = aggregate_digest(&manifest.files)?;
        let summary = InspectionSummary {
            inspection_id: String::new(),
            expires_at: Time::try_from("1970-01-01T00:00:00.000Z").expect("epoch"),
            family: manifest.family.clone(),
            architecture: manifest.architecture.clone(),
            quant: manifest.quant,
            format: manifest.format,
            shard_count: manifest
                .files
                .iter()
                .map(|member| member.shard_count)
                .max()
                .unwrap_or(1),
            size_bytes: manifest.size_bytes,
            aggregate_sha256: hex_of(&aggregate),
            matched_catalog_id: Some(matched_catalog_id),
            template_id: manifest
                .chat_template
                .template_id
                .clone()
                .unwrap_or_default(),
            minimum_hardware: manifest.minimum_hardware.clone(),
            provenance: Provenance::Catalog,
            warnings,
            license_text_sha256: Some(hex_of(&manifest.license.text_sha256)),
            license_weights_id: manifest.license.weights_id.clone(),
            license_requires_acceptance: manifest.license.requires_acceptance,
            license_restrictions: manifest.license.restrictions.clone(),
        };
        self.finish_plan(summary, manifest, license, stage, now)
    }

    fn finish_plan(
        &mut self,
        mut summary: InspectionSummary,
        manifest: Manifest,
        license: License,
        stage: Vec<StageFile>,
        now_utc: DateTime<Utc>,
    ) -> Result<Inspection, ImportError> {
        let inspection_id = Uuid::now_v7().to_string();
        let expires_at = now_utc + chrono::Duration::seconds(INSPECTION_TTL.as_secs() as i64);
        summary.inspection_id = inspection_id.clone();
        summary.expires_at = render_time(expires_at);
        let aggregate = aggregate_digest(&manifest.files)?;
        let inspection = Inspection {
            summary: summary.clone(),
            manifest: manifest.clone(),
        };
        self.plans.insert(
            inspection_id,
            InspectionPlan {
                summary,
                expires_at,
                manifest,
                license,
                stage,
                aggregate,
            },
        );
        Ok(inspection)
    }
}

/// Offline inspection handed from `super::offline` to the sessions map.
#[derive(Debug)]
pub(crate) struct OfflinePlan {
    pub manifest: Manifest,
    pub license: License,
    pub stage: Vec<StageFile>,
    pub warnings: Vec<ImportWarning>,
    pub now: DateTime<Utc>,
    pub matched_catalog_id: String,
}

impl OfflinePlan {
    pub(crate) fn new(
        manifest: Manifest,
        license: License,
        stage: Vec<StageFile>,
        warnings: Vec<ImportWarning>,
        now: DateTime<Utc>,
        matched_catalog_id: String,
    ) -> Self {
        Self {
            manifest,
            license,
            stage,
            warnings,
            now,
            matched_catalog_id,
        }
    }
}

pub(crate) fn staged_member(member: FileMember) -> StageFile {
    let path = member.path.clone();
    StageFile {
        member,
        origin: StageOrigin::Selected(path),
    }
}

pub(crate) fn parse_time(time: &Time) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&time.to_string())
        .map(|parsed| parsed.with_timezone(&Utc))
        .expect("Time is always RFC3339 with milliseconds")
}

/// Audited bundled chat templates. Never a path supplied by the caller.
#[derive(Clone, Copy, Debug)]
pub struct BundledTemplate {
    pub id: &'static str,
    pub text: &'static str,
}

pub fn bundled_templates() -> &'static [BundledTemplate] {
    static TEMPLATES: OnceLock<Vec<BundledTemplate>> = OnceLock::new();
    TEMPLATES
        .get_or_init(|| {
            // Same canonical LF bytes the catalog pins (`chat_template.sha256`)
            // and validates at startup: a CRLF checkout must not ship prompt
            // bytes the declared digest does not cover, or an import would be
            // refused as `TemplateUnsupported`.
            let audited = |id: &str| {
                std::str::from_utf8(
                    crate::catalog::templates::bytes(id).expect("registered bundled template"),
                )
                .expect("bundled templates are UTF-8")
            };
            vec![
                BundledTemplate {
                    id: "qwen3-chatml",
                    text: audited("qwen3-chatml"),
                },
                BundledTemplate {
                    id: "hunyuan-mt-chatml",
                    text: audited("hunyuan-mt-chatml"),
                },
            ]
        })
        .as_slice()
}

pub fn bundled_template(id: &str) -> Option<&'static BundledTemplate> {
    bundled_templates().iter().find(|template| template.id == id)
}

pub fn template_digest(template: &BundledTemplate) -> Digest {
    digest_bytes(template.text.as_bytes())
}

/// The license gate shared by import, offline packages and download.
///
/// A restricted license opens only through its acceptance: exact text digest,
/// an applicable-territory declaration and, for private-use grants, the
/// private-use declaration.
pub fn gate_license(
    license: &License,
    confirmation: Option<&LicenseConfirmation>,
    now: &Time,
) -> Result<Option<AcceptedLicense>, ImportError> {
    if !license.requires_acceptance {
        return Ok(None);
    }
    let confirmation = confirmation.ok_or(ImportError::LicenseRequired)?;
    if confirmation.license_text_sha256 != license.text_sha256 {
        return Err(ImportError::LicenseTextChanged);
    }
    if confirmation.declaration == LicenseDeclaration::RegionRestricted {
        return Err(ImportError::LicenseRestricted);
    }
    if requires_applicable_territory(license)
        && confirmation.declaration != LicenseDeclaration::RegionApplicable
    {
        return Err(ImportError::LicenseRestricted);
    }
    if is_private_use(&license.weights_id)
        && confirmation.declaration != LicenseDeclaration::PrivateUse
    {
        return Err(ImportError::PrivateUseDeclarationRequired);
    }
    Ok(Some(AcceptedLicense {
        license_text_sha256: license.text_sha256.clone(),
        declaration: confirmation.declaration,
        accepted_at: now.clone(),
    }))
}

fn is_private_use(weights_id: &str) -> bool {
    weights_id.starts_with("LicenseRef-") && weights_id.ends_with("PrivateUse")
}

/// Resolve the template policy.
///
/// `catalog_template` is present when the selection matched a bundled entry.
/// Its audited bundled template is the only acceptable choice for that family;
/// an embedded template is reported as `embedded_verified` only when it is
/// byte-identical to that bundled file. For a user-verified model the user must
/// pick one of the audited templates, either because the file embeds none or
/// because the embedded one is not audited. Template text is never executed.
fn resolve_template(
    catalog_template: Option<&ChatTemplate>,
    embedded: Option<Digest>,
    options: &InspectOptions,
) -> Result<(TemplateMode, String, Digest, Vec<ImportWarning>), ImportError> {
    let mut warnings = Vec::new();
    if let Some(catalog_template) = catalog_template {
        let id = catalog_template
            .template_id
            .clone()
            .ok_or(ImportError::TemplateUnsupported)?;
        let digest = catalog_template
            .sha256
            .clone()
            .ok_or(ImportError::TemplateUnsupported)?;
        let template = bundled_template(&id).ok_or(ImportError::TemplateUnsupported)?;
        if template_digest(template) != digest {
            return Err(ImportError::TemplateUnsupported);
        }
        if embedded.as_ref() == Some(&digest) {
            return Ok((TemplateMode::EmbeddedVerified, id, digest, warnings));
        }
        // A different audited template means this file is not the model the
        // manifest describes; never silently swap families.
        if embedded.as_ref().is_some_and(|candidate| {
            bundled_templates()
                .iter()
                .any(|template| &template_digest(template) == candidate)
        }) {
            return Err(ImportError::TemplateUnsupported);
        }
        if let Some(requested) = options.template_id.as_deref() {
            if requested != id {
                return Err(ImportError::TemplateUnsupported);
            }
        }
        warnings.push(ImportWarning {
            code: "TEMPLATE_BUNDLED",
            message: format!(
                "The embedded chat template is not byte-identical to the audited {id} template; the bundled copy is used."
            ),
        });
        return Ok((TemplateMode::Bundled, id, digest, warnings));
    }

    let templates = bundled_templates();
    if let Some(digest) = embedded {
        if let Some(template) = templates
            .iter()
            .find(|template| template_digest(template) == digest)
        {
            return Ok((
                TemplateMode::EmbeddedVerified,
                template.id.to_owned(),
                digest,
                warnings,
            ));
        }
    }
    let Some(id) = options.template_id.as_deref() else {
        return Err(ImportError::TemplateUnsupported);
    };
    let template = bundled_template(id).ok_or_else(|| ImportError::UnknownTemplate(id.to_owned()))?;
    warnings.push(ImportWarning {
        code: "TEMPLATE_BUNDLED",
        message: format!("The bundled {id} template is used; no audited template was embedded."),
    });
    Ok((
        TemplateMode::Bundled,
        template.id.to_owned(),
        template_digest(template),
        warnings,
    ))
}

fn validate_split_set(
    headers: &[(&SourceFileInfo, GgufInfo)],
    file_count: usize,
) -> Result<Option<SplitPlacement>, ImportError> {
    let declared: Vec<Option<SplitPlacement>> =
        headers.iter().map(|(_, header)| header.split).collect();
    let named: Vec<Option<SplitPlacement>> = headers
        .iter()
        .map(|(file, _)| gguf::split_of_file_name(&file.path))
        .collect();

    if file_count == 1 && declared[0].is_none() && named[0].is_none() {
        return Ok(None);
    }
    let metadata_counts: BTreeSet<u32> = declared
        .iter()
        .flatten()
        .map(|placement| placement.count)
        .collect();
    let name_counts: BTreeSet<u32> = named
        .iter()
        .flatten()
        .map(|placement| placement.count)
        .collect();
    if metadata_counts.len() > 1 || name_counts.len() > 1 {
        return Err(ImportError::ShardMismatch {
            field: "split.count",
        });
    }
    let count = metadata_counts
        .iter()
        .chain(name_counts.iter())
        .copied()
        .max()
        .ok_or_else(|| ImportError::IncompleteShards {
            reason: "the split count is not declared".to_owned(),
        })?;
    if file_count as u32 != count {
        return Err(ImportError::IncompleteShards {
            reason: format!("declared {count} shards, selected {file_count}"),
        });
    }
    let mut indexes = BTreeSet::new();
    for ((file, header), named) in headers.iter().zip(named.iter()) {
        if count > 1 && header.split.is_none() {
            return Err(ImportError::IncompleteShards {
                reason: format!(
                    "{path:?} does not declare split.no/split.count",
                    path = file.path
                ),
            });
        }
        if header.split.is_none() && named.is_none() {
            return Err(ImportError::IncompleteShards {
                reason: format!("{path:?} declares no split placement", path = file.path),
            });
        }
        if let (Some(declared), Some(named)) = (header.split, *named) {
            if declared != named {
                return Err(ImportError::ShardMismatch {
                    field: "split name",
                });
            }
        }
        let placement = header.split.or(*named).expect("checked above");
        if placement.count != count {
            return Err(ImportError::ShardMismatch {
                field: "split.count",
            });
        }
        if !indexes.insert(placement.index) {
            return Err(ImportError::IncompleteShards {
                reason: "duplicate shard index".to_owned(),
            });
        }
    }
    let expected: BTreeSet<u32> = (1..=count).collect();
    if indexes != expected {
        return Err(ImportError::IncompleteShards {
            reason: "shard indexes do not cover 1..=count".to_owned(),
        });
    }
    Ok(Some(SplitPlacement { index: 1, count }))
}

fn find_catalog_match<'a>(
    catalog: &'a Catalog,
    architecture: &str,
    quant: Quant,
    shard_count: u32,
    shards: &[(Digest, u64, &SourceFileInfo)],
) -> Result<Option<&'a Manifest>, ImportError> {
    let selected: BTreeSet<(String, u64)> = shards
        .iter()
        .map(|(sha256, size, _)| (hex_of(sha256), *size))
        .collect();
    for candidate in catalog.manifests() {
        if candidate.role != Role::Translate
            || candidate.runtime != RuntimeKind::LlamaCpp
            || candidate.format != Format::Gguf
            || candidate.architecture != architecture
            || candidate.quant != quant
        {
            continue;
        }
        let weights: Vec<&FileMember> = candidate
            .files
            .iter()
            .filter(|member| member.kind == FileKind::Weights)
            .collect();
        if weights.len() != shards.len()
            || weights
                .iter()
                .any(|member| member.shard_count != shard_count)
            || candidate.chat_template.sha256.is_none()
        {
            continue;
        }
        let catalog_set: BTreeSet<(String, u64)> = weights
            .iter()
            .map(|member| (hex_of(&member.sha256), member.size_bytes))
            .collect();
        if catalog_set != selected {
            continue;
        }
        if candidate
            .files
            .iter()
            .any(|member| member.kind != FileKind::Weights && member.kind != FileKind::License)
        {
            continue;
        }
        if bundled_license(&candidate.license.text_sha256).is_none() {
            continue;
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

fn compatible_architectures(catalog: &Catalog) -> HashSet<&str> {
    catalog
        .manifests()
        .iter()
        .filter(|manifest| {
            manifest.role == Role::Translate
                && manifest.runtime == RuntimeKind::LlamaCpp
                && manifest.format == Format::Gguf
        })
        .map(|manifest| manifest.architecture.as_str())
        .collect()
}

fn bundled_llama_build(catalog: &Catalog) -> Option<&str> {
    let builds: BTreeSet<&str> = catalog
        .manifests()
        .iter()
        .filter(|manifest| {
            manifest.role == Role::Translate
                && manifest.runtime == RuntimeKind::LlamaCpp
                && manifest.format == Format::Gguf
        })
        .map(|manifest| manifest.runtime_build.as_str())
        .collect();
    if builds.len() == 1 {
        builds.into_iter().next()
    } else {
        None
    }
}

fn with_digest(member: &FileMember, sha256: &Digest, size_bytes: u64) -> FileMember {
    FileMember {
        path: member.path.clone(),
        kind: member.kind,
        sha256: sha256.clone(),
        size_bytes,
        shard_index: member.shard_index,
        shard_count: member.shard_count,
        sources: Vec::new(),
    }
}

pub(crate) fn aggregate_digest(members: &[FileMember]) -> Result<Digest, ImportError> {
    Digest::of_hex(&aggregate_hex(members)).map_err(|_| {
        ImportError::Manifest(ManifestError::AggregateMismatch {
            declared: String::new(),
            computed: aggregate_hex(members),
        })
    })
}

fn estimated_hardware(size_bytes: u64, context_length: u32) -> Vec<HardwareRequirement> {
    let ram = size_bytes.saturating_add(4 * GIB).max(8 * GIB);
    let available = size_bytes.saturating_add(2 * GIB).max(5 * GIB);
    let budget = size_bytes.saturating_add(GIB);
    let gpu_ctx = context_length.min(DEFAULT_CONTEXT_TOKENS);
    let cpu_ctx = context_length.min(CPU_CONTEXT_TOKENS);
    vec![
        HardwareRequirement {
            os: Os::Macos,
            arch: Arch::Aarch64,
            backend: Backend::Metal,
            ram_bytes: ram,
            available_ram_bytes: available,
            device_budget_bytes: budget,
            ctx_limit: gpu_ctx,
            cpu_features: Vec::new(),
        },
        HardwareRequirement {
            os: Os::Macos,
            arch: Arch::Aarch64,
            backend: Backend::Cpu,
            ram_bytes: ram,
            available_ram_bytes: available,
            device_budget_bytes: 0,
            ctx_limit: cpu_ctx,
            cpu_features: Vec::new(),
        },
        HardwareRequirement {
            os: Os::Windows,
            arch: Arch::X86_64,
            backend: Backend::Vulkan,
            ram_bytes: ram,
            available_ram_bytes: available,
            device_budget_bytes: budget,
            ctx_limit: gpu_ctx,
            cpu_features: vec![CpuFeature::Avx2],
        },
        HardwareRequirement {
            os: Os::Windows,
            arch: Arch::X86_64,
            backend: Backend::Cpu,
            ram_bytes: ram,
            available_ram_bytes: available,
            device_budget_bytes: 0,
            ctx_limit: cpu_ctx,
            cpu_features: vec![CpuFeature::Avx2],
        },
    ]
}

fn copy_stage(
    plan: &InspectionPlan,
    sources: &dyn AuthorizedSources,
    files_root: &Path,
) -> Result<Vec<StagedFile>, ImportError> {
    let mut staged = Vec::with_capacity(plan.stage.len());
    for file in &plan.stage {
        let relative = &file.member.path;
        validate_relative_path(relative)
            .map_err(|_| ImportError::InvalidSourceName(relative.clone()))?;
        let target = files_root.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let part = target.with_file_name(format!(
            ".{}.part",
            target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("member")
        ));
        let result = match &file.origin {
            StageOrigin::Bundled(bytes) => write_bundled(&part, bytes),
            StageOrigin::Selected(path) => copy_selected(sources, path, &part),
        };
        let (sha256, size_bytes) = match result {
            Ok(value) => value,
            Err(error) => {
                let _ = fs::remove_file(&part);
                return Err(error);
            }
        };
        if size_bytes != file.member.size_bytes {
            let _ = fs::remove_file(&part);
            return Err(ImportError::SourceChanged {
                path: relative.clone(),
            });
        }
        if sha256 != file.member.sha256 {
            let _ = fs::remove_file(&part);
            return Err(ImportError::ChecksumMismatch {
                path: relative.clone(),
                expected: hex_of(&file.member.sha256),
                actual: hex_of(&sha256),
            });
        }
        fs::rename(&part, &target)?;
        sync_directory(target.parent().unwrap_or(files_root))?;
        staged.push(StagedFile {
            path: relative.clone(),
            sha256,
            size_bytes,
        });
    }
    staged.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(staged)
}

fn write_bundled(part: &Path, bytes: &[u8]) -> Result<(Digest, u64), ImportError> {
    let mut writer = File::create(part)?;
    writer.write_all(bytes)?;
    writer.sync_all()?;
    Ok((digest_bytes(bytes), bytes.len() as u64))
}

fn copy_selected(
    sources: &dyn AuthorizedSources,
    path: &str,
    part: &Path,
) -> Result<(Digest, u64), ImportError> {
    let mut reader = sources.open(path)?;
    let mut writer = File::create(part)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(ImportError::SourceChanged {
                path: path.to_owned(),
            })?;
        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read])?;
    }
    writer.sync_all()?;
    drop(writer);
    Ok((finish_digest(hasher), total))
}

fn digest_of_source(
    sources: &dyn AuthorizedSources,
    file: &SourceFileInfo,
) -> Result<Digest, ImportError> {
    let mut reader = sources.open(&file.path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(ImportError::SourceChanged {
                path: file.path.clone(),
            })?;
        if total > file.size_bytes {
            return Err(ImportError::SourceChanged {
                path: file.path.clone(),
            });
        }
        hasher.update(&buffer[..read]);
    }
    if total != file.size_bytes {
        return Err(ImportError::SourceChanged {
            path: file.path.clone(),
        });
    }
    Ok(finish_digest(hasher))
}

fn digest_bytes(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    finish_digest(hasher)
}

fn finish_digest(hasher: Sha256) -> Digest {
    let hex = hex_of_bytes(&hasher.finalize());
    Digest::of_hex(&hex).expect("sha256 is 64 lowercase hex characters")
}

fn hex_of(digest: &Digest) -> String {
    digest
        .to_string()
        .trim_start_matches("sha256:")
        .to_owned()
}

fn hex_of_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn validate_source_name(path: &str) -> Result<(), ImportError> {
    validate_relative_path(path).map_err(|_| ImportError::InvalidSourceName(path.to_owned()))
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), ImportError> {
    let part = target.with_file_name(format!(
        ".{}.part",
        target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("manifest")
    ));
    {
        let mut file = File::create(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&part, target)?;
    sync_directory(target.parent().unwrap_or(Path::new(".")))?;
    Ok(())
}

fn sync_directory(directory: &Path) -> Result<(), ImportError> {
    #[cfg(unix)]
    {
        File::open(directory)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
    }
    Ok(())
}

fn render_time(time: DateTime<Utc>) -> Time {
    Time::try_from(time.to_rfc3339_opts(SecondsFormat::Millis, true))
        .expect("rendered timestamp is RFC3339 with milliseconds")
}

fn bundled_license(digest: &Digest) -> Option<&'static [u8]> {
    static LICENSES: OnceLock<Vec<(Digest, &'static [u8])>> = OnceLock::new();
    let licenses = LICENSES.get_or_init(|| {
        let mut entries = Vec::new();
        let files: [&'static [u8]; 9] = [
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/qwen-apache-2.0.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/hunyuan-community.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/whisper-mit.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/silero-mit.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/funasr-model-1.1.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/paddleocr-apache-2.0.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/manga-ocr-apache-2.0.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/lama-apache-2.0.txt"
            )),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../catalog/licenses/comic-text-detector-readme.txt"
            )),
        ];
        for bytes in files {
            entries.push((digest_bytes(bytes), bytes));
        }
        entries
    });
    licenses
        .iter()
        .find(|(candidate, _)| candidate == digest)
        .map(|(_, bytes)| *bytes)
}
