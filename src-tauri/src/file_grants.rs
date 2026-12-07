//! Native file-grant adapter for the desktop shell.
//!
//! The Tauri layer (registered by T31) calls these methods only with the path a
//! native picker or drop target already produced for one Job. There is no
//! command that accepts an arbitrary path, and no method here returns a path to
//! the WebView or the Python engine: sources are handed on as `AuthorizedFile`,
//! exports are written by Rust into the granted directory. Every check lives in
//! `transly_store::assets::FileGrants` so this adapter cannot drift from the
//! tested boundary.

use std::path::Path;

use transly_core::Id;
use transly_store::assets::{AuthorizedFile, ExportFile, FileGrants, GrantError, GrantId};

#[derive(Debug, Default)]
pub struct NativeFileGrants {
    grants: FileGrants,
}

impl NativeFileGrants {
    pub fn new() -> Self {
        Self::default()
    }

    /// One file from the native picker. The authorized root is the file's
    /// canonical parent directory.
    pub fn grant_picked_file(
        &self,
        job_id: &Id,
        picked: impl AsRef<Path>,
    ) -> Result<GrantId, GrantError> {
        self.grants.issue_file(job_id, picked)
    }

    /// One file inside a directory the native picker selected first.
    pub fn grant_picked_file_in_root(
        &self,
        job_id: &Id,
        root: impl AsRef<Path>,
        picked: impl AsRef<Path>,
    ) -> Result<GrantId, GrantError> {
        self.grants
            .issue_file_in_root(job_id, Some(root.as_ref()), picked)
    }

    /// Export target directory from the native picker.
    pub fn grant_export_directory(
        &self,
        job_id: &Id,
        picked: impl AsRef<Path>,
    ) -> Result<GrantId, GrantError> {
        self.grants.issue_directory(job_id, picked)
    }

    /// Re-open the granted source after identity and size re-verification. The
    /// returned handle is the only way the store accepts source bytes.
    pub fn open_read(
        &self,
        job_id: &Id,
        grant: &GrantId,
    ) -> Result<AuthorizedFile, GrantError> {
        self.grants.open_file(job_id, grant)
    }

    /// Write one export file into the granted directory through a fsynced
    /// same-directory `.part` and rename.
    pub fn write_export(
        &self,
        job_id: &Id,
        grant: &GrantId,
        file_name: &str,
        bytes: &[u8],
    ) -> Result<ExportFile, GrantError> {
        self.grants.write_export(job_id, grant, file_name, bytes)
    }

    /// Job cleanup drops its grants. A resume must ask the picker again.
    pub fn revoke_job(&self, job_id: &Id) {
        self.grants.revoke_job(job_id);
    }
}
