//! Copy an authorized input into a persistent Asset before a Job exists.
//!
//! `docs/design/15-data-model.md` §2.4: "输入文件先复制到 persistent Asset，再
//! 创建可恢复 Job". The copy streams from the verified grant handle, so the
//! bytes hashed here are the bytes the user selected.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use sha2::{Digest as _, Sha256};
use transly_core::{Asset, AssetKind, AssetMetadata, Digest, Id, Retention, Time};

use crate::StoreError;

use super::grants::{AuthorizedFile, GrantError};
use super::layout::Assets;
use super::stage::{finish_digest, part_path, publish_part, PublishGate};
use super::AssetError;

const COPY_BUFFER: usize = 64 * 1024;

/// Row fields the caller owns; the store fills `sha256`, `byte_size`,
/// `retention` and `relative_path` from the bytes it writes.
pub struct InputAssetSpec {
    pub id: Id,
    pub kind: AssetKind,
    pub document_id: Option<Id>,
    pub job_id: Option<Id>,
    pub parent_asset_id: Option<Id>,
    pub mime_type: String,
    pub file_name: String,
    pub metadata: AssetMetadata,
    pub created_at: Time,
}

impl Assets {
    /// Copy the granted source into a persistent Asset and insert its row while
    /// the publish gate is held, so orphan cleanup can never remove the copied
    /// directory between `rename` and the row insert.
    pub fn persist_input(
        &self,
        database: &crate::Database,
        source: &mut AuthorizedFile,
        spec: InputAssetSpec,
    ) -> Result<Asset, AssetError> {
        let gate = PublishGate::shared(self).map_err(AssetError::Store)?;
        let relative_path = Assets::asset_relative_path(&spec.id, &spec.file_name)?;
        let final_path = self.absolute(&relative_path)?;
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let part = part_path(&final_path)?;

        let (sha256, byte_size) = match copy_source(source, &part) {
            Ok(value) => value,
            Err(error) => {
                let _ = fs::remove_file(&part);
                return Err(error);
            }
        };
        publish_part(&part, &final_path, &sha256, byte_size, self.root())
            .map_err(AssetError::Store)?;

        let asset = Asset {
            id: spec.id,
            document_id: spec.document_id,
            job_id: spec.job_id,
            parent_asset_id: spec.parent_asset_id,
            kind: spec.kind,
            retention: Retention::Persistent,
            relative_path,
            sha256: Some(sha256),
            mime_type: spec.mime_type,
            byte_size,
            page_index: None,
            width_px: None,
            height_px: None,
            duration_ms: None,
            metadata: spec.metadata,
            created_at: spec.created_at,
        };
        database.insert_asset(asset.clone()).map_err(AssetError::Store)?;
        drop(gate);
        Ok(asset)
    }
}

fn copy_source(source: &mut AuthorizedFile, part: &Path) -> Result<(Digest, u64), AssetError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(part)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; COPY_BUFFER];
    let mut total = 0u64;
    loop {
        let read = source
            .read_chunk(&mut buffer)
            .map_err(|error| AssetError::Grant(GrantError::SourceUnavailable(error.to_string())))?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(StoreError::Corrupt("byte count".to_owned()))?;
        if total > source.byte_size() {
            return Err(AssetError::Grant(GrantError::SourceChanged));
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
    }
    file.sync_all()?;
    drop(file);
    if total != source.byte_size() {
        return Err(AssetError::Grant(GrantError::SourceChanged));
    }
    let digest = finish_digest(hasher)?;
    if digest != *source.expected_sha256() {
        return Err(AssetError::Grant(GrantError::SourceChanged));
    }
    Ok((digest, total))
}
