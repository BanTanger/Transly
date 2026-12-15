use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use transly_app::jobs::{
    export_relative_path, EngineDiagnostics, JobHost, JobHostConfig, JobHostEvent,
    ModelCallObservation, ModelCallOutcome,
};
use transly_core::{
    ApiError, ContextMode, Digest, DocumentSummary, EffortLevel, ErrorCode, Id, JobEvent, JobState,
    JobSummary, Label, Lang, OutputFormat, ProviderKind, ProviderProfile, ProvenanceKind, Quality,
    SegmentPage, SegmentSummary, SelectedTranslationSummary, Stage, TextEntityKind, TextRange,
    Time, Translation, TranslationContext, TranslationOrigin, TranslationParameters,
    TranslationProvenance, TranslationQa, TranslationUsage, Validate, WarningCode,
};
use transly_runtime::engine::EngineLaunch;
use transly_runtime::llm::ProviderCredential;
use transly_runtime::secrets::default_store;
use transly_store::{Assets, CommitOutcome, Database, StoreError, UnitCommit};
use uuid::Uuid;

use crate::scenario_registry::ScenarioDescriptor;

pub const TERMINAL_TIMEOUT: Duration = Duration::from_secs(300);
pub const MODEL_START_TIMEOUT: Duration = Duration::from_secs(120);

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "local-model-job",
        description: "activate an installed Qwen3-4B, translate two segments offline, then unload",
        run: local_model_job,
    }]
}

