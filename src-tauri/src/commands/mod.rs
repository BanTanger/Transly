//! Product command modules. One file per capability; `jobs` is the delivered
//! T10 surface. The Tauri bridge (T31) registers these by name.

pub(crate) mod jobs;
