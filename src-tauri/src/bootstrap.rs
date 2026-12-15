//! Resource-dir bootstrap from `docs/design/20-desktop-integration.md` §1 and §5.
//!
//! The packaged engine is always addressed through `app.path().resource_dir()`
//! and the staged `sidecar/transly-engine` directory. There is no PATH lookup,
//! no system Python fallback, and no shell command construction. The engine is
//! started through the T03 supervisor and stopped with a bounded deadline when
//! the app exits.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use transly_runtime::engine::{
    EngineError, EngineFailure, EngineLaunch, EngineSettings, EngineSupervisor, PROTOCOL_VERSION,
};

const SIDECAR_DIRECTORY: &str = "sidecar/transly-engine";
const MANIFEST_FILE: &str = "build-manifest.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootstrapError {
    NotPackaged,
    MissingResource(String),
    InvalidManifest(String),
    ProtocolMismatch { expected: u32, actual: u32 },
    UnsupportedHost,
}

impl std::fmt::Display for BootstrapError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BootstrapError::NotPackaged => formatter.write_str("sidecar engine is not staged"),
            BootstrapError::MissingResource(detail) => write!(formatter, "missing resource: {detail}"),
            BootstrapError::InvalidManifest(detail) => write!(formatter, "invalid build manifest: {detail}"),
            BootstrapError::ProtocolMismatch { expected, actual } => {
                write!(formatter, "engine protocol {actual} does not match {expected}")
            }
            BootstrapError::UnsupportedHost => formatter.write_str("unsupported host platform"),
        }
    }
}

impl std::error::Error for BootstrapError {}

#[derive(Clone, Debug, Deserialize)]
pub struct BuildManifest {
    pub product: String,
    pub version: String,
    pub build_id: String,
    pub platform: String,
    pub arch: String,
    pub minimum_os: String,
    pub minimum_os_measured: Option<String>,
    pub protocol_version: u32,
    pub data_schema_version: u32,
    pub readable_schema_min: u32,
    pub readable_schema_max: u32,
    pub engine_version: String,
    /// `None` for a release package, which ships no llama.cpp runtime (issue
    /// #121) and links to the pinned release from the model settings instead.
    pub llama_build: Option<String>,
    /// Empty for that same runtime-less release; the smoke profile names the
    /// backends it staged.
    pub backend_names: Vec<String>,
}

fn host_platform() -> Result<&'static str, BootstrapError> {
    if cfg!(target_os = "macos") {
        Ok("darwin")
    } else if cfg!(target_os = "windows") {
        Ok("windows")
    } else {
        Err(BootstrapError::UnsupportedHost)
    }
}

fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "unsupported"
    }
}

/// The manifest schema declares exactly one minimum OS per platform
/// (`docs/design/20-desktop-integration.md` §5). The measured value of the
/// staged runtime is disclosed separately and never replaces this field.
fn minimum_os_schema(platform: &str) -> &'static str {
    if platform == "windows" {
        "10.0.19045"
    } else {
        "13.0"
    }
}

fn version_tuple(value: &str) -> Option<Vec<u64>> {
    value
        .split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect()
}

fn is_semver(value: &str) -> bool {
    let core = value.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Mirror of the packager's local-path check: no `/x` or `C:\` in a string field.
fn contains_local_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes
        .windows(2)
        .any(|pair| pair[0] == b'/' && pair[1].is_ascii_alphabetic())
        || bytes
            .windows(3)
            .any(|window| window[0].is_ascii_alphabetic() && window[1] == b':' && window[2] == b'\\')
}

fn engine_file_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "transly-engine.exe"
    } else {
        "transly-engine"
    }
}