fn local_model_job(arguments: &[String]) -> Result<(), String> {
    const TEXT: &str = "The quick brown fox jumps over the lazy dog.\nPlease review this pull request before Friday.";
    let usage = "usage: transly-driver scenario local-model-job --models-root <dir>";
    if wants_help(arguments) {
        println!("{usage}");
        return Ok(());
    }
    let [flag, root] = arguments else { return Err(usage.into()) };
    if flag != "--models-root" || !Path::new(root).is_dir() {
        return Err(usage.into());
    }
    let data = tempfile::tempdir().map_err(|error| error.to_string())?;
    let engine = engine_from_source(&EngineSource::Python(default_python()))?;
    let inner = JobHost::open(JobHostConfig::new(data.path(), engine).with_models_root(root))
        .map_err(|error| describe_error(&error))?;
    let list = inner.invoke("models_list", json!({})).map_err(|error| describe_error(&error))?;
    let asset = list["items"].as_array().into_iter().flatten()
        .find(|row| row["catalog_id"] == "qwen3-4b-q4_k_m")
        .and_then(|row| row["asset_id"].as_str())
        .ok_or("install qwen3-4b-q4_k_m under --models-root first")?;
    let args = json!({ "asset_id": asset });
    let loaded = inner.invoke("models_load", args.clone()).map_err(|error| describe_error(&error))?;
    let providers = inner.invoke("provider_list", json!({})).map_err(|error| describe_error(&error))?;
    let profile_id = loaded["profile_id"].as_str().ok_or("models_load returned no profile ID")?;
    let selected = providers["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == profile_id))
        .ok_or("loaded provider missing from provider_list")?;
    let profile = ProviderProfile::deserialize(selected).map_err(|error| error.to_string())?;
    if profile.kind != ProviderKind::Local || profile.model_ref.as_ref().map(Id::as_str) != Some(asset) {
        return Err("loaded provider does not select the installed local model".into());
    }
    if providers["default_profile_id"] != profile_id {
        return Err("loaded provider is not the default".into());
    }
    let host = Host {
        events: inner.subscribe(), inner, profile, source_lang: "en", target_lang: "zh-Hans",
    };
    let result = (|| {
        let created = host.call("create_text_job", json!({
            "client_request_id": new_client_request_id(),
            "text": TEXT,
            "source_lang": host.source_lang(),
            "options": { "target_lang": host.target_lang(), "output_format": "none" },
        }))?;
        let job: JobSummary = serde_json::from_value(created).map_err(|error| error.to_string())?;
        check(job.provider_profile_id.as_ref() == Some(host.profile_id()), || "Job ignored the local default".into())?;
        let terminal = host.wait_terminal(&job.id)?;
        require_succeeded(&terminal)?;
        let (_, segments) = host.list_all_segments(&document_id_of(&terminal)?)?;
        let [fox, review] = segments.as_slice() else {
            return Err(format!("expected two segments, got {}", segments.len()));
        };
        for (index, (segment, source)) in segments.iter().zip(TEXT.lines()).enumerate() {
            check(segment.ordinal as usize == index && segment.source_text.as_deref() == Some(source), || {
                format!("expected segment {index} to contain {source:?}, got {:?} at ordinal {}", segment.source_text, segment.ordinal)
            })?;
        }
        check_local_translations(&selected_text(&host, fox)?, &selected_text(&host, review)?)?;
        let unloaded = host.call("models_unload", args)?;
        check(unloaded["state"] == "stopped" && host.call("provider_list", json!({}))?["default_profile_id"].is_null(),
            || "unload did not clear the local selection".into())
    })();
    host.shutdown();
    result
}

fn check_local_translations(fox: &str, review: &str) -> Result<(), String> {
    let pull_request = |text: &str| {
        ["拉取请求", "合并请求", "Pull Request", "pull request", "PR"]
            .iter()
            .any(|term| text.contains(*term))
    };
    check(
        fox.contains('狐') && fox.contains(['跳', '跃']) && fox.contains(['狗', '犬'])
            && !pull_request(fox),
        || format!("segment 0 must describe a fox jumping over a dog, got {fox:?}"),
    )?;
    check(
        pull_request(review)
            && ["审", "检查", "查看", "评阅", "检视"].iter().any(|term| review.contains(*term))
            && ["周五", "星期五", "礼拜五"].iter().any(|day| review.contains(*day))
            && review.contains('前')
            && !review.contains('狐'),
        || format!("segment 1 must request a pull request review before Friday, got {review:?}"),
    )
}

#[test]
fn local_model_job_rejects_duplicated_swapped_or_unrelated_translations() {
    let fox = "快速的棕色狐狸跳过了懒狗。";
    let review = "请在周五之前审查这个拉取请求。";
    assert!(check_local_translations(fox, review).is_ok());
    assert!(check_local_translations("棕狐跃过懒犬。", "请在星期五前审核此 PR。").is_ok());
    assert!(check_local_translations(review, review).is_err());
    assert!(check_local_translations(fox, fox).is_err());
    assert!(check_local_translations(review, fox).is_err());
    assert!(check_local_translations("你好。", "再见。").is_err());
    assert!(check_local_translations(&format!("{fox}{review}"), review).is_err());
}

pub fn wants_help(arguments: &[String]) -> bool {
    arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
}

pub enum EngineSource {
    Packaged(PathBuf),
    Python(String),
}

pub struct Launch {
    pub provider_profile: PathBuf,
    pub engine: EngineSource,
    pub data_root: Option<PathBuf>,
}

pub fn parse_launch(arguments: &[String]) -> Result<Launch, String> {
    let mut provider_profile: Option<String> = None;
    let mut engine: Option<String> = None;
    let mut python: Option<String> = None;
    let mut data_root: Option<String> = None;

    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--provider-profile" => {
                let value = value_of(arguments, index)?;
                set_once(&mut provider_profile, value, "--provider-profile")?;
                index += 2;
            }
            "--engine" => {
                let value = value_of(arguments, index)?;
                set_once(&mut engine, value, "--engine")?;
                index += 2;
            }
            "--python" => {
                let value = value_of(arguments, index)?;
                set_once(&mut python, value, "--python")?;
                index += 2;
            }
            "--data-root" => {
                let value = value_of(arguments, index)?;
                set_once(&mut data_root, value, "--data-root")?;
                index += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let provider_profile = provider_profile
        .ok_or_else(|| "--provider-profile <provider-profile.json> is required".to_owned())?;
    let engine = match (engine, python) {
        (Some(path), None) => EngineSource::Packaged(PathBuf::from(path)),
        (None, Some(command)) => EngineSource::Python(command),
        (Some(_), Some(_)) => {
            return Err("--engine and --python are mutually exclusive".to_owned())
        }
        (None, None) => EngineSource::Python(default_python()),
    };

    Ok(Launch {
        provider_profile: PathBuf::from(provider_profile),
        engine,
        data_root: data_root.map(PathBuf::from),
    })
}

fn value_of(arguments: &[String], index: usize) -> Result<String, String> {
    arguments
        .get(index + 1)
        .cloned()
        .ok_or_else(|| format!("{} requires a value", arguments[index]))
}

fn set_once(slot: &mut Option<String>, value: String, flag: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        Err(format!("{flag} was given twice"))
    } else {
        Ok(())
    }
}

