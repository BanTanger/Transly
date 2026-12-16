//! The one launch descriptor the guard accepts, and the fixed llama-server
//! argument list derived from it.
//!
//! There is no argv passthrough: every argument below comes from a typed field,
//! and the guard rebuilds the same list instead of trusting a string. The
//! descriptor arrives on the guard's stdin, never on a command line.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use transly_core::KvCacheType;

use crate::llm::error::{LlmError, LocalFailure};

pub(crate) const DESCRIPTOR_SCHEMA: u32 = 1;
pub(crate) const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024;
pub(super) const MAX_SOCKET_PATH_BYTES: usize = 100;

/// Where the local server is reachable. The WebView never sees either shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalEndpoint {
    UnixSocket(PathBuf),
    Loopback { port: u16 },
}

/// A validated, typed launch. Both the supervisor and the guard build the
/// command line from this.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LlamaLaunch {
    pub executable: PathBuf,
    pub model_path: PathBuf,
    pub alias: String,
    pub ctx_size: u32,
    pub kv_type_k: KvCacheType,
    pub kv_type_v: KvCacheType,
    pub gpu_layers: i32,
    pub api_key: String,
    pub endpoint: LocalEndpoint,
}

/// Wire form written to the guard's stdin as one JSON line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuardDescriptor {
    pub schema_version: u32,
    pub executable: String,
    pub model_path: String,
    pub alias: String,
    pub ctx_size: u32,
    pub kv_type_k: KvCacheType,
    pub kv_type_v: KvCacheType,
    pub gpu_layers: i32,
    pub api_key: String,
    pub endpoint: DescriptorEndpoint,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DescriptorEndpoint {
    UnixSocket { path: String },
    Loopback { port: u16 },
}

impl LlamaLaunch {
    /// Bounds every field so the supervisor never writes a descriptor the guard
    /// would have to reject.
    pub(crate) fn check(&self) -> Result<(), LlmError> {
        if !valid_alias(&self.alias) {
            return Err(LlmError::Guard("descriptor alias"));
        }
        if !valid_api_key(&self.api_key) {
            return Err(LlmError::Guard("descriptor key"));
        }
        if !(256..=1_048_576).contains(&self.ctx_size) {
            return Err(LlmError::Guard("descriptor ctx"));
        }
        if !(-1..=1024).contains(&self.gpu_layers) {
            return Err(LlmError::Guard("descriptor gpu layers"));
        }
        if let LocalEndpoint::UnixSocket(path) = &self.endpoint {
            validate_socket(path)?;
        }
        Ok(())
    }

    /// Re-check every field and freeze it into the wire form.
    pub(crate) fn descriptor(&self) -> Result<GuardDescriptor, LlmError> {
        self.check()?;
        let endpoint = match &self.endpoint {
            LocalEndpoint::UnixSocket(path) => DescriptorEndpoint::UnixSocket {
                path: path_string(path)?,
            },
            LocalEndpoint::Loopback { port } => DescriptorEndpoint::Loopback { port: *port },
        };
        Ok(GuardDescriptor {
            schema_version: DESCRIPTOR_SCHEMA,
            executable: path_string(&self.executable)?,
            model_path: path_string(&self.model_path)?,
            alias: self.alias.clone(),
            ctx_size: self.ctx_size,
            kv_type_k: self.kv_type_k,
            kv_type_v: self.kv_type_v,
            gpu_layers: self.gpu_layers,
            api_key: self.api_key.clone(),
            endpoint,
        })
    }

