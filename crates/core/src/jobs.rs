//! Job execution state from `docs/design/15-data-model.md` §2.7.
//!
//! `Job.error` is the only place a failure lands, and it accepts `ErrorCode`
//! plus an optional `video_link` domain qualifier. Transport codes never appear.

use crate::enums::{
    AttemptReason, DomainCode, ErrorCode, ErrorDomain, JobState, OutputFormat, Pipeline, Quality,
    Stage, TerminalOutcome,
};
use crate::entities::{ProviderDefaults, ProviderRuntime, Progress, Warning};
use crate::values::{Digest, Id, Label, Lang, Time, Validate, Validation};
use crate::workflow::stage_in_pipeline;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: Id,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub document_id: Option<Id>,
    pub pipeline: Pipeline,
    pub state: JobState,
    pub stage: Stage,
    #[schemars(range(min = 1))]
    pub attempt: u32,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub client_request_id: Id,
    pub idempotency_key: Digest,
    pub input_fingerprint: Digest,
    pub options_fingerprint: Digest,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub provider_profile_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub provider_profile_revision: Option<u32>,
    pub execution_fingerprint: Digest,
    pub execution: JobExecution,
    pub options: JobOptions,
    pub checkpoint: JobCheckpoint,
    pub progress: Progress,
    pub warnings: Vec<Warning>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub error: Option<JobError>,
    pub cancel_requested: bool,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub terminal_outcome: Option<TerminalOutcome>,
    pub event_seq: u64,
    pub created_at: Time,
    pub updated_at: Time,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub finished_at: Option<Time>,
}