fn default_python() -> String {
    env::var("TRANSLY_TEST_PYTHON").unwrap_or_else(|_| {
        if cfg!(windows) {
            "python".to_owned()
        } else {
            "python3".to_owned()
        }
    })
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn engine_launch(launch: &Launch) -> Result<EngineLaunch, String> {
    engine_from_source(&launch.engine)
}

fn engine_from_source(source: &EngineSource) -> Result<EngineLaunch, String> {
    match source {
        EngineSource::Packaged(path) => {
            if !path.is_file() {
                return Err(format!("--engine is not a file: {}", path.display()));
            }
            let directory = path
                .parent()
                .map(Path::to_path_buf)
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| PathBuf::from("."));
            Ok(EngineLaunch::new(path.clone())
                .cwd(directory)
                .resource(path.clone()))
        }
        EngineSource::Python(command) => {
            let engine = repo_root().join("engine");
            let entry = engine.join("entry.py");
            if !entry.is_file() {
                return Err(format!("engine entry is missing: {}", entry.display()));
            }
            Ok(EngineLaunch::new(command.clone())
                .arg(&entry)
                .cwd(engine.clone())
                .env("PYTHONPATH", engine)
                .resource(&entry))
        }
    }
}

/// The real route file is a canonical `ProviderProfile` with `kind=cloud` and a
/// model-turn protocol the mock can answer. The key is not part of the file.
pub fn load_provider_profile(path: &Path) -> Result<ProviderProfile, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("read --provider-profile {}: {error}", path.display()))?;
    let profile: ProviderProfile = serde_json::from_str(&text)
        .map_err(|error| format!("--provider-profile is not a canonical ProviderProfile: {error}"))?;
    profile
        .validate()
        .map_err(|code| format!("--provider-profile is invalid: {code}"))?;
    if profile.kind != ProviderKind::Cloud {
        return Err("--provider-profile must be a cloud profile".to_owned());
    }
    if !matches!(
        profile.protocol,
        transly_core::Protocol::AnthropicMessages
            | transly_core::Protocol::OpenaiChat
            | transly_core::Protocol::OpenaiResponses
            | transly_core::Protocol::GeminiNative
    ) {
        return Err("--provider-profile needs a model-turn protocol".to_owned());
    }
    if !profile.enabled {
        return Err("--provider-profile must be enabled".to_owned());
    }
    if profile.models.translate.is_none() {
        return Err("--provider-profile needs models.translate".to_owned());
    }
    if profile.base_url.is_none() {
        return Err("--provider-profile needs base_url".to_owned());
    }
    if profile.api_key_ref.is_some() {
        return Err(
            "--provider-profile must not reference a stored key; the credential comes from TRANSLY_SMOKE_PROVIDER_TOKEN"
                .to_owned(),
        );
    }
    Ok(profile)
}

/// Read the one smoke credential. It stays in this process and in the Job
/// host's memory; it is never written to the profile, the engine, or a log.
pub fn smoke_credential() -> Result<ProviderCredential, String> {
    let token = env::var("TRANSLY_SMOKE_PROVIDER_TOKEN")
        .map_err(|_| "TRANSLY_SMOKE_PROVIDER_TOKEN is not set".to_owned())?;
    let token = token.trim();
    if token.is_empty() {
        return Err("TRANSLY_SMOKE_PROVIDER_TOKEN is empty".to_owned());
    }
    Ok(ProviderCredential::new(token.to_owned()))
}

/// Owns the data root for one driver run so a restarted host reads the same
/// database instead of a fresh one.
pub struct DriverRoot {
    path: PathBuf,
    _temporary: Option<tempfile::TempDir>,
}

