//! Capability-owned Stage handlers. Each ticket owns exactly one file under
//! `pipeline_handlers/` and declares its routes as fixed function pointers; the
//! generated registry rejects duplicates, unknown stages and missing
//! implementations.

#[path = "pipeline_handlers/text.rs"]
pub(crate) mod text;
