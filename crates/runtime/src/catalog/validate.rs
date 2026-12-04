//! Cross-field validation that JSON Schema cannot express
//! (`docs/design/16-model-manager.md` §2 rules 1-7).
//!
//! Every failure is `MANIFEST_INVALID` at the API boundary, but each variant
//! names the rule it broke so a builder log or a runtime diagnostic says which
//! member, digest or field is wrong instead of "invalid manifest".

use std::collections::HashSet;

use sha2::{Digest as _, Sha256};
use thiserror::Error;

use super::model::{
    Backend, CpuFeature, FileKind, Format, HardwareRequirement, Manifest, Os, OriginKind, Quant,
    Role, RuntimeKind, TemplateMode, Thinking,
};
use super::model::Digest;

/// Stable reason codes. The Tauri layer maps every one of these to
/// `MANIFEST_INVALID`; the string is for logs only.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ManifestError {
    #[error("schema_version must be 1")]
    SchemaVersion,
    #[error("invalid manifest id {0:?}")]
    InvalidId(String),
    #[error("family must be 1..=96 characters")]
    InvalidFamily,
    #[error("architecture must not be empty")]
    EmptyArchitecture,
    #[error("runtime_build must not be empty")]
    EmptyRuntimeBuild,
    #[error("path {path:?}: {reason}")]
    InvalidPath { path: String, reason: &'static str },
    #[error("member {path:?}: {reason}")]
    InvalidMember { path: String, reason: &'static str },
    #[error("duplicate member path {0:?}")]
    DuplicatePath(String),
    #[error("case-fold duplicate paths {first:?} and {second:?}")]
    CaseFoldDuplicate { first: String, second: String },
    #[error("GGUF shard set {prefix:?} does not cover 1..={count}")]
    ShardSet { prefix: String, count: u32 },
    #[error("size_bytes {declared} does not equal the member sum {actual}")]
    SizeMismatch { declared: u64, actual: u64 },
    #[error("aggregate_sha256 {declared} does not match the aggregate rule {computed}")]
    AggregateMismatch { declared: String, computed: String },
    #[error("entrypoint {0:?} does not reference a member")]
    EntrypointMissing(String),
    #[error("license.text_path {0:?} does not reference a license member")]
    LicenseTextMissing(String),
    #[error("license.text_sha256 does not match the license member digest")]
    LicenseDigestMismatch,
    #[error("license.source_url is not HTTPS")]
    LicenseSourceNotHttps,
    #[error("origin revision {revision:?} is not an immutable revision")]
    FloatingRevision { revision: String },
    #[error("origin.repo {0:?} is not owner/name")]
    InvalidRepo(String),
    #[error("local origin must have a null repo")]
    LocalRepoPresent,
    #[error("source {url:?} is not a pinned HTTPS URL")]
    UnpinnedSource { url: String },
    #[error("remote member {0:?} has no source")]
    MissingSource(String),
    #[error("local member {0:?} must not declare a source")]
    LocalSourcePresent(String),
    #[error("member {path:?} is not a shard but uses index/count {index}/{count}")]
    NotAShard { path: String, index: u32, count: u32 },
    #[error("member {path:?} does not name its GGUF split correctly")]
    BadShardName { path: String },
    #[error("runtime/format/quant {runtime}/{format}/{quant} is outside the bundled compatibility table")]
    IncompatibleRuntime {
        runtime: &'static str,
        format: &'static str,
        quant: &'static str,
    },
    #[error("role {role} cannot run on runtime {runtime}")]
    RoleRuntimeMismatch {
        role: &'static str,
        runtime: &'static str,
    },
    #[error("translate entries must be llama.cpp + gguf")]
    TranslateRuntimeMismatch,
    #[error("translate template must be bundled or embedded_verified with id and digest")]
    TemplateNotVerified,
    #[error("template {0:?} is not a reviewed template, or its digest differs from the reviewed bytes")]
    TemplateDigestMismatch(String),
    #[error("translate thinking must be off")]
    ThinkingEnabled,
    #[error("non-translate template must be mode none, null id/digest, not_applicable and ctx 0")]
    TemplateNotNone,
    #[error("minimum_hardware must not be empty")]
    EmptyHardware,
    #[error("hardware row available_ram_bytes exceeds ram_bytes")]
    AvailableRamExceedsPhysical,
    #[error("CPU hardware rows must have device_budget_bytes 0")]
    CpuBudgetNotZero,
    #[error("GPU hardware rows need a positive device budget")]
    GpuBudgetZero,
    #[error("hardware row cpu_features must be unique")]
    DuplicateCpuFeature,
    #[error("{field} is a placeholder value")]
    Placeholder { field: &'static str },
    #[error("dependency must not reference the entry itself")]
    SelfDependency,
    #[error("duplicate dependency {0:?}")]
    DuplicateDependency(String),
}

impl ManifestError {
    pub fn code(&self) -> &'static str {
        match self {
            ManifestError::SchemaVersion => "schema_version",
            ManifestError::InvalidId(_) => "id",
            ManifestError::InvalidFamily => "family",
            ManifestError::EmptyArchitecture => "architecture",
            ManifestError::EmptyRuntimeBuild => "runtime_build",
            ManifestError::InvalidPath { .. } => "path",
            ManifestError::InvalidMember { .. } => "member",
            ManifestError::DuplicatePath(_) | ManifestError::CaseFoldDuplicate { .. } => "duplicate_path",
            ManifestError::ShardSet { .. } | ManifestError::NotAShard { .. } | ManifestError::BadShardName { .. } => "shards",
            ManifestError::SizeMismatch { .. } => "size_bytes",
            ManifestError::AggregateMismatch { .. } => "aggregate_sha256",
            ManifestError::EntrypointMissing(_) => "entrypoint",
            ManifestError::LicenseTextMissing(_) | ManifestError::LicenseDigestMismatch => "license",
            ManifestError::LicenseSourceNotHttps => "license_source",
            ManifestError::FloatingRevision { .. } => "revision",
            ManifestError::InvalidRepo(_) | ManifestError::LocalRepoPresent => "origin",
            ManifestError::UnpinnedSource { .. }
            | ManifestError::MissingSource(_)
            | ManifestError::LocalSourcePresent(_) => "sources",
            ManifestError::IncompatibleRuntime { .. } => "runtime_table",
            ManifestError::RoleRuntimeMismatch { .. } | ManifestError::TranslateRuntimeMismatch => "role_runtime",
            ManifestError::TemplateNotVerified
            | ManifestError::TemplateDigestMismatch(_)
            | ManifestError::ThinkingEnabled
            | ManifestError::TemplateNotNone => "template",
            ManifestError::EmptyHardware => "hardware",
            ManifestError::AvailableRamExceedsPhysical
            | ManifestError::CpuBudgetNotZero
            | ManifestError::GpuBudgetZero
            | ManifestError::DuplicateCpuFeature => "hardware",
            ManifestError::Placeholder { .. } => "placeholder",
            ManifestError::SelfDependency | ManifestError::DuplicateDependency(_) => "dependencies",
        }
    }
}

/// `SHA256(UTF8(sorted by path: path + NUL + size + NUL + sha256 + LF))`.
pub fn aggregate_hex(files: &[super::model::FileMember]) -> String {
    let mut sorted: Vec<_> = files.iter().collect();
    sorted.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
    let mut hasher = Sha256::new();
    for member in sorted {
        hasher.update(member.path.as_bytes());
        hasher.update([0u8]);
        hasher.update(member.size_bytes.to_string().as_bytes());
        hasher.update([0u8]);
        hasher.update(member.sha256.as_str().trim_start_matches("sha256:"));
        hasher.update([b'\n']);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

impl Manifest {
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema_version != 1 {
            return Err(ManifestError::SchemaVersion);
        }
        validate_id(&self.id)?;
        if self.family.is_empty() || self.family.chars().count() > 96 {
            return Err(ManifestError::InvalidFamily);
        }
        if self.architecture.is_empty() {
            return Err(ManifestError::EmptyArchitecture);
        }
        if self.runtime_build.is_empty() {
            return Err(ManifestError::EmptyRuntimeBuild);
        }
        if is_placeholder(&self.runtime_build) {
            return Err(ManifestError::Placeholder {
                field: "runtime_build",
            });
        }
        validate_origin(self)?;
        validate_runtime_combination(self)?;
        validate_files(self)?;
        validate_license(self)?;
        validate_hardware(&self.minimum_hardware)?;
        validate_template(self)?;
        if self.dependencies.iter().any(|dependency| dependency == &self.id) {
            return Err(ManifestError::SelfDependency);
        }
        validate_dependencies(&self.dependencies)?;
        Ok(())
    }
}

fn validate_id(id: &str) -> Result<(), ManifestError> {
    let mut bytes = id.bytes();
    let first_ok = bytes
        .next()
        .map(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        .unwrap_or(false);
    let rest_ok = bytes.all(|byte| {
        byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'.' | b'_' | b'-')
    });
    if first_ok && rest_ok && id.len() <= 96 {
        Ok(())
    } else {
        Err(ManifestError::InvalidId(id.to_string()))
    }
}

fn validate_origin(manifest: &Manifest) -> Result<(), ManifestError> {
    let origin = &manifest.origin;
    match origin.kind {
        OriginKind::Huggingface => {
            let repo = origin.repo.as_deref().unwrap_or_default();
            if repo.split('/').count() != 2 || repo.split('/').any(str::is_empty) {
                return Err(ManifestError::InvalidRepo(repo.to_string()));
            }
            if !is_lower_hex(&origin.revision, 40) {
                return Err(ManifestError::FloatingRevision {
                    revision: origin.revision.clone(),
                });
            }
        }
        OriginKind::Modelscope => {
            if origin.repo.as_deref().unwrap_or_default().is_empty() {
                return Err(ManifestError::InvalidRepo(String::new()));
            }
            if origin.revision.is_empty() || is_floating_revision(&origin.revision) {
                return Err(ManifestError::FloatingRevision {
                    revision: origin.revision.clone(),
                });
            }
        }
        OriginKind::Local => {
            if origin.repo.is_some() {
                return Err(ManifestError::LocalRepoPresent);
            }
            if !is_lower_hex(&origin.revision, 64) {
                return Err(ManifestError::FloatingRevision {
                    revision: origin.revision.clone(),
                });
            }
        }
    }
    Ok(())
}

fn validate_runtime_combination(manifest: &Manifest) -> Result<(), ManifestError> {
    if !role_allows(manifest.role, manifest.runtime) {
        return Err(ManifestError::RoleRuntimeMismatch {
            role: manifest.role.as_str(),
            runtime: manifest.runtime.as_str(),
        });
    }
    if manifest.role == Role::Translate
        && (manifest.runtime != RuntimeKind::LlamaCpp || manifest.format != Format::Gguf)
    {
        return Err(ManifestError::TranslateRuntimeMismatch);
    }
    if !compatible(manifest.runtime, manifest.format, manifest.quant) {
        return Err(ManifestError::IncompatibleRuntime {
            runtime: manifest.runtime.as_str(),
            format: format_name(manifest.format),
            quant: quant_name(manifest.quant),
        });
    }
    Ok(())
}

fn validate_files(manifest: &Manifest) -> Result<(), ManifestError> {
    if manifest.files.is_empty() {
        return Err(ManifestError::InvalidMember {
            path: String::new(),
            reason: "files must not be empty",
        });
    }
    let local = manifest.origin.kind == OriginKind::Local;
    let mut paths = HashSet::new();
    let mut folded: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut shard_groups: Vec<(String, u32, Vec<u32>)> = Vec::new();

    for member in &manifest.files {
        validate_path(&member.path)?;
        if !paths.insert(member.path.clone()) {
            return Err(ManifestError::DuplicatePath(member.path.clone()));
        }
        // Paths are printable ASCII (`validate_path`), so the case-fold hazard
        // on APFS/NTFS is exactly ASCII lowercasing. The builder applies the
        // same rule; keeping any other fold here reopened the bypass where the
        // builder rejects a pair the runtime accepts.
        if let Some(other) = folded.insert(member.path.to_ascii_lowercase(), member.path.clone()) {
            return Err(ManifestError::CaseFoldDuplicate {
                first: other,
                second: member.path.clone(),
            });
        }
        if member.size_bytes == 0 {
            return Err(ManifestError::InvalidMember {
                path: member.path.clone(),
                reason: "size_bytes must be positive",
            });
        }
        if member.sources.len() != member.sources.iter().collect::<HashSet<_>>().len() {
            return Err(ManifestError::InvalidMember {
                path: member.path.clone(),
                reason: "sources must be unique",
            });
        }
        if local {
            if !member.sources.is_empty() {
                return Err(ManifestError::LocalSourcePresent(member.path.clone()));
            }
        } else {
            if member.sources.is_empty() {
                return Err(ManifestError::MissingSource(member.path.clone()));
            }
            for source in &member.sources {
                if !is_pinned_https(source) {
                    return Err(ManifestError::UnpinnedSource {
                        url: source.clone(),
                    });
                }
            }
        }
        let is_split = member.kind == FileKind::Weights
            && manifest.format == Format::Gguf
            && member.shard_count > 1;
        if !is_split {
            if member.shard_index != 1 || member.shard_count != 1 {
                return Err(ManifestError::NotAShard {
                    path: member.path.clone(),
                    index: member.shard_index,
                    count: member.shard_count,
                });
            }
            continue;
        }
        let Some((prefix, index, total)) = parse_gguf_shard(&member.path) else {
            return Err(ManifestError::BadShardName {
                path: member.path.clone(),
            });
        };
        if index != member.shard_index || total != member.shard_count {
            return Err(ManifestError::BadShardName {
                path: member.path.clone(),
            });
        }
        match shard_groups
            .iter_mut()
            .find(|(known, count, _)| *known == prefix && *count == total)
        {
            Some((_, _, indexes)) => indexes.push(index),
            None => shard_groups.push((prefix, total, vec![index])),
        }
    }

    for (prefix, count, mut indexes) in shard_groups {
        indexes.sort_unstable();
        let expected: Vec<u32> = (1..=count).collect();
        if indexes != expected {
            return Err(ManifestError::ShardSet { prefix, count });
        }
    }

    let actual: u64 = manifest.files.iter().map(|member| member.size_bytes).sum();
    if manifest.size_bytes != actual {
        return Err(ManifestError::SizeMismatch {
            declared: manifest.size_bytes,
            actual,
        });
    }
    let computed = aggregate_hex(&manifest.files);
    if manifest.aggregate_sha256.as_str() != format!("sha256:{computed}") {
        return Err(ManifestError::AggregateMismatch {
            declared: manifest.aggregate_sha256.to_string(),
            computed,
        });
    }
    if manifest.file(&manifest.entrypoint).is_none() {
        return Err(ManifestError::EntrypointMissing(manifest.entrypoint.clone()));
    }
    Ok(())
}

fn validate_license(manifest: &Manifest) -> Result<(), ManifestError> {
    if is_placeholder(&manifest.license.code_id) {
        return Err(ManifestError::Placeholder {
            field: "license.code_id",
        });
    }
    if is_placeholder(&manifest.license.weights_id) {
        return Err(ManifestError::Placeholder {
            field: "license.weights_id",
        });
    }
    if !manifest.license.source_url.starts_with("https://") {
        return Err(ManifestError::LicenseSourceNotHttps);
    }
    if manifest.license.restrictions.iter().any(String::is_empty) {
        return Err(ManifestError::InvalidMember {
            path: "license.restrictions".into(),
            reason: "restrictions must not contain empty strings",
        });
    }
    let Some(member) = manifest.file(&manifest.license.text_path) else {
        return Err(ManifestError::LicenseTextMissing(
            manifest.license.text_path.clone(),
        ));
    };
    if member.kind != FileKind::License {
        return Err(ManifestError::LicenseTextMissing(
            manifest.license.text_path.clone(),
        ));
    }
    if member.sha256 != manifest.license.text_sha256 {
        return Err(ManifestError::LicenseDigestMismatch);
    }
    Ok(())
}

fn validate_hardware(rows: &[HardwareRequirement]) -> Result<(), ManifestError> {
    if rows.is_empty() {
        return Err(ManifestError::EmptyHardware);
    }
    for row in rows {
        if row.ram_bytes == 0 || row.available_ram_bytes == 0 {
            return Err(ManifestError::InvalidMember {
                path: "minimum_hardware".into(),
                reason: "RAM values must be positive",
            });
        }
        if row.available_ram_bytes > row.ram_bytes {
            return Err(ManifestError::AvailableRamExceedsPhysical);
        }
        if row.backend == Backend::Cpu {
            if row.device_budget_bytes != 0 {
                return Err(ManifestError::CpuBudgetNotZero);
            }
        } else if row.device_budget_bytes == 0 {
            return Err(ManifestError::GpuBudgetZero);
        }
        let features: HashSet<CpuFeature> = row.cpu_features.iter().copied().collect();
        if features.len() != row.cpu_features.len() {
            return Err(ManifestError::DuplicateCpuFeature);
        }
        if row.backend == Backend::Metal && row.os != Os::Macos {
            return Err(ManifestError::InvalidMember {
                path: "minimum_hardware".into(),
                reason: "Metal is only available on macOS",
            });
        }
    }
    Ok(())
}

fn validate_template(manifest: &Manifest) -> Result<(), ManifestError> {
    let template = &manifest.chat_template;
    if manifest.role == Role::Translate {
        if !matches!(
            template.mode,
            TemplateMode::Bundled | TemplateMode::EmbeddedVerified
        ) {
            return Err(ManifestError::TemplateNotVerified);
        }
        let Some(template_id) = template.template_id.as_deref().filter(|id| !id.is_empty()) else {
            return Err(ManifestError::TemplateNotVerified);
        };
        if is_placeholder(template_id) {
            return Err(ManifestError::Placeholder {
                field: "chat_template.template_id",
            });
        }
        let Some(declared) = template.sha256.as_ref() else {
            return Err(ManifestError::TemplateNotVerified);
        };
        // A hash that is merely present proves nothing. `bundled` ships the
        // reviewed bytes and `embedded_verified` claims the GGUF carries the
        // same template, so both must equal the reviewed bytes for this id.
        if super::templates::digest(template_id).as_ref() != Some(declared) {
            return Err(ManifestError::TemplateDigestMismatch(
                template_id.to_string(),
            ));
        }
        if template.thinking != Thinking::Off {
            return Err(ManifestError::ThinkingEnabled);
        }
        if template.max_context_tokens == 0 {
            return Err(ManifestError::TemplateNotVerified);
        }
    } else {
        if template.mode != TemplateMode::None
            || template.template_id.is_some()
            || template.sha256.is_some()
            || template.thinking != Thinking::NotApplicable
            || template.max_context_tokens != 0
        {
            return Err(ManifestError::TemplateNotNone);
        }
    }
    Ok(())
}

fn validate_dependencies(dependencies: &[String]) -> Result<(), ManifestError> {
    let mut seen = HashSet::new();
    for dependency in dependencies {
        if dependency.is_empty() {
            return Err(ManifestError::InvalidMember {
                path: "dependencies".into(),
                reason: "dependency id must not be empty",
            });
        }
        if !seen.insert(dependency.as_str()) {
            return Err(ManifestError::DuplicateDependency(dependency.clone()));
        }
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<(), ManifestError> {
    let fail = |reason: &'static str| ManifestError::InvalidPath {
        path: path.to_string(),
        reason,
    };
    if path.is_empty() {
        return Err(fail("must not be empty"));
    }
    if path.len() > 180 {
        return Err(fail("longer than 180 bytes"));
    }
    if path.starts_with('/') {
        return Err(fail("absolute path"));
    }
    if path.contains('\\') {
        return Err(fail("backslash separator"));
    }
    if path.contains('\0') {
        return Err(fail("NUL byte"));
    }
    if !path.bytes().all(|byte| (0x20..0x7f).contains(&byte)) {
        return Err(fail("only printable ASCII is allowed"));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(fail("empty segment"));
        }
        if segment == "." || segment == ".." {
            return Err(fail("dot segment"));
        }
        if segment.ends_with(' ') || segment.ends_with('.') {
            return Err(fail("segment ends with space or dot"));
        }
        if segment
            .chars()
            .any(|ch| ch < ' ' || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(fail("character illegal on Windows"));
        }
        let stem = segment.split('.').next().unwrap_or(segment).to_lowercase();
        if matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul"
                | "com1" | "com2" | "com3" | "com4" | "com5" | "com6" | "com7" | "com8" | "com9"
                | "lpt1" | "lpt2" | "lpt3" | "lpt4" | "lpt5" | "lpt6" | "lpt7" | "lpt8" | "lpt9"
        ) {
            return Err(fail("Windows reserved name"));
        }
    }
    Ok(())
}

fn parse_gguf_shard(path: &str) -> Option<(String, u32, u32)> {
    let stem = path.strip_suffix(".gguf")?;
    let (prefix, total) = stem.rsplit_once("-of-")?;
    let (prefix, index) = prefix.rsplit_once('-')?;
    if prefix.is_empty() || index.len() != 5 || total.len() != 5 {
        return None;
    }
    let index = index.parse().ok()?;
    let total = total.parse().ok()?;
    Some((prefix.to_string(), index, total))
}

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_placeholder(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "tbd" | "todo" | "placeholder" | "unknown" | "pending" | "fixme" | "n/a" | "na"
    )
}