impl DriverRoot {
    pub fn from_launch(launch: &Launch) -> Result<Self, String> {
        match &launch.data_root {
            Some(path) => {
                fs::create_dir_all(path)
                    .map_err(|error| format!("create --data-root {}: {error}", path.display()))?;
                let path = fs::canonicalize(path).map_err(|error| {
                    format!("resolve --data-root {}: {error}", path.display())
                })?;
                Ok(Self {
                    path,
                    _temporary: None,
                })
            }
            None => {
                let temporary =
                    tempfile::tempdir().map_err(|error| format!("create data root: {error}"))?;
                let path = temporary.path().to_path_buf();
                Ok(Self {
                    path,
                    _temporary: Some(temporary),
                })
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub struct Host {
    inner: JobHost,
    events: Receiver<JobHostEvent>,
    profile: ProviderProfile,
    source_lang: &'static str,
    target_lang: &'static str,
}

impl Host {
    pub fn open(launch: &Launch, root: &Path) -> Result<Self, String> {
        let profile = load_provider_profile(&launch.provider_profile)?;
        let credential = smoke_credential()?;
        let engine = engine_launch(launch)?;
        fs::create_dir_all(root)
            .map_err(|error| format!("create data root {}: {error}", root.display()))?;

        let config = JobHostConfig {
            data_root: root.to_path_buf(),
            engine,
            provider_profile: Some(profile.clone()),
            provider_credential: Some(credential),
            cloud_enabled: true,
            dispatcher: None,
            local_runtime: None,
            supervisor: None,
            secrets: Arc::from(default_store()),
            capture: Arc::new(transly_capture::FakePlatform::new()),
            workspace: None,
            worker: true,
            resources: None,
            models_root: None,
            model_installer: None,
        };
        let inner = JobHost::open(config).map_err(|error| format!("open job host: {error:?}"))?;
        let events = inner.subscribe();
        Ok(Self {
            inner,
            events,
            profile,
            source_lang: "ja",
            target_lang: "zh-Hans",
        })
    }

    pub fn profile_id(&self) -> &Id {
        &self.profile.id
    }

    pub fn source_lang(&self) -> &'static str {
        self.source_lang
    }

    pub fn target_lang(&self) -> &'static str {
        self.target_lang
    }

    pub fn shutdown(self) {
        self.inner.shutdown();
    }

    fn call(&self, command: &str, arguments: Value) -> Result<Value, String> {
        self.inner
            .invoke(command, arguments)
            .map_err(|error| format!("{command} failed: {}", describe_error(&error)))
    }

    pub fn expect_error(&self, command: &str, arguments: Value) -> Result<ApiError, String> {
        match self.inner.invoke(command, arguments) {
            Ok(_) => Err(format!("{command}: expected a typed error, got success")),
            Err(error) => Ok(error),
        }
    }

    pub fn create_text_job(&self, spec: &TextJobSpec<'_>) -> Result<JobSummary, String> {
        let value = self.call(
            "create_text_job",
            json!({
                "client_request_id": spec.client_request_id,
                "text": spec.text,
                "source_lang": spec.source_lang,
                "options": text_options(spec),
            }),
        )?;
        serde_json::from_value(value)
            .map_err(|error| format!("create_text_job: unexpected JobSummary: {error}"))
    }

    pub fn create_text_job_error(&self, spec: &TextJobSpec<'_>) -> Result<ApiError, String> {
        self.expect_error(
            "create_text_job",
            json!({
                "client_request_id": spec.client_request_id,
                "text": spec.text,
                "source_lang": spec.source_lang,
                "options": text_options(spec),
            }),
        )
    }

    pub fn get_job(&self, job_id: &Id) -> Result<JobSummary, String> {
        let value = self.call("get_job", json!({"job_id": job_id.as_str()}))?;
        serde_json::from_value(value).map_err(|error| format!("get_job: {error}"))
    }

    pub fn cancel_job(&self, job_id: &Id) -> Result<JobSummary, String> {
        let value = self.call("cancel_job", json!({"job_id": job_id.as_str()}))?;
        serde_json::from_value(value).map_err(|error| format!("cancel_job: {error}"))
    }

    pub fn resume_job(&self, job_id: &Id) -> Result<JobSummary, String> {
        let value = self.call("resume_job", json!({"job_id": job_id.as_str()}))?;
        serde_json::from_value(value).map_err(|error| format!("resume_job: {error}"))
    }

    pub fn get_document(&self, document_id: &Id) -> Result<DocumentSummary, String> {
        let value = self.call("get_document", json!({"document_id": document_id.as_str()}))?;
        serde_json::from_value(value).map_err(|error| format!("get_document: {error}"))
    }

    pub fn edit_source(
        &self,
        segment_id: &Id,
        source_text: &str,
        expected_source_revision: u32,
    ) -> Result<SegmentSummary, String> {
        let value = self.call(
            "edit_source",
            json!({
                "segment_id": segment_id.as_str(),
                "source_text": source_text,
                "expected_source_revision": expected_source_revision,
            }),
        )?;
        serde_json::from_value(value).map_err(|error| format!("edit_source: {error}"))
    }

    pub fn submit_manual_translation(
        &self,
        segment_id: &Id,
        text: &str,
        expected_source_revision: u32,
    ) -> Result<SelectedTranslationSummary, String> {
        let value = self.call(
            "submit_manual_translation",
            json!({
                "segment_id": segment_id.as_str(),
                "text": text,
                "expected_source_revision": expected_source_revision,
            }),
        )?;
        serde_json::from_value(value).map_err(|error| format!("submit_manual_translation: {error}"))
    }

    pub fn reorder_segments(
        &self,
        document_id: &Id,
        ordered_segment_ids: &[Id],
        expected_document_revision: u32,
    ) -> Result<DocumentSummary, String> {
        let ids: Vec<&str> = ordered_segment_ids.iter().map(Id::as_str).collect();
        let value = self.call(
            "reorder_segments",
            json!({
                "document_id": document_id.as_str(),
                "ordered_segment_ids": ids,
                "expected_document_revision": expected_document_revision,
            }),
        )?;
        serde_json::from_value(value).map_err(|error| format!("reorder_segments: {error}"))
    }

    pub fn select_translation(
        &self,
        segment_id: &Id,
        translation_id: &Id,
        expected_source_revision: u32,
    ) -> Result<SelectedTranslationSummary, String> {
        let value = self.call(
            "select_translation",
            json!({
                "segment_id": segment_id.as_str(),
                "translation_id": translation_id.as_str(),
                "expected_source_revision": expected_source_revision,
            }),
        )?;
        serde_json::from_value(value).map_err(|error| format!("select_translation: {error}"))
    }

    pub fn retranslate(&self, document_id: &Id) -> Result<JobSummary, String> {
        let value = self.call(
            "retranslate",
            json!({
                "document_id": document_id.as_str(),
                "options": {
                    "target_lang": self.target_lang,
                    "provider_profile_id": self.profile.id.as_str(),
                    "quality": Quality::Standard.as_str(),
                    "output_format": OutputFormat::None.as_str(),
                },
            }),
        )?;
        serde_json::from_value(value).map_err(|error| format!("retranslate: {error}"))
    }

    pub fn export_document(
        &self,
        document_id: &Id,
        output_format: OutputFormat,
    ) -> Result<JobSummary, String> {
        let value = self.call(
            "export_document",
            json!({
                "document_id": document_id.as_str(),
                "output_format": output_format.as_str(),
            }),
        )?;
        serde_json::from_value(value).map_err(|error| format!("export_document: {error}"))
    }

    pub fn list_job_warnings(&self, job_id: &Id) -> Result<Vec<transly_core::Warning>, String> {
        let mut cursor: Option<String> = None;
        let mut items = Vec::new();
        loop {
            let value = self.call(
                "list_job_warnings",
                json!({
                    "job_id": job_id.as_str(),
                    "cursor": cursor,
                    "limit": 100,
                }),
            )?;
            let page: transly_core::WarningPage =
                serde_json::from_value(value).map_err(|error| format!("list_job_warnings: {error}"))?;
            items.extend(page.items);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(items)
    }

    pub fn read_translation_text(
        &self,
        translation_id: &Id,
        version: u32,
    ) -> Result<String, String> {
        let mut offset = 0u32;
        let mut text = String::new();
        loop {
            let value = self.call(
                "read_text_range",
                json!({
                    "entity_kind": TextEntityKind::Translation.as_str(),
                    "entity_id": translation_id.as_str(),
                    "field": "text",
                    "version": version,
                    "offset": offset,
                    "max_bytes": 262144,
                }),
            )?;
            let range: TextRange =
                serde_json::from_value(value).map_err(|error| format!("read_text_range: {error}"))?;
            text.push_str(&range.text);
            match range.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        Ok(text)
    }

    /// Every page of one document, read through the product projection.
    pub fn list_all_segments(
        &self,
        document_id: &Id,
    ) -> Result<(u32, Vec<SegmentSummary>), String> {
        let mut cursor: Option<String> = None;
        let mut revision: Option<u32> = None;
        let mut items = Vec::new();
        loop {
            let value = self.call(
                "list_segments",
                json!({
                    "document_id": document_id.as_str(),
                    "cursor": cursor,
                    "limit": 100,
                    "document_revision": revision,
                }),
            )?;
            let page: SegmentPage =
                serde_json::from_value(value).map_err(|error| format!("list_segments: {error}"))?;
            match revision {
                None => revision = Some(page.document_revision),
                Some(expected) if expected != page.document_revision => {
                    return Err(format!(
                        "list_segments changed revision while paging: {expected} -> {}",
                        page.document_revision
                    ))
                }
                Some(_) => {}
            }
            items.extend(page.items);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok((revision.unwrap_or(0), items))
    }

    pub fn engine_diagnostics(&self) -> EngineDiagnostics {
        self.inner.engine_diagnostics()
    }

    pub fn observations(&self) -> Vec<ModelCallObservation> {
        self.inner.observations()
    }

    /// Wait for one Job's terminal state. Events are the primary signal; the
    /// snapshot is the fallback so a lost event cannot hang the driver.
    pub fn wait_terminal(&self, job_id: &Id) -> Result<TerminalJob, String> {
        let deadline = Instant::now() + TERMINAL_TIMEOUT;
        let mut events = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.events.recv_timeout(remaining) {
                Ok(JobHostEvent::Job(event)) => {
                    let terminal = event.job_id == *job_id && is_terminal(event.state);
                    events.push(event);
                    if terminal {
                        return Ok(TerminalJob {
                            summary: self.get_job(job_id)?,
                            events,
                        });
                    }
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let summary = self.get_job(job_id)?;
        if is_terminal(summary.state) {
            Ok(TerminalJob { summary, events })
        } else {
            Err(format!(
                "job {} did not reach a terminal state (state {}, stage {})",
                job_id.as_str(),
                summary.state.as_str(),
                summary.stage.as_str()
            ))
        }
    }

    pub fn create_text_job_and_wait(&self, spec: &TextJobSpec<'_>) -> Result<TerminalJob, String> {
        let created = self.create_text_job(spec)?;
        self.wait_terminal(&created.id)
    }

    /// Block until the text handler is inside the real provider call for this
    /// Job. This is the only cancellation barrier; there is no sleep.
    pub fn wait_model_request(&self, job_id: &Id) -> Result<ModelStart, String> {
        let deadline = Instant::now() + MODEL_START_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "job {} never started a model request",
                    job_id.as_str()
                ));
            }
            match self.events.recv_timeout(remaining) {
                Ok(JobHostEvent::ModelRequestStarted {
                    job_id: started,
                    generation,
                    stage,
                    segment_ids,
                }) if started == *job_id => {
                    return Ok(ModelStart {
                        generation,
                        stage,
                        segment_ids,
                    });
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!(
                        "job {} never started a model request",
                        job_id.as_str()
                    ))
                }
            }
        }
    }

    pub fn wait_model_request_finished(&self, job_id: &Id) -> Result<(), String> {
        let deadline = Instant::now() + MODEL_START_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "job {} never finished its model request",
                    job_id.as_str()
                ));
            }
            match self.events.recv_timeout(remaining) {
                Ok(JobHostEvent::ModelRequestFinished {
                    job_id: finished, ..
                }) if finished == *job_id => return Ok(()),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!(
                        "job {} never finished its model request",
                        job_id.as_str()
                    ))
                }
            }
        }
    }
}