fn read_manifest(path: &Path) -> Result<BuildManifest, BootstrapError> {
    let bytes = fs::read(path).map_err(|error| {
        BootstrapError::MissingResource(format!("{}: {error}", path.display()))
    })?;
    let bytes = if bytes.starts_with(b"\xEF\xBB\xBF") {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    let manifest: BuildManifest = serde_json::from_slice(bytes).map_err(|error| {
        BootstrapError::InvalidManifest(format!("{}: {error}", path.display()))
    })?;
    if manifest.product != "Transly" {
        return Err(BootstrapError::InvalidManifest(
            "product is not Transly".to_owned(),
        ));
    }
    if manifest.protocol_version != PROTOCOL_VERSION {
        return Err(BootstrapError::ProtocolMismatch {
            expected: PROTOCOL_VERSION,
            actual: manifest.protocol_version,
        });
    }
    let platform = host_platform()?;
    if manifest.platform != platform {
        return Err(BootstrapError::InvalidManifest(format!(
            "platform {} does not match this host",
            manifest.platform
        )));
    }
    if manifest.arch != host_arch() {
        return Err(BootstrapError::InvalidManifest(format!(
            "arch {} does not match this host",
            manifest.arch
        )));
    }
    if manifest.readable_schema_min > manifest.readable_schema_max
        || manifest.data_schema_version < manifest.readable_schema_min
        || manifest.data_schema_version > manifest.readable_schema_max
        || manifest.readable_schema_min < 1
    {
        return Err(BootstrapError::InvalidManifest(
            "schema readable range is inconsistent".to_owned(),
        ));
    }
    if manifest.build_id.is_empty()
        || manifest.version.is_empty()
        || manifest.engine_version.is_empty()
        || manifest.minimum_os.is_empty()
        || manifest.llama_build.as_deref() == Some("")
    {
        return Err(BootstrapError::InvalidManifest(
            "one or more required manifest fields are empty".to_owned(),
        ));
    }
    if !is_semver(&manifest.version) {
        return Err(BootstrapError::InvalidManifest(
            "version is not SemVer".to_owned(),
        ));
    }
    if manifest.minimum_os != minimum_os_schema(platform) {
        return Err(BootstrapError::InvalidManifest(format!(
            "minimum_os {} is outside the declared schema ({})",
            manifest.minimum_os,
            minimum_os_schema(platform)
        )));
    }
    if let Some(measured) = manifest.minimum_os_measured.as_deref() {
        match (version_tuple(measured), version_tuple(&manifest.minimum_os)) {
            (Some(measured), Some(floor)) if measured >= floor => {}
            _ => {
                return Err(BootstrapError::InvalidManifest(format!(
                    "minimum_os_measured {measured} is below minimum_os {}",
                    manifest.minimum_os
                )));
            }
        }
    }
    let fields = [
        manifest.product.as_str(),
        manifest.version.as_str(),
        manifest.build_id.as_str(),
        manifest.platform.as_str(),
        manifest.arch.as_str(),
        manifest.minimum_os.as_str(),
        manifest.engine_version.as_str(),
        manifest.llama_build.as_deref().unwrap_or_default(),
    ];
    let has_path = fields.iter().any(|value| contains_local_path(value))
        || manifest
            .backend_names
            .iter()
            .any(|name| contains_local_path(name))
        || manifest
            .minimum_os_measured
            .as_deref()
            .is_some_and(contains_local_path);
    if has_path {
        return Err(BootstrapError::InvalidManifest(
            "manifest contains a local absolute path".to_owned(),
        ));
    }
    Ok(manifest)
}

/// Resolved package layout under the app's resource directory.
#[derive(Clone, Debug)]
pub struct PackageLayout {
    resources: PathBuf,
    manifest: BuildManifest,
}

impl PackageLayout {
    pub fn resolve(resources: &Path) -> Result<Self, BootstrapError> {
        let engine = resources.join(SIDECAR_DIRECTORY).join(engine_file_name());
        if !engine.is_file() {
            return Err(BootstrapError::NotPackaged);
        }
        let internal = engine
            .parent()
            .expect("engine executable has a parent")
            .join("_internal");
        if !internal.is_dir() {
            return Err(BootstrapError::MissingResource(
                "sidecar engine has no _internal directory".to_owned(),
            ));
        }
        let manifest_path = resources.join(MANIFEST_FILE);
        let manifest = read_manifest(&manifest_path)?;
        Ok(Self {
            resources: resources.to_path_buf(),
            manifest,
        })
    }

    pub fn engine_executable(&self) -> PathBuf {
        self.resources.join(SIDECAR_DIRECTORY).join(engine_file_name())
    }

    pub fn engine_directory(&self) -> PathBuf {
        self.engine_executable()
            .parent()
            .expect("engine executable has a parent")
            .to_path_buf()
    }

    pub fn manifest(&self) -> &BuildManifest {
        &self.manifest
    }

    /// Build the launch description. The executable is absolute; no argument,
    /// environment or PATH entry can select a Python interpreter.
    pub fn engine_launch(&self) -> EngineLaunch {
        self.engine_launch_with_ocr_paths(None, None)
    }

    /// Build the launch description with the per-process OCR resource env. The
    /// models root and workspace are granted once at bootstrap: the image path
    /// itself still varies per Job and travels through the closed unit payload,
    /// so a long-lived engine never relies on mutable process-wide env.
    pub fn engine_launch_with_ocr_paths(
        &self,
        model_root: Option<&Path>,
        workspace: Option<&Path>,
    ) -> EngineLaunch {
        let engine = self.engine_executable();
        let directory = self.engine_directory();
        let mut launch = EngineLaunch::new(engine.clone())
            .cwd(directory)
            .resource(engine)
            .resource(self.resources.join(MANIFEST_FILE));
        if let Some(root) = model_root {
            launch = launch.env("TRANSLY_MODEL_ASSETS", root);
        }
        if let Some(workspace) = workspace {
            launch = launch.env("TRANSLY_WORKSPACE", workspace);
        }
        launch
    }
}

impl BootstrapError {
    pub(crate) fn message_key(&self) -> &'static str {
        match self {
            Self::NotPackaged => "startup.engine_missing",
            Self::MissingResource(_) => "startup.resources_missing",
            Self::InvalidManifest(_) => "startup.manifest_invalid",
            Self::ProtocolMismatch { .. } => "startup.protocol_mismatch",
            Self::UnsupportedHost => "startup.unsupported",
        }
    }
}

