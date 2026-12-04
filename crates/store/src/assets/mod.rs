//! Asset staging, authorized source copies and per-Job file grants.
//!
//! `docs/design/15-data-model.md` §2.4/§2.7 and `docs/tech-proposal.md` §9:
//! every file lives under the data root, is written as a same-directory
//! `.part`, flushed and fsynced, renamed into place, and only then referenced
//! by a row committed through `Database::write`. A crash can leave an
//! unreferenced file behind, never a row that points at a partial one.
//!
//! Raw paths never cross the WebView or Python boundary. `FileGrants` issues
//! opaque ids for paths the native picker already authorized, and hands the
//! copy path back as an open handle (`AuthorizedFile`), not a string.

mod cleanup;
mod grants;
pub(crate) mod layout;
mod source;
pub(crate) mod stage;

pub use cleanup::OrphanReport;
pub use grants::{AuthorizedDirectory, AuthorizedFile, ExportFile, FileGrants, GrantError, GrantId};
pub use layout::Assets;
pub use source::InputAssetSpec;
pub use stage::{
    injected_fault, FaultHook, FaultPoint, PreparedFile, StagedFile,
};

use transly_core::ErrorCode;

use crate::StoreError;

/// Asset failures keep the grant boundary distinct from storage failures so
/// callers map them onto `PERMISSION_DENIED` / `SOURCE_UNAVAILABLE` instead of
/// collapsing everything into `STORAGE_ERROR`.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error(transparent)]
    Grant(#[from] GrantError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl AssetError {
    pub fn code(&self) -> ErrorCode {
        match self {
            AssetError::Grant(error) => error.code(),
            AssetError::Store(error) => error.code(),
            AssetError::Io(_) => ErrorCode::StorageError,
        }
    }
}