pub struct TerminalJob {
    pub summary: JobSummary,
    pub events: Vec<JobEvent>,
}

pub struct ModelStart {
    pub generation: u32,
    pub stage: Stage,
    pub segment_ids: Vec<Id>,
}

pub struct TextJobSpec<'a> {
    pub client_request_id: &'a str,
    pub text: &'a str,
    pub source_lang: &'a str,
    pub target_lang: &'a str,
    pub provider_profile_id: &'a str,
    pub output_format: OutputFormat,
}

pub fn text_options(spec: &TextJobSpec<'_>) -> Value {
    json!({
        "quality": Quality::Standard.as_str(),
        "target_lang": spec.target_lang,
        "provider_profile_id": spec.provider_profile_id,
        "output_format": spec.output_format.as_str(),
        "bilingual": false,
        "polish": false,
        "allow_stale_user": false,
        "rerun_nonce": null,
        "selected_segment_ids": [],
        "pipeline_schema_version": 1,
    })
}

pub fn describe_error(error: &ApiError) -> String {
    serde_json::to_string(error).unwrap_or_else(|_| format!("{:?}", error.code))
}

pub fn is_terminal(state: JobState) -> bool {
    matches!(
        state,
        JobState::Succeeded | JobState::Failed | JobState::Cancelled
    )
}