impl Validate for Job {
    fn validate(&self) -> Validation {
        if self.attempt < 1 || self.generation < 1 {
            return Err("INVALID_ARGUMENT");
        }
        if !stage_in_pipeline(self.pipeline, self.stage) {
            return Err("INVALID_ARGUMENT");
        }
        if self.provider_profile_id.is_some() && self.provider_profile_revision.is_none() {
            return Err("INVALID_ARGUMENT");
        }
        if self.created_at > self.updated_at {
            return Err("INVALID_ARGUMENT");
        }
        if matches!(self.state, JobState::Succeeded | JobState::Failed | JobState::Cancelled)
            && (self.stage != Stage::Cleanup || self.finished_at.is_none()) {
            return Err("INVALID_ARGUMENT");
        }
        if self.cancel_requested
            && !matches!(self.state, JobState::Cancelling | JobState::Cancelled)
        {
            return Err("INVALID_ARGUMENT");
        }
        match self.state {
            JobState::Succeeded => {
                if self.terminal_outcome != Some(TerminalOutcome::Succeeded)
                    || self.error.is_some()
                {
                    return Err("INVALID_ARGUMENT");
                }
            }
            JobState::Failed => {
                if self.terminal_outcome != Some(TerminalOutcome::Failed) || self.error.is_none() {
                    return Err("INVALID_ARGUMENT");
                }
            }
            JobState::Cancelled => {
                if self.terminal_outcome != Some(TerminalOutcome::Cancelled)
                    || self.error.is_some()
                {
                    return Err("INVALID_ARGUMENT");
                }
            }
            JobState::Queued
            | JobState::WaitingResource
            | JobState::WaitingInput
            | JobState::Interrupted => {
                if self.terminal_outcome.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
            }
            JobState::Running | JobState::Cancelling => {}
        }
        self.options.validate()?;
        self.execution.validate()?;
        self.checkpoint.validate()?;
        self.progress.validate()?;
        for warning in &self.warnings {
            warning.validate()?;
        }
        if let Some(error) = &self.error {
            error.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobError {
    pub code: ErrorCode,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub domain: Option<ErrorDomain>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub domain_code: Option<DomainCode>,
    pub stage: Stage,
    pub retryable: bool,
    pub message_key: Label,
    pub details: JobErrorDetails,
}

impl Validate for JobError {
    fn validate(&self) -> Validation {
        match (self.domain, self.domain_code) {
            (None, None) => Ok(()),
            (Some(domain), Some(code)) if domain == code.domain() => Ok(()),
            _ => Err("INVALID_ARGUMENT"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobErrorDetails {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub segment_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub asset_id: Option<Id>,
    /// The missing dependency's stable name (a Python module, an external binary, or a model id).
    #[serde(default, deserialize_with = "crate::values::required_nullable")]
    pub component: Option<Label>,
    /// Durable consent request. Approval applies only to this Job and catalog model.
    #[serde(default, deserialize_with = "crate::values::required_nullable")]
    pub model_download: Option<ModelDownloadConsent>,
    /// Full ModelManager failure detail; raw transport diagnostics stay in the model log.
    #[serde(default, deserialize_with = "crate::values::required_nullable")]
    pub model_install_error: Option<ModelInstallError>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelDownloadConsent {
    pub catalog_id: Label,
    pub generation: u32,
    pub size_bytes: u64,
    pub source_url: String,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub license: Option<ModelLicenseSummary>,
    pub decision: ModelDownloadDecision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelDownloadDecision {
    Pending,
    Approved,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelLicenseSummary {
    pub name: String,
    pub text_sha256: String,
    pub restrictions: Vec<String>,
    pub requires_acceptance: bool,
    pub accepted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelInstallError {
    pub code: String,
    pub retryable: bool,
    pub message_key: String,
    pub action_ids: Vec<String>,
    #[serde(default, deserialize_with = "crate::values::required_nullable")]
    pub diagnostic_id: Option<String>,
    #[serde(default, deserialize_with = "crate::values::required_nullable")]
    pub dependency: Option<String>,
}

impl Validate for JobErrorDetails {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobOptions {
    pub quality: Quality,
    pub target_lang: Lang,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub provider_profile_id: Option<Id>,
    /// Explicit source language for media pipelines (video/audio); `None` means
    /// auto-detect. Only `video_link` consumes it today.
    #[serde(default, deserialize_with = "crate::values::required_nullable")]
    pub source_lang: Option<Lang>,
    pub output_format: OutputFormat,
    pub bilingual: bool,
    pub polish: bool,
    pub allow_stale_user: bool,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub rerun_nonce: Option<String>,
    #[schemars(length(max = 100000))]
    pub selected_segment_ids: Vec<Id>,
    pub keyword_rules_version: Label,
    #[schemars(range(min = 1, max = 1))]
    pub pipeline_schema_version: u32,
}

impl Validate for JobOptions {
    fn validate(&self) -> Validation {
        if self.target_lang.is_unknown() || self.pipeline_schema_version != 1 {
            return Err("INVALID_ARGUMENT");
        }
        let mut seen = std::collections::BTreeSet::new();
        if !self
            .selected_segment_ids
            .iter()
            .all(|id| seen.insert(id.as_str()))
        {
            return Err("INVALID_ARGUMENT");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobExecution {
    pub requested_fingerprint: Digest,
    pub attempts: Vec<JobAttempt>,
}

impl Validate for JobExecution {
    fn validate(&self) -> Validation {
        if self.attempts.is_empty() {
            return Err("INVALID_ARGUMENT");
        }
        let mut previous = 0;
        for attempt in &self.attempts {
            if attempt.attempt <= previous {
                return Err("INVALID_ARGUMENT");
            }
            previous = attempt.attempt;
            attempt.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobAttempt {
    #[schemars(range(min = 1))]
    pub attempt: u32,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub effective_fingerprint: Digest,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub model_asset_id: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub model_manifest_hash: Option<Digest>,
    pub model_file_hashes: Vec<Digest>,
    pub parameters: JobAttemptParameters,
    pub reason: AttemptReason,
    pub committed_any: bool,
}

impl Validate for JobAttempt {
    fn validate(&self) -> Validation {
        if self.attempt < 1 || self.generation < 1 {
            return Err("INVALID_ARGUMENT");
        }
        self.parameters.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobAttemptParameters {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub runtime: Option<ProviderRuntime>,
    pub defaults: ProviderDefaults,
    pub quality: Quality,
}

impl Validate for JobAttemptParameters {
    fn validate(&self) -> Validation {
        if let Some(runtime) = &self.runtime {
            runtime.validate()?;
        }
        self.defaults.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobCheckpoint {
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub stage: Stage,
    pub input_fingerprint: Digest,
    pub options_fingerprint: Digest,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub document_revision: Option<u32>,
    pub committed_units: Vec<CommittedUnit>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub asr: Option<AsrCheckpoint>,
    pub volatile_input_required: bool,
}

impl Validate for JobCheckpoint {
    fn validate(&self) -> Validation {
        if self.version != 1 {
            return Err("INVALID_ARGUMENT");
        }
        let mut seen = std::collections::BTreeSet::new();
        for unit in &self.committed_units {
            if !seen.insert(unit.key.as_str()) {
                return Err("INVALID_ARGUMENT");
            }
            unit.validate()?;
        }
        if let Some(asr) = &self.asr {
            asr.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommittedUnit {
    pub key: Digest,
    #[schemars(range(min = 1))]
    pub generation: u32,
    pub effective_fingerprint: Digest,
    pub output_asset_ids: Vec<Id>,
    pub translation_ids: Vec<Id>,
    pub output_hash: Digest,
}

impl Validate for CommittedUnit {
    fn validate(&self) -> Validation {
        if self.generation < 1 {
            return Err("INVALID_ARGUMENT");
        }
        let mut assets = std::collections::BTreeSet::new();
        if !self
            .output_asset_ids
            .iter()
            .all(|id| assets.insert(id.as_str()))
        {
            return Err("INVALID_ARGUMENT");
        }
        let mut translations = std::collections::BTreeSet::new();
        if !self
            .translation_ids
            .iter()
            .all(|id| translations.insert(id.as_str()))
        {
            return Err("INVALID_ARGUMENT");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AsrCheckpoint {
    pub asset_id: Id,
    pub committed_until_ms: u64,
    pub overlap_ms: u32,
}

impl Validate for AsrCheckpoint {
    fn validate(&self) -> Validation {
        Ok(())
    }
}