fn is_floating_revision(revision: &str) -> bool {
    matches!(
        revision.to_ascii_lowercase().as_str(),
        "main" | "master" | "latest" | "head" | "dev"
    )
}

fn is_pinned_https(source: &str) -> bool {
    let Ok(url) = url::Url::parse(source) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let parts: Vec<_> = url.path_segments().into_iter().flatten().collect();
    match url.host_str() {
        Some("huggingface.co") => {
            parts.len() >= 5
                && matches!(parts[2], "resolve" | "raw")
                && is_lower_hex(parts[3], 40)
        }
        Some("raw.githubusercontent.com") => parts.len() >= 4 && is_lower_hex(parts[2], 40),
        _ => false,
    }
}

fn role_allows(role: Role, runtime: RuntimeKind) -> bool {
    match role {
        Role::Translate => runtime == RuntimeKind::LlamaCpp,
        Role::Asr => matches!(
            runtime,
            RuntimeKind::WhisperCpp
                | RuntimeKind::SherpaOnnx
                | RuntimeKind::Ctranslate2
                | RuntimeKind::Onnxruntime
        ),
        Role::Ocr | Role::Detect | Role::Inpaint => matches!(
            runtime,
            RuntimeKind::Transformers | RuntimeKind::Onnxruntime | RuntimeKind::Torchscript
        ),
    }
}