    /// The complete argument list. Fixed prompt batching for one slot, per
    /// `16-model-manager.md` §6.
    pub(crate) fn arguments(&self) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = Vec::new();
        arguments.push("-m".into());
        arguments.push(self.model_path.as_os_str().to_owned());
        arguments.push("--alias".into());
        arguments.push(self.alias.clone().into());
        match &self.endpoint {
            LocalEndpoint::UnixSocket(path) => {
                arguments.push("--host".into());
                arguments.push(path.as_os_str().to_owned());
            }
            LocalEndpoint::Loopback { port } => {
                arguments.push("--host".into());
                arguments.push("127.0.0.1".into());
                arguments.push("--port".into());
                arguments.push(port.to_string().into());
            }
        }
        arguments.push("--api-key".into());
        arguments.push(self.api_key.clone().into());
        arguments.push("-c".into());
        arguments.push(self.ctx_size.to_string().into());
        arguments.push("--cache-type-k".into());
        arguments.push(self.kv_type_k.as_str().into());
        arguments.push("--cache-type-v".into());
        arguments.push(self.kv_type_v.as_str().into());
        arguments.push("-ngl".into());
        arguments.push(self.gpu_layers.to_string().into());
        arguments.push("-np".into());
        arguments.push("1".into());
        arguments.push("-b".into());
        arguments.push("512".into());
        arguments.push("-ub".into());
        arguments.push("256".into());
        arguments.push("--cache-ram".into());
        arguments.push("1024".into());
        arguments.push("-fa".into());
        arguments.push(OsString::from(if self.gpu_layers == 0 {
            "off"
        } else {
            "on"
        }));
        arguments.push("--jinja".into());
        arguments.push("--no-webui".into());
        arguments
    }
}

impl GuardDescriptor {
    /// Server-side validation: the descriptor must be exactly the shape the
    /// supervisor writes, with an absolute executable, model and private
    /// endpoint, and no free-form field.
    pub(crate) fn validate(self) -> Result<LlamaLaunch, LlmError> {
        if self.schema_version != DESCRIPTOR_SCHEMA {
            return Err(LlmError::Guard("descriptor schema"));
        }
        let executable = validate_executable(Path::new(&self.executable))?;
        let model_path = validate_model(Path::new(&self.model_path))?;
        if !valid_alias(&self.alias) {
            return Err(LlmError::Guard("descriptor alias"));
        }
        if !valid_api_key(&self.api_key) {
            return Err(LlmError::Guard("descriptor key"));
        }
        if !(256..=1_048_576).contains(&self.ctx_size) {
            return Err(LlmError::Guard("descriptor ctx"));
        }
        if !(-1..=1024).contains(&self.gpu_layers) {
            return Err(LlmError::Guard("descriptor gpu layers"));
        }
        let endpoint = match self.endpoint {
            DescriptorEndpoint::UnixSocket { path } => {
                if !cfg!(unix) {
                    return Err(LlmError::Guard("descriptor endpoint"));
                }
                LocalEndpoint::UnixSocket(validate_socket(Path::new(&path))?)
            }
            DescriptorEndpoint::Loopback { port } => {
                if cfg!(unix) {
                    return Err(LlmError::Guard("descriptor endpoint"));
                }
                LocalEndpoint::Loopback { port }
            }
        };
        Ok(LlamaLaunch {
            executable,
            model_path,
            alias: self.alias,
            ctx_size: self.ctx_size,
            kv_type_k: self.kv_type_k,
            kv_type_v: self.kv_type_v,
            gpu_layers: self.gpu_layers,
            api_key: self.api_key,
            endpoint,
        })
    }
}

fn path_string(path: &Path) -> Result<String, LlmError> {
    if !path.is_absolute() {
        return Err(LlmError::Local(LocalFailure::InvalidEndpoint));
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or(LlmError::Local(LocalFailure::InvalidEndpoint))
}

/// The only executable the guard will ever spawn: an absolute, canonical,
/// executable `llama-server*` file.
pub(crate) fn validate_executable(path: &Path) -> Result<PathBuf, LlmError> {
    if !path.is_absolute() {
        return Err(LlmError::Local(LocalFailure::MissingExecutable));
    }
    let canonical =
        std::fs::canonicalize(path).map_err(|_| LlmError::Local(LocalFailure::MissingExecutable))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|_| LlmError::Local(LocalFailure::MissingExecutable))?;
    if !metadata.is_file() || !is_llama_server(&canonical) {
        return Err(LlmError::Local(LocalFailure::MissingExecutable));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(LlmError::Local(LocalFailure::MissingExecutable));
        }
    }
    Ok(canonical)
}

fn is_llama_server(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    // Accept the plain resource name and a target-suffixed packaging name, but
    // never a shell or an unrelated binary.
    name.starts_with("llama-server")
}

