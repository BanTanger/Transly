//! Orphan cleanup limited to the two app-owned roots.
//!
//! Nothing here scans a user directory, matches by PID, or deletes by wildcard
//! name outside `assets/` and `cache/jobs/`. Rows stay the source of truth:
//! a file directory without a row, or a generation directory the Job has moved
//! past, is unreachable data and safe to remove.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use transly_core::Id;

use crate::database::Database;
use crate::StoreError;

use super::layout::Assets;
use super::stage::PublishGate;

const MAX_SWEEP_DEPTH: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrphanReport {
    pub part_files_removed: usize,
    pub asset_dirs_removed: usize,
    pub job_dirs_removed: usize,
}

impl Database {
    /// Remove crash leftovers that no row references. The caller may run this on
    /// startup; it is idempotent and never touches a referenced file. The
    /// exclusive publish gate makes the sweep mutually exclusive with every
    /// publication, so a directory cannot disappear between `rename` and its
    /// commit transaction and an active `.part` is never removed.
    pub fn cleanup_orphans(&self, assets: &Assets) -> Result<OrphanReport, StoreError> {
        let _gate = PublishGate::exclusive(assets)?;
        let root = assets.root();
        let mut report = OrphanReport::default();
        report.part_files_removed = sweep_parts(&root.join("assets"), 0)?
            + sweep_parts(&root.join("cache").join("jobs"), 0)?;
        report.asset_dirs_removed = self.sweep_unreferenced_asset_dirs(assets)?;
        report.job_dirs_removed = self.sweep_stale_job_dirs(assets)?;
        Ok(report)
    }

    fn sweep_unreferenced_asset_dirs(&self, assets: &Assets) -> Result<usize, StoreError> {
        let mut removed = 0;
        for entry in directory_entries(&assets.root().join("assets"))? {
            let Some(asset_id) = entry
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| Id::try_from(name).ok())
            else {
                continue;
            };
            if !is_real_directory(&entry)? {
                continue;
            }
            let referenced = self.read(|connection| -> Result<bool, StoreError> {
                Ok(connection
                    .query_row(
                        "SELECT 1 FROM asset WHERE id = ?1",
                        [asset_id.as_str()],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some())
            })?;
            if !referenced {
                fs::remove_dir_all(&entry)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn sweep_stale_job_dirs(&self, assets: &Assets) -> Result<usize, StoreError> {
        let mut removed = 0;
        for job_entry in directory_entries(&assets.root().join("cache").join("jobs"))? {
            let Some(job_id) = job_entry
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| Id::try_from(name).ok())
            else {
                continue;
            };
            if !is_real_directory(&job_entry)? {
                continue;
            }
            let job = self.read(|connection| -> Result<Option<(u32, String)>, StoreError> {
                Ok(connection
                    .query_row(
                        "SELECT generation, state FROM job WHERE id = ?1",
                        [job_id.as_str()],
                        |row| {
                            let generation: i64 = row.get(0)?;
                            let state: String = row.get(1)?;
                            Ok((u32::try_from(generation).unwrap_or(u32::MAX), state))
                        },
                    )
                    .optional()?)
            })?;
            let (orphaned_job, current_generation, terminal) = match job {
                None => (true, u32::MAX, true),
                Some((generation, state)) => (
                    false,
                    generation,
                    matches!(state.as_str(), "succeeded" | "failed" | "cancelled"),
                ),
            };
            for generation_entry in directory_entries(&job_entry)? {
                let Some(generation) = generation_entry
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.parse::<u32>().ok())
                else {
                    continue;
                };
                if !is_real_directory(&generation_entry)? {
                    continue;
                }
                let stale = orphaned_job
                    || generation < current_generation
                    || (terminal && generation <= current_generation);
                if !stale {
                    continue;
                }
                if self.references_job_generation(&job_id, generation)? {
                    continue;
                }
                fs::remove_dir_all(&generation_entry)?;
                removed += 1;
            }
            if orphaned_job {
                // Only removes the directory when every generation is gone.
                let _ = fs::remove_dir(&job_entry);
            }
        }
        Ok(removed)
    }

    /// A generation directory may only go once no `job_temp` row still points
    /// into it. Deleting the file first would leave a dangling `relative_path`.
    fn references_job_generation(
        &self,
        job_id: &Id,
        generation: u32,
    ) -> Result<bool, StoreError> {
        let prefix = format!("cache/jobs/{}/{}/", job_id.as_str(), generation);
        self.read(|connection| -> Result<bool, StoreError> {
            let count: i64 = connection.query_row(
                "SELECT COUNT(*) FROM asset WHERE substr(relative_path, 1, length(?1)) = ?1",
                [prefix.as_str()],
                |row| row.get(0),
            )?;
            Ok(count > 0)
        })
    }
}

fn directory_entries(directory: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(StoreError::Io(error)),
    };
    let mut paths = Vec::new();
    for entry in entries {
        paths.push(entry?.path());
    }
    Ok(paths)
}

fn is_real_directory(path: &Path) -> Result<bool, StoreError> {
    let metadata = fs::symlink_metadata(path)?;
    Ok(metadata.file_type().is_dir() && !metadata.file_type().is_symlink())
}

fn sweep_parts(directory: &Path, depth: usize) -> Result<usize, StoreError> {
    if depth > MAX_SWEEP_DEPTH {
        return Ok(0);
    }
    let mut removed = 0;
    for path in directory_entries(directory)? {
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.file_type().is_dir() {
            removed += sweep_parts(&path, depth + 1)?;
            continue;
        }
        let is_part = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".part"));
        if is_part {
            fs::remove_file(&path)?;
            removed += 1;
        }
    }
    Ok(removed)
}