fn compatible(runtime: RuntimeKind, format: Format, quant: Quant) -> bool {
    match (runtime, format) {
        (RuntimeKind::LlamaCpp, Format::Gguf) => matches!(
            quant,
            Quant::Q4KM | Quant::Q4KS | Quant::Iq4Xs | Quant::Q50 | Quant::Q80
        ),
        (RuntimeKind::WhisperCpp, Format::WhisperGgml) => {
            matches!(quant, Quant::Fp16 | Quant::Fp32)
        }
        (RuntimeKind::Ctranslate2, Format::Ctranslate2) => {
            matches!(quant, Quant::Int8 | Quant::Int8Float16 | Quant::Fp16)
        }
        (RuntimeKind::Transformers, Format::Safetensors) => {
            matches!(quant, Quant::Fp32 | Quant::Fp16)
        }
        (RuntimeKind::Onnxruntime, Format::Onnx) => matches!(
            quant,
            Quant::Int8 | Quant::Int8Float16 | Quant::Fp16 | Quant::Fp32
        ),
        (RuntimeKind::SherpaOnnx, Format::Onnx) => {
            matches!(quant, Quant::Int8 | Quant::Fp32)
        }
        (RuntimeKind::Torchscript, Format::Torchscript) => quant == Quant::Fp32,
        _ => false,
    }
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::Gguf => "gguf",
        Format::WhisperGgml => "whisper-ggml",
        Format::Onnx => "onnx",
        Format::Ctranslate2 => "ctranslate2",
        Format::Safetensors => "safetensors",
        Format::Torchscript => "torchscript",
    }
}

fn quant_name(quant: Quant) -> &'static str {
    match quant {
        Quant::Q4KM => "Q4_K_M",
        Quant::Q4KS => "Q4_K_S",
        Quant::Iq4Xs => "IQ4_XS",
        Quant::Q50 => "Q5_0",
        Quant::Q80 => "Q8_0",
        Quant::Int8 => "int8",
        Quant::Int8Float16 => "int8_float16",
        Quant::Fp16 => "fp16",
        Quant::Fp32 => "fp32",
    }
}

impl Manifest {
    /// Recompute the aggregate from members; used by tests and diagnostics.
    pub fn computed_aggregate(&self) -> Digest {
        let hex = aggregate_hex(&self.files);
        Digest::of_hex(&hex).expect("aggregate is always 64 hex characters")
    }
}