pub fn new_id() -> Id {
    Id::try_from(Uuid::now_v7().to_string()).expect("UUIDv7")
}

pub fn new_client_request_id() -> String {
    Uuid::now_v7().to_string()
}

pub fn lang(value: &str) -> Lang {
    Lang::try_from(value).expect("language tag")
}

pub fn label(value: &str) -> Label {
    Label::try_from(value).expect("label")
}

pub fn digest(seed: u8) -> Digest {
    Digest::of_hex(&format!("{seed:02x}").repeat(32)).expect("digest")
}

pub fn check(condition: bool, message: impl FnOnce() -> String) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message())
    }
}

pub fn require_succeeded(terminal: &TerminalJob) -> Result<(), String> {
    if terminal.summary.state == JobState::Succeeded {
        return Ok(());
    }
    let detail = terminal
        .summary
        .error
        .as_ref()
        .map(|error| format!("{} at {}", error.code.as_str(), error.stage.as_str()))
        .unwrap_or_else(|| "no error projection".to_owned());
    Err(format!(
        "job {} ended {} ({detail})",
        terminal.summary.id.as_str(),
        terminal.summary.state.as_str()
    ))
}

pub fn require_cancelled(terminal: &TerminalJob) -> Result<(), String> {
    check(terminal.summary.state == JobState::Cancelled, || {
        format!(
            "job {} ended {} instead of cancelled",
            terminal.summary.id.as_str(),
            terminal.summary.state.as_str()
        )
    })
}