fn engine_failure(error: &EngineError) -> &'static str {
    match error {
        EngineError::ResourceVerification(_) | EngineError::NotReady { component: Some(_) } => {
            "startup.resources_missing"
        }
        EngineError::HandshakeTimeout | EngineError::Timeout
        | EngineError::Failed(EngineFailure::Timeout) => "startup.engine_timeout",
        EngineError::ProtocolMismatch | EngineError::Failed(EngineFailure::Protocol(_)) => {
            "startup.protocol_mismatch"
        }
        EngineError::Spawn(_) | EngineError::Containment(_)
        | EngineError::Failed(EngineFailure::Spawn(_) | EngineFailure::Containment(_)) => {
            "startup.engine_spawn"
        }
        _ => "startup.engine_exited",
    }
}

/// Only a cold launch gets one automatic retry. Manual attempts never recurse.
pub(crate) fn start_engine(
    launch: &EngineLaunch,
    cold: bool,
    starting: impl Fn() -> bool,
) -> Result<EngineSupervisor, &'static str> {
    let settings = EngineSettings::default();
    let delay = settings.backoff.first().copied().filter(|_| cold);
    start_with_retry(delay, &starting, || {
        EngineSupervisor::start_cancellable(launch.clone(), settings.clone(), || !starting())
    })
}

