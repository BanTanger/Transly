//! Atomic unit commit from `docs/design/15-data-model.md` §2.7 point 6.
//!
//! One unit's Translation rows, cues, Asset metadata and the Job checkpoint land
//! in a single `BEGIN IMMEDIATE` transaction. Output files are already flushed
//! and renamed before that transaction starts. The transaction re-checks the Job
//! state, generation and fingerprints, so a late result from a cancelled or
//! superseded generation never commits.

use std::collections::BTreeSet;

use transly_core::{
    stage_in_pipeline, Asset, CommittedUnit, Digest, Id, Job, JobState, Stage, SubtitleCue,
    SubtitleCueSegment, Time, Translation,
};

use crate::assets::layout::validate_asset_path;
use crate::assets::stage::{call_fault, verify_existing, FaultHook, FaultPoint, PublishGate};
use crate::assets::Assets;
use crate::queries::fetch::job as fetch_job;
use crate::{Database, StoreError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    Committed,
    AlreadyCommitted,
}

/// Bytes the unit owns, or a file the engine already produced inside the Job's
/// private generation directory.
#[derive(Clone, Debug)]
pub enum AssetContent {
    Bytes(Vec<u8>),
    JobScratch { file_name: String },
    None,
}

#[derive(Clone, Debug)]
pub struct UnitAsset {
    pub asset: Asset,
    pub content: AssetContent,
}

#[derive(Clone, Debug)]
pub struct UnitCommit {
    pub job_id: Id,
    pub generation: u32,
    pub stage: Stage,
    pub unit_key: Digest,
    pub effective_fingerprint: Digest,
    pub input_fingerprint: Digest,
    pub options_fingerprint: Digest,
    pub output_hash: Digest,
    pub document_id: Option<Id>,
    pub document_revision: Option<u32>,
    pub assets: Vec<UnitAsset>,
    pub translations: Vec<Translation>,
    pub cues: Vec<SubtitleCue>,
    pub cue_segments: Vec<SubtitleCueSegment>,
    pub committed_at: Time,
}

impl Database {
    pub fn commit_unit(
        &self,
        layout: &Assets,
        unit: UnitCommit,
        mut fault: Option<&mut FaultHook<'_>>,
    ) -> Result<CommitOutcome, StoreError> {
        validate_unit(&unit)?;

        let existing = self.read(|connection| fetch_job(connection, &unit.job_id))?;
        let job = existing.ok_or(StoreError::NotFound("job"))?;
        if let Some(committed) = job
            .checkpoint
            .committed_units
            .iter()
            .find(|committed| committed.key == unit.unit_key)
        {
            if committed.generation == unit.generation
                && committed.effective_fingerprint == unit.effective_fingerprint
                && committed.output_hash == unit.output_hash
            {
                return Ok(CommitOutcome::AlreadyCommitted);
            }
            return Err(StoreError::RevisionConflict);
        }
        require_commit_preconditions(&job, &unit)?;
        drop(job);

        // Hold the publish gate from before any file is verified or staged until
        // the transaction commits, so cleanup cannot remove the directory between
        // `rename` (or an `AssetContent::None` check) and the row insert.
        let _gate = PublishGate::shared(layout)?;

        let UnitCommit {
            job_id,
            generation,
            stage,
            unit_key,
            effective_fingerprint,
            input_fingerprint,
            options_fingerprint,
            output_hash,
            document_id,
            document_revision,
            assets: mut unit_assets,
            translations,
            cues,
            cue_segments,
            committed_at,
        } = unit;

        let mut assets = Vec::with_capacity(unit_assets.len());
        let mut prepared = Vec::new();
        let mut published = Vec::new();
        unit_assets.sort_by(|a, b| a.asset.relative_path.cmp(&b.asset.relative_path));
        for item in unit_assets {
            let UnitAsset { mut asset, content } = item;
            let staged = match content {
                AssetContent::Bytes(bytes) => {
                    Some(layout.prepare_bytes(&asset.relative_path, &bytes)?)
                }
                AssetContent::JobScratch { file_name } => Some(layout.prepare_job_scratch(
                    &job_id,
                    generation,
                    &file_name,
                    &asset.relative_path,
                )?),
                AssetContent::None => {
                    // No bytes are staged, but the row may only reference a file
                    // that actually exists at its canonical path and matches the
                    // recorded digest.
                    let (sha256, byte_size) =
                        verify_existing(layout, &asset.relative_path)?;
                    if let Some(expected) = &asset.sha256 {
                        if expected != &sha256 {
                            return Err(StoreError::InvalidArgument("asset.sha256"));
                        }
                    }
                    asset.sha256 = Some(sha256);
                    asset.byte_size = byte_size;
                    None
                }
            };
            if let Some(staged) = staged {
                if let Some(expected) = &asset.sha256 {
                    if expected != staged.sha256() {
                        return Err(StoreError::InvalidArgument("asset.sha256"));
                    }
                }
                asset.sha256 = Some(staged.sha256().clone());
                asset.byte_size = staged.byte_size();
                prepared.push(staged);
            }
            assets.push(asset);
        }

        call_fault(&mut fault, FaultPoint::BeforeRename)?;
        for file in prepared {
            published.push(file.rename()?);
        }
        call_fault(&mut fault, FaultPoint::AfterRenameBeforeTxn)?;

        let outcome = self.write(move |tx| {
            let mut job = tx.job(&job_id)?.ok_or(StoreError::NotFound("job"))?;
            if job.generation != generation
                || job.cancel_requested
                || job.state != JobState::Running
            {
                return Err(StoreError::RevisionConflict);
            }
            if job.input_fingerprint != input_fingerprint
                || job.options_fingerprint != options_fingerprint
            {
                return Err(StoreError::RevisionConflict);
            }
            if job.document_id != document_id {
                return Err(StoreError::InvalidArgument("document_id"));
            }
            if let Some(committed) = job
                .checkpoint
                .committed_units
                .iter()
                .find(|committed| committed.key == unit_key)
            {
                if committed.generation == generation
                    && committed.effective_fingerprint == effective_fingerprint
                    && committed.output_hash == output_hash
                {
                    return Ok(CommitOutcome::AlreadyCommitted);
                }
                return Err(StoreError::RevisionConflict);
            }

            // Structure writes bump the Document revision once per transaction.
            // A unit commit records the revision it is committing against; it
            // must read the current value instead of assuming the initial one.
            let current_document_revision = match job.document_id.as_ref() {
                Some(document_id) => {
                    let document = tx
                        .document(document_id)?
                        .ok_or(StoreError::NotFound("document"))?;
                    if let Some(expected) = document_revision {
                        if document.revision != expected {
                            return Err(StoreError::RevisionConflict);
                        }
                    }
                    Some(document.revision)
                }
                None => None,
            };

            for asset in &assets {
                tx.insert_asset(asset)?;
            }
            for translation in &translations {
                tx.insert_translation(translation)?;
            }
            for cue in &cues {
                tx.insert_subtitle_cue(cue)?;
            }
            for mapping in &cue_segments {
                tx.insert_subtitle_cue_segment(mapping)?;
            }

            if committed_at < job.created_at {
                return Err(StoreError::InvalidArgument("committed_at"));
            }
            job.checkpoint.stage = stage;
            job.checkpoint.input_fingerprint = input_fingerprint.clone();
            job.checkpoint.options_fingerprint = options_fingerprint.clone();
            job.checkpoint.document_revision = current_document_revision;
            job.checkpoint.committed_units.push(CommittedUnit {
                key: unit_key.clone(),
                generation,
                effective_fingerprint: effective_fingerprint.clone(),
                output_asset_ids: assets.iter().map(|asset| asset.id.clone()).collect(),
                translation_ids: translations
                    .iter()
                    .map(|translation| translation.id.clone())
                    .collect(),
                output_hash: output_hash.clone(),
            });
            for attempt in job.execution.attempts.iter_mut() {
                if attempt.generation == generation {
                    attempt.committed_any = true;
                }
            }
            job.updated_at = committed_at;
            // A typed commit is a Job state event; the sequence must advance so
            // reconnecting clients never accept an older snapshot.
            job.event_seq = job
                .event_seq
                .checked_add(1)
                .ok_or(StoreError::InvalidArgument("event_seq"))?;
            tx.update_job(&job, generation)?;
            Ok(CommitOutcome::Committed)
        })?;
        drop(published);

        call_fault(&mut fault, FaultPoint::AfterTxn)?;
        Ok(outcome)
    }
}