pub fn document_id_of(terminal: &TerminalJob) -> Result<Id, String> {
    terminal
        .summary
        .document_id
        .clone()
        .ok_or_else(|| format!("job {} has no document", terminal.summary.id.as_str()))
}

/// The text the user sees for a segment: the inline projection or the ranged
/// read when it is over the 4 KiB threshold.
pub fn selected_text(host: &Host, segment: &SegmentSummary) -> Result<String, String> {
    let translation = segment.selected_translation.as_ref().ok_or_else(|| {
        format!(
            "segment {} ({}) has no selected translation",
            segment.ordinal,
            segment.id.as_str()
        )
    })?;
    if let Some(text) = &translation.text {
        return Ok(text.clone());
    }
    host.read_translation_text(&translation.id, translation.version)
}

/// Every selected version in one document, keyed by stable Segment id.
pub fn selected_map(
    host: &Host,
    segments: &[SegmentSummary],
) -> Result<BTreeMap<Id, (Id, u32, String)>, String> {
    let mut map = BTreeMap::new();
    for segment in segments {
        if let Some(translation) = &segment.selected_translation {
            let text = selected_text(host, segment)?;
            map.insert(
                segment.id.clone(),
                (translation.id.clone(), translation.version, text),
            );
        }
    }
    Ok(map)
}

pub fn has_kana(text: &str) -> bool {
    text.chars().any(|character| {
        matches!(character as u32,
            0x3040..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9D)
    })
}

pub fn has_han(text: &str) -> bool {
    text.chars().any(|character| {
        matches!(character as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
    })
}

pub fn is_all_digits(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.chars().all(|character| character.is_ascii_digit())
}

pub fn observed_segment_ids(
    observations: &[ModelCallObservation],
    from: usize,
) -> BTreeSet<Id> {
    observations
        .iter()
        .skip(from)
        .flat_map(|observation| observation.segment_ids.iter().cloned())
        .collect()
}

pub fn contexts_of_blocked(
    observations: &[ModelCallObservation],
    from: usize,
    blocked: &Id,
) -> (usize, usize) {
    let mut slots = 0usize;
    let mut redacted = 0usize;
    for observation in observations.iter().skip(from) {
        for context in &observation.context_segment_ids {
            if context == blocked {
                slots += 1;
                if observation
                    .redacted_context_segment_ids
                    .iter()
                    .any(|id| id == blocked)
                {
                    redacted += 1;
                }
            }
        }
    }
    (slots, redacted)
}

pub fn observation_count(observations: &[ModelCallObservation]) -> usize {
    observations.len()
}

pub fn terminal_outcome(observations: &[ModelCallObservation]) -> BTreeMap<&'static str, usize> {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for observation in observations {
        let key = match &observation.outcome {
            ModelCallOutcome::Started => "started",
            ModelCallOutcome::Completed => "completed",
            ModelCallOutcome::Cancelled => "cancelled",
            ModelCallOutcome::Failed => "failed",
        };
        *counts.entry(key).or_default() += 1;
    }
    counts
}

/// The export Asset identity the app computes, so the driver can occupy its
/// destination and then prove the resumed export wrote it.
pub fn export_target(root: &Path, document_id: &Id, revision: u32) -> Result<PathBuf, String> {
    let relative = export_relative_path(document_id, revision, OutputFormat::Json, None);
    Ok(root.join(relative))
}

pub fn occupy_directory(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create export parent {}: {error}", parent.display()))?;
    }
    fs::create_dir_all(path)
        .map_err(|error| format!("occupy export path {}: {error}", path.display()))
}

pub fn clear_occupied_directory(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("clear export path {}: {error}", path.display())),
    }
}

/// Inject a late unit result through the real writer transaction. The value is
/// a valid Translation for an existing Segment; the transaction itself is what
/// must reject it.
pub fn inject_late_unit(
    root: &Path,
    job_id: &Id,
    generation: u32,
    document_id: &Id,
    document_revision: u32,
    segment_id: &Id,
    target_lang: &Lang,
) -> Result<Result<CommitOutcome, StoreError>, String> {
    let database = Database::open(root)
        .map_err(|error| format!("open store for late unit: {:?}", error))?;
    let assets =
        Assets::new(root).map_err(|error| format!("asset layout for late unit: {error:?}"))?;

    let unit = late_unit(
        job_id,
        generation,
        document_id,
        document_revision,
        segment_id,
        target_lang,
    )?;
    let outcome = database.commit_unit(&assets, unit, None);
    drop(database);
    Ok(outcome)
}

