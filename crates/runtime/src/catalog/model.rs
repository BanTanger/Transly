//! Typed projection of the manifest schema in `docs/design/16-model-manager.md` §2.
//!
//! The wire format is the JSON Schema in `catalog/schema.json`. Every struct is
//! `deny_unknown_fields`: the catalog never grows a field without a
//! `schema_version` bump, so a stray key is a hard error rather than silently
//! ignored policy.
//!
//! Digests are `transly_core::values::Digest` (`sha256:<hex>`) internally but
//! serialize as bare lowercase hex, matching the schema.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use transly_core::values::Digest;

/// One installable variant. `id` is the catalog key, never a business entity id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub family: String,
    pub role: Role,
    pub origin: Origin,
    pub architecture: String,
    pub runtime: RuntimeKind,
    pub runtime_build: String,
    pub format: Format,
    pub quant: Quant,
    pub files: Vec<FileMember>,
    pub size_bytes: u64,
    #[serde(with = "hex_digest")]
    pub aggregate_sha256: Digest,
    pub license: License,
    pub minimum_hardware: Vec<HardwareRequirement>,
    pub chat_template: ChatTemplate,
    pub entrypoint: String,
    pub dependencies: Vec<String>,
}

impl Manifest {
    pub fn file(&self, path: &str) -> Option<&FileMember> {
        self.files.iter().find(|member| member.path == path)
    }

    pub fn license_text(&self) -> Option<&FileMember> {
        self.file(&self.license.text_path)
    }

    pub fn entrypoint_file(&self) -> Option<&FileMember> {
        self.file(&self.entrypoint)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub kind: OriginKind,
    pub repo: Option<String>,
    pub revision: String,
    pub provenance: Provenance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginKind {
    Huggingface,
    Modelscope,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    Catalog,
    UserVerified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileMember {
    pub path: String,
    pub kind: FileKind,
    #[serde(with = "hex_digest")]
    pub sha256: Digest,
    pub size_bytes: u64,
    pub shard_index: u32,
    pub shard_count: u32,
    pub sources: Vec<String>,
}

impl FileMember {
    /// Every source a member may be fetched from. Validation guarantees HTTPS
    /// and an immutable pin, so consumers may iterate without re-checking.
    pub fn https_sources(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Weights,
    Config,
    Tokenizer,
    Vocabulary,
    License,
    Template,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct License {
    pub code_id: String,
    pub weights_id: String,
    pub text_path: String,
    #[serde(with = "hex_digest")]
    pub text_sha256: Digest,
    pub source_url: String,
    pub requires_acceptance: bool,
    pub restrictions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HardwareRequirement {
    pub os: Os,
    pub arch: Arch,
    pub backend: Backend,
    pub ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub device_budget_bytes: u64,
    pub ctx_limit: u32,
    pub cpu_features: Vec<CpuFeature>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatTemplate {
    pub mode: TemplateMode,
    pub template_id: Option<String>,
    #[serde(default, with = "hex_digest::option")]
    pub sha256: Option<Digest>,
    pub thinking: Thinking,
    pub max_context_tokens: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Translate,
    Asr,
    Ocr,
    Detect,
    Inpaint,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Translate => "translate",
            Role::Asr => "asr",
            Role::Ocr => "ocr",
            Role::Detect => "detect",
            Role::Inpaint => "inpaint",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RuntimeKind {
    #[serde(rename = "llama.cpp")]
    LlamaCpp,
    #[serde(rename = "sherpa-onnx")]
    SherpaOnnx,
    #[serde(rename = "whisper.cpp")]
    WhisperCpp,
    #[serde(rename = "ctranslate2")]
    Ctranslate2,
    #[serde(rename = "transformers")]
    Transformers,
    #[serde(rename = "onnxruntime")]
    Onnxruntime,
    #[serde(rename = "torchscript")]
    Torchscript,
}

impl RuntimeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RuntimeKind::LlamaCpp => "llama.cpp",
            RuntimeKind::SherpaOnnx => "sherpa-onnx",
            RuntimeKind::WhisperCpp => "whisper.cpp",
            RuntimeKind::Ctranslate2 => "ctranslate2",
            RuntimeKind::Transformers => "transformers",
            RuntimeKind::Onnxruntime => "onnxruntime",
            RuntimeKind::Torchscript => "torchscript",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[serde(rename = "gguf")]
    Gguf,
    #[serde(rename = "whisper-ggml")]
    WhisperGgml,
    #[serde(rename = "onnx")]
    Onnx,
    #[serde(rename = "ctranslate2")]
    Ctranslate2,
    #[serde(rename = "safetensors")]
    Safetensors,
    #[serde(rename = "torchscript")]
    Torchscript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quant {
    #[serde(rename = "Q4_K_M")]
    Q4KM,
    #[serde(rename = "Q4_K_S")]
    Q4KS,
    #[serde(rename = "IQ4_XS")]
    Iq4Xs,
    #[serde(rename = "Q5_0")]
    Q50,
    #[serde(rename = "Q8_0")]
    Q80,
    #[serde(rename = "int8")]
    Int8,
    #[serde(rename = "int8_float16")]
    Int8Float16,
    #[serde(rename = "fp16")]
    Fp16,
    #[serde(rename = "fp32")]
    Fp32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Macos,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Arch {
    #[serde(rename = "aarch64")]
    Aarch64,
    #[serde(rename = "x86_64")]
    X86_64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Metal,
    Cuda,
    Vulkan,
    Rocm,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuFeature {
    Avx2,
    Neon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateMode {
    None,
    EmbeddedVerified,
    Bundled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thinking {
    Off,
    NotApplicable,
}

/// Bare lower-case hex on the wire, `sha256:`-prefixed in memory.
pub(crate) mod hex_digest {
    use super::Digest;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Digest, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(value.as_str().trim_start_matches("sha256:"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Digest, D::Error> {
        let raw = String::deserialize(deserializer)?;
        if raw.len() != 64
            || !raw
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(serde::de::Error::custom(
                "expected 64 lowercase hex characters",
            ));
        }
        Digest::of_hex(&raw).map_err(serde::de::Error::custom)
    }

    pub mod option {
        use super::Digest;
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn serialize<S: Serializer>(
            value: &Option<Digest>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(digest) => super::serialize(digest, serializer),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Digest>, D::Error> {
            let raw = Option::<String>::deserialize(deserializer)?;
            match raw {
                Some(raw) => {
                    if raw.len() != 64
                        || !raw
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    {
                        return Err(serde::de::Error::custom(
                            "expected 64 lowercase hex characters",
                        ));
                    }
                    Digest::of_hex(&raw)
                        .map(Some)
                        .map_err(serde::de::Error::custom)
                }
                None => Ok(None),
            }
        }
    }
}

/// Device budgets keyed by backend for admission.
pub type DeviceBudgets = BTreeMap<Backend, u64>;