fn start_with_retry<T>(
    delay: Option<Duration>,
    starting: impl Fn() -> bool,
    mut start: impl FnMut() -> Result<T, EngineError>,
) -> Result<T, &'static str> {
    let mut run = || {
        if !starting() {
            return Err(EngineError::Stopped);
        }
        start()
    };
    let error = match run() {
        Ok(engine) => return Ok(engine),
        Err(error) => error,
    };
    let transient = matches!(error,
        EngineError::HandshakeTimeout | EngineError::Timeout | EngineError::Io(_)
        | EngineError::Spawn(_) | EngineError::Failed(EngineFailure::Timeout
            | EngineFailure::IpcEof | EngineFailure::ProcessExit(_) | EngineFailure::Spawn(_))
    );
    if let Some(delay) = delay.filter(|_| transient && starting()) {
        crate::logging::log_event(crate::logging::LogEvent::new("warn", "bootstrap", engine_failure(&error)));
        std::thread::sleep(delay);
        return run().map_err(|error| engine_failure(&error));
    }
    Err(engine_failure(&error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn manifest(protocol: u32, platform: &str, arch: &str) -> serde_json::Value {
        serde_json::json!({
            "product": "Transly",
            "version": "0.1.0",
            "build_id": "abc123-smoke",
            "profile": "smoke",
            "platform": platform,
            "arch": arch,
            "minimum_os": if platform == "darwin" { "13.0" } else { "10.0.19045" },
            "minimum_os_measured": if platform == "darwin" { "26.0" } else { "10.0.19045" },
            "source_commit": "0".repeat(40),
            "source_dirty": false,
            "protocol_version": protocol,
            "data_schema_version": 1,
            "readable_schema_min": 1,
            "readable_schema_max": 1,
            "engine_version": "0.1.0",
            "llama_build": "8360 (test)",
            "backend_names": ["metal"],
            "runtime_provenance": {"source": "test"}
        })
    }

    fn fixture(document: &serde_json::Value) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("tempdir");
        let engine = root
            .path()
            .join(SIDECAR_DIRECTORY)
            .join(engine_file_name());
        fs::create_dir_all(engine.parent().unwrap()).expect("engine dir");
        fs::write(&engine, b"#!/bin/sh\nexit 0\n").expect("engine");
        fs::create_dir(engine.parent().unwrap().join("_internal")).expect("internal");
        fs::write(engine.parent().unwrap().join("_internal/base_library.zip"), b"").expect("zip");
        fs::write(
            root.path().join(MANIFEST_FILE),
            serde_json::to_vec(document).unwrap(),
        )
        .expect("manifest");
        root
    }

    fn host() -> (&'static str, &'static str) {
        (host_platform().unwrap(), host_arch())
    }

    #[test]
    fn resolves_the_packaged_engine_without_path_lookup() {
        let (platform, arch) = host();
        let root = fixture(&manifest(PROTOCOL_VERSION, platform, arch));
        let layout = PackageLayout::resolve(root.path()).expect("layout");
        assert_eq!(
            layout.engine_executable(),
            root.path().join(SIDECAR_DIRECTORY).join(engine_file_name())
        );
        assert_eq!(
            layout.engine_directory(),
            layout.engine_executable().parent().unwrap().to_path_buf()
        );
        let launch = layout.engine_launch();
        assert_eq!(launch.executable(), layout.engine_executable());
        assert!(!launch.executable().to_string_lossy().contains("python"));
    }

    #[test]
    fn accepts_a_utf8_bom_manifest() {
        let (platform, arch) = host();
        let root = fixture(&manifest(PROTOCOL_VERSION, platform, arch));
        let path = root.path().join(MANIFEST_FILE);
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend(fs::read(&path).unwrap());
        fs::write(&path, bytes).unwrap();
        PackageLayout::resolve(root.path()).expect("BOM manifest");
    }

    #[test]
    fn rejects_a_foreign_protocol() {
        let (platform, arch) = host();
        let root = fixture(&manifest(PROTOCOL_VERSION + 1, platform, arch));
        assert_eq!(
            PackageLayout::resolve(root.path()).unwrap_err(),
            BootstrapError::ProtocolMismatch {
                expected: PROTOCOL_VERSION,
                actual: PROTOCOL_VERSION + 1,
            }
        );
    }

    #[test]
    fn rejects_an_engine_without_internal() {
        let (platform, arch) = host();
        let root = fixture(&manifest(PROTOCOL_VERSION, platform, arch));
        fs::remove_dir_all(root.path().join(SIDECAR_DIRECTORY).join("_internal")).unwrap();
        assert!(matches!(
            PackageLayout::resolve(root.path()),
            Err(BootstrapError::MissingResource(_))
        ));
    }

    #[test]
    fn unpackaged_resources_are_a_development_run() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            PackageLayout::resolve(root.path()).unwrap_err(),
            BootstrapError::NotPackaged
        );
        assert_eq!(BootstrapError::NotPackaged.message_key(), "startup.engine_missing");
    }

    #[test]
    fn startup_retries_transient_failures_once_and_never_exposes_paths() {
        let mut attempts = 0;
        let result = start_with_retry(Some(Duration::ZERO), || true, || {
            attempts += 1;
            Err::<(), _>(EngineError::HandshakeTimeout)
        });
        assert_eq!(result, Err("startup.engine_timeout"));
        assert_eq!(attempts, 2);

        let mut attempts = 0;
        let result = start_with_retry(Some(Duration::ZERO), || true, || {
            attempts += 1;
            Err::<(), _>(EngineError::ResourceVerification("/private/path".into()))
        });
        assert_eq!(result, Err("startup.resources_missing"));
        assert_eq!(attempts, 1);
        assert_eq!(BootstrapError::InvalidManifest("/private/path".into()).message_key(), "startup.manifest_invalid");
    }

    #[test]
    fn a_manual_start_does_not_spawn_another_attempt() {
        let mut attempts = 0;
        let result = start_with_retry(None, || true, || {
            attempts += 1;
            Err::<(), _>(EngineError::Timeout)
        });
        assert_eq!(result, Err("startup.engine_timeout"));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn parses_a_manifest_with_a_trailing_newline() {
        let (platform, arch) = host();
        let root = fixture(&manifest(PROTOCOL_VERSION, platform, arch));
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(root.path().join(MANIFEST_FILE))
            .unwrap();
        file.write_all(b"\n").unwrap();
        let layout = PackageLayout::resolve(root.path()).expect("layout");
        assert_eq!(layout.manifest().protocol_version, PROTOCOL_VERSION);
        assert_eq!(layout.manifest().backend_names, vec!["metal".to_owned()]);
    }

    #[test]
    fn resolves_a_release_manifest_without_a_bundled_runtime() {
        let (platform, arch) = host();
        let mut document = manifest(PROTOCOL_VERSION, platform, arch);
        // A release package ships no llama.cpp runtime (issue #121): the
        // packaged manifest carries null and an empty backend list.
        document["llama_build"] = serde_json::Value::Null;
        document["backend_names"] = serde_json::json!([]);
        let root = fixture(&document);
        let layout = PackageLayout::resolve(root.path()).expect("runtime-less release");
        assert_eq!(layout.manifest().llama_build, None);
        assert!(layout.manifest().backend_names.is_empty());
    }

    #[test]
    fn rejects_a_manifest_with_a_local_path() {
        let (platform, arch) = host();
        let mut document = manifest(PROTOCOL_VERSION, platform, arch);
        document["llama_build"] = serde_json::json!("/Users/someone/llama.cpp");
        let root = fixture(&document);
        assert!(matches!(
            PackageLayout::resolve(root.path()),
            Err(BootstrapError::InvalidManifest(_))
        ));
    }

    #[test]
    fn rejects_a_measured_minimum_below_the_schema_floor() {
        let (platform, arch) = host();
        let mut document = manifest(PROTOCOL_VERSION, platform, arch);
        document["minimum_os_measured"] = serde_json::json!("12.0");
        let root = fixture(&document);
        assert!(matches!(
            PackageLayout::resolve(root.path()),
            Err(BootstrapError::InvalidManifest(_))
        ));
    }

    #[test]
    fn rejects_minimum_os_outside_the_declared_schema() {
        let (platform, arch) = host();
        let mut document = manifest(PROTOCOL_VERSION, platform, arch);
        document["minimum_os"] = serde_json::json!("26.0");
        let root = fixture(&document);
        assert!(matches!(
            PackageLayout::resolve(root.path()),
            Err(BootstrapError::InvalidManifest(_))
        ));
    }

    #[test]
    fn rejects_a_non_semver_version() {
        let (platform, arch) = host();
        let mut document = manifest(PROTOCOL_VERSION, platform, arch);
        document["version"] = serde_json::json!("0.1");
        let root = fixture(&document);
        assert!(matches!(
            PackageLayout::resolve(root.path()),
            Err(BootstrapError::InvalidManifest(_))
        ));
    }
}