fn late_unit(
    job_id: &Id,
    generation: u32,
    document_id: &Id,
    document_revision: u32,
    segment_id: &Id,
    target_lang: &Lang,
) -> Result<UnitCommit, String> {
    let source_hash = digest(0xa0);
    let execution = digest(0xa1);
    let parameters = TranslationParameters {
        temperature: 0.0,
        top_p: None,
        top_k: None,
        thinking: false,
        effort: EffortLevel::None,
    };
    let translation = Translation {
        id: new_id(),
        segment_id: segment_id.clone(),
        target_lang: target_lang.clone(),
        version: 99,
        text: "late translation".to_owned(),
        origin: TranslationOrigin::Model,
        quality: Quality::Standard,
        provider_profile_id: None,
        provider_profile_revision: None,
        job_id: Some(job_id.clone()),
        source_revision: 1,
        input_fingerprint: source_hash.clone(),
        execution_fingerprint: execution.clone(),
        glossary_fingerprint: digest(0xa2),
        context: TranslationContext {
            mode: ContextMode::SentenceWindow,
            segment_ids: Vec::new(),
            source_revisions: Vec::new(),
            context_hash: digest(0xa3),
            prompt_template_version: label("v1"),
        },
        provenance: TranslationProvenance {
            model_label: label("late-model"),
            model_sha256: None,
            runtime_version: None,
            model_files: Vec::new(),
            template_hash: None,
            requested_execution_fingerprint: execution.clone(),
            parameters,
            usage: TranslationUsage {
                input_tokens: None,
                output_tokens: None,
            },
            provider_kind: ProvenanceKind::Cloud,
            source_text_hash: source_hash.clone(),
        },
        qa: TranslationQa {
            back_translation: None,
            flags: Vec::new(),
            reviewed: false,
        },
        is_selected: false,
        created_at: Time::try_from("2030-01-01T00:00:00.000Z").expect("time"),
    };

    Ok(UnitCommit {
        job_id: job_id.clone(),
        generation,
        stage: Stage::Translate,
        unit_key: digest(0xa4),
        effective_fingerprint: execution.clone(),
        input_fingerprint: source_hash,
        options_fingerprint: digest(0xa5),
        output_hash: digest(0xa6),
        document_id: Some(document_id.clone()),
        document_revision: Some(document_revision),
        assets: Vec::new(),
        translations: vec![translation],
        cues: Vec::new(),
        cue_segments: Vec::new(),
        committed_at: Time::try_from("2030-01-01T00:00:00.000Z").expect("time"),
    })
}

pub fn require_revision_conflict(
    outcome: Result<CommitOutcome, StoreError>,
    scenario: &str,
) -> Result<(), String> {
    match outcome {
        Err(StoreError::RevisionConflict) => Ok(()),
        Err(error) => Err(format!(
            "{scenario}: expected REVISION_CONFLICT, got store error {error:?}"
        )),
        Ok(outcome) => Err(format!(
            "{scenario}: expected REVISION_CONFLICT, commit returned {outcome:?}"
        )),
    }
}

pub fn segments_by_id(items: &[SegmentSummary]) -> BTreeMap<Id, SegmentSummary> {
    items
        .iter()
        .map(|segment| (segment.id.clone(), segment.clone()))
        .collect()
}

pub fn first_duplicate_pair(
    items: &[SegmentSummary],
) -> Option<(SegmentSummary, SegmentSummary)> {
    for (index, left) in items.iter().enumerate() {
        for right in items.iter().skip(index + 1) {
            let left_text = left.source_text.as_deref().unwrap_or("");
            let right_text = right.source_text.as_deref().unwrap_or("");
            if !left_text.is_empty() && left_text == right_text && left.id != right.id {
                return Some((left.clone(), right.clone()));
            }
        }
    }
    None
}

pub fn keyword_warning_segments(warnings: &[transly_core::Warning]) -> BTreeSet<Id> {
    warnings
        .iter()
        .filter(|warning| warning.code == WarningCode::KeywordBlocked)
        .flat_map(|warning| warning.segment_ids.iter().cloned())
        .collect()
}

pub fn code_is(error: &ApiError, code: ErrorCode) -> bool {
    error.code == code
}
