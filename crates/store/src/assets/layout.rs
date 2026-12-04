//! Data-root layout from `docs/design/15-data-model.md` §2.4.
//!
//! ```text
//! assets/{asset_id}/{file_name}         # persistent content
//! cache/jobs/{job_id}/{generation}/...  # job_temp, disposable
//! ```
//!
//! Every path handed to the filesystem goes through `validate_relative_path`
//! and is joined to an absolute data root, so no caller can leave the root.

use std::fs;
use std::path::{Path, PathBuf};

use transly_core::{validate_relative_path, Asset, Id, Retention};

use crate::StoreError;

use super::stage::{prepare_adopt, prepare_bytes, PreparedFile};

#[derive(Clone, Debug)]
pub struct Assets {
    root: PathBuf,
}

impl Assets {
    /// Tie the asset layout to one absolute data root. The root may not exist
    /// yet; directories are created when a file is staged.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let root = root.into();
        if !root.is_absolute() {
            return Err(StoreError::InvalidArgument("data root must be absolute"));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn absolute(&self, relative_path: &str) -> Result<PathBuf, StoreError> {
        validate_relative_path(relative_path)
            .map_err(|_| StoreError::InvalidArgument("relative_path"))?;
        Ok(self.root.join(relative_path))
    }

    pub fn asset_relative_path(asset_id: &Id, name: &str) -> Result<String, StoreError> {
        file_name(name)?;
        Ok(format!("assets/{}/{}", asset_id.as_str(), name))
    }

    pub fn job_relative_path(
        job_id: &Id,
        generation: u32,
        name: &str,
    ) -> Result<String, StoreError> {
        if generation < 1 {
            return Err(StoreError::InvalidArgument("generation"));
        }
        file_name(name)?;
        Ok(format!(
            "cache/jobs/{}/{}/{}",
            job_id.as_str(),
            generation,
            name
        ))
    }

    pub fn job_directory(&self, job_id: &Id, generation: u32) -> Result<PathBuf, StoreError> {
        if generation < 1 {
            return Err(StoreError::InvalidArgument("generation"));
        }
        Ok(self.root.join("cache").join("jobs").join(job_id.as_str()).join(generation.to_string()))
    }

    /// The engine's private scratch directory for one Job generation. It lives
    /// under the app-owned `cache/jobs/` root and is removed with the generation.
    pub fn create_job_directory(
        &self,
        job_id: &Id,
        generation: u32,
    ) -> Result<PathBuf, StoreError> {
        let directory = self.job_directory(job_id, generation)?;
        fs::create_dir_all(&directory)?;
        Ok(directory)
    }

    pub fn prepare_bytes(
        &self,
        relative_path: &str,
        bytes: &[u8],
    ) -> Result<PreparedFile, StoreError> {
        prepare_bytes(self, relative_path, bytes)
    }

    pub fn prepare_job_scratch(
        &self,
        job_id: &Id,
        generation: u32,
        scratch_name: &str,
        relative_path: &str,
    ) -> Result<PreparedFile, StoreError> {
        prepare_adopt(self, job_id, generation, scratch_name, relative_path)
    }
}

/// A single path component. Directories inside an asset path are built by the
/// layout helpers, never by callers.
pub(crate) fn file_name(name: &str) -> Result<&str, StoreError> {
    if name.is_empty() || name.len() > 255 {
        return Err(StoreError::InvalidArgument("file_name"));
    }
    if name == "." || name == ".." {
        return Err(StoreError::InvalidArgument("file_name"));
    }
    if name
        .bytes()
        .any(|byte| byte < 0x20 || matches!(byte, b'/' | b'\\' | b':'))
    {
        return Err(StoreError::InvalidArgument("file_name"));
    }
    Ok(name)
}

/// The row and the staged file must agree on the canonical location. This is
/// also what keeps `job_temp` rows inside their own generation directory.
pub(crate) fn validate_asset_path(
    asset: &Asset,
    job_id: &Id,
    generation: u32,
) -> Result<(), StoreError> {
    let prefix = match asset.retention {
        Retention::Persistent => format!("assets/{}/", asset.id.as_str()),
        Retention::JobTemp => {
            if asset.job_id.as_ref() != Some(job_id) {
                return Err(StoreError::InvalidArgument("asset.job_id"));
            }
            format!("cache/jobs/{}/{}/", job_id.as_str(), generation)
        }
    };
    let name = asset
        .relative_path
        .strip_prefix(&prefix)
        .ok_or(StoreError::InvalidArgument("asset.relative_path"))?;
    file_name(name)?;
    Ok(())
}