pub(crate) fn validate_model(path: &Path) -> Result<PathBuf, LlmError> {
    if !path.is_absolute() {
        return Err(LlmError::Local(LocalFailure::MissingModel));
    }
    let canonical =
        std::fs::canonicalize(path).map_err(|_| LlmError::Local(LocalFailure::MissingModel))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|_| LlmError::Local(LocalFailure::MissingModel))?;
    if !metadata.is_file() {
        return Err(LlmError::Local(LocalFailure::MissingModel));
    }
    let is_gguf = canonical
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"));
    if !is_gguf {
        return Err(LlmError::Local(LocalFailure::MissingModel));
    }
    Ok(canonical)
}

fn validate_socket(path: &Path) -> Result<PathBuf, LlmError> {
    if !path.is_absolute() {
        return Err(LlmError::Guard("socket path"));
    }
    if path.as_os_str().len() > MAX_SOCKET_PATH_BYTES {
        return Err(LlmError::Guard("socket path too long"));
    }
    let parent = path
        .parent()
        .ok_or(LlmError::Guard("socket path has no parent"))?;
    if !parent.is_dir() {
        return Err(LlmError::Guard("socket directory is missing"));
    }
    if path.is_dir() {
        return Err(LlmError::Guard("socket path is a directory"));
    }
    Ok(path.to_path_buf())
}

fn valid_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 128
        && !alias.chars().any(|character| character.is_control())
}

fn valid_api_key(key: &str) -> bool {
    (8..=256).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> LlamaLaunch {
        LlamaLaunch {
            executable: PathBuf::from("/nonexistent/llama-server"),
            model_path: PathBuf::from("/models/model.gguf"),
            alias: "qwen3-4b".to_owned(),
            ctx_size: 4096,
            kv_type_k: KvCacheType::Q8_0,
            kv_type_v: KvCacheType::Q8_0,
            gpu_layers: 99,
            api_key: "0123456789abcdef".to_owned(),
            endpoint: LocalEndpoint::UnixSocket(PathBuf::from("/tmp/x/llama.sock")),
        }
    }

    #[test]
    fn arguments_are_a_fixed_allowlist() {
        let arguments: Vec<String> = launch()
            .arguments()
            .into_iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(arguments[0], "-m");
        assert!(arguments.contains(&"-np".to_owned()));
        assert_eq!(arguments[arguments.len() - 2], "--jinja");
        assert_eq!(arguments[arguments.len() - 1], "--no-webui");
        let joined = arguments.join(" ");
        assert!(!joined.contains("sh -c"));
        assert!(!joined.contains("--backend"));
    }

    #[test]
    fn cpu_launch_turns_flash_attention_off() {
        let mut launch = launch();
        launch.gpu_layers = 0;
        let arguments: Vec<String> = launch
            .arguments()
            .into_iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let position = arguments.iter().position(|arg| arg == "-fa").unwrap();
        assert_eq!(arguments[position + 1], "off");
    }

    #[test]
    fn descriptor_round_trips_and_rejects_unknown_fields() {
        let descriptor = GuardDescriptor {
            schema_version: DESCRIPTOR_SCHEMA,
            executable: "/x/llama-server".to_owned(),
            model_path: "/x/model.gguf".to_owned(),
            alias: "a".to_owned(),
            ctx_size: 4096,
            kv_type_k: KvCacheType::F16,
            kv_type_v: KvCacheType::F16,
            gpu_layers: -1,
            api_key: "0123456789abcdef".to_owned(),
            endpoint: DescriptorEndpoint::UnixSocket {
                path: "/tmp/x/llama.sock".to_owned(),
            },
        };
        let wire = serde_json::to_string(&descriptor).unwrap();
        assert!(wire.contains("\"schema_version\":1"));
        let parsed: GuardDescriptor = serde_json::from_str(&wire).unwrap();
        assert_eq!(parsed.schema_version, DESCRIPTOR_SCHEMA);
        let with_extra = wire.replacen("{\"schema_version\"", "{\"shell\":\"sh\",\"schema_version\"", 1);
        assert!(serde_json::from_str::<GuardDescriptor>(&with_extra).is_err());
    }

    #[test]
    fn api_key_shape_is_bounded() {
        assert!(valid_api_key("0123456789abcdef"));
        assert!(!valid_api_key("short"));
        assert!(!valid_api_key("has space in it"));
    }
}