fn require_commit_preconditions(job: &Job, unit: &UnitCommit) -> Result<(), StoreError> {
    if !stage_in_pipeline(job.pipeline, unit.stage) {
        return Err(StoreError::InvalidArgument("stage"));
    }
    if job.generation != unit.generation
        || job.cancel_requested
        || job.state != JobState::Running
    {
        return Err(StoreError::RevisionConflict);
    }
    if job.input_fingerprint != unit.input_fingerprint
        || job.options_fingerprint != unit.options_fingerprint
    {
        return Err(StoreError::RevisionConflict);
    }
    if let Some(document_id) = &unit.document_id {
        if job.document_id.as_ref() != Some(document_id) {
            return Err(StoreError::InvalidArgument("document_id"));
        }
    }
    Ok(())
}

fn validate_unit(unit: &UnitCommit) -> Result<(), StoreError> {
    if unit.generation < 1 {
        return Err(StoreError::InvalidArgument("generation"));
    }

    let mut asset_ids = BTreeSet::new();
    let mut asset_paths = BTreeSet::new();
    for item in &unit.assets {
        let asset = &item.asset;
        if !asset_paths.insert(asset.relative_path.as_str()) { return Err(StoreError::InvalidArgument("asset.relative_path")); }
        if !asset_ids.insert(asset.id.as_str()) {
            return Err(StoreError::InvalidArgument("asset.id"));
        }
        validate_asset_path(asset, &unit.job_id, unit.generation)?;
        if let AssetContent::JobScratch { file_name: scratch } = &item.content {
            let _ = crate::assets::layout::file_name(scratch)?;
        }
    }

    let mut translation_ids = BTreeSet::new();
    for translation in &unit.translations {
        if !translation_ids.insert(translation.id.as_str()) {
            return Err(StoreError::InvalidArgument("translation.id"));
        }
        if let Some(job_id) = &translation.job_id {
            if job_id != &unit.job_id {
                return Err(StoreError::InvalidArgument("translation.job_id"));
            }
        }
    }

    let mut cue_ids = BTreeSet::new();
    for cue in &unit.cues {
        if !cue_ids.insert(cue.id.as_str()) {
            return Err(StoreError::InvalidArgument("cue.id"));
        }
        if let Some(document_id) = &unit.document_id {
            if &cue.document_id != document_id {
                return Err(StoreError::InvalidArgument("cue.document_id"));
            }
        }
    }

    let mut mapping_keys = BTreeSet::new();
    for mapping in &unit.cue_segments {
        if !mapping_keys.insert((mapping.cue_id.as_str(), mapping.ordinal)) {
            return Err(StoreError::InvalidArgument("cue_segment.ordinal"));
        }
    }
    Ok(())
}
