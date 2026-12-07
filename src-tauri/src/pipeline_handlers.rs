//! Capability-owned Stage handlers. Each ticket owns exactly one file under
//! `pipeline_handlers/` and declares its routes as fixed function pointers; the
//! generated registry rejects duplicates, unknown stages and missing
//! implementations.

#[path = "pipeline_handlers/asr.rs"]
pub(crate) mod asr;

#[path = "pipeline_handlers/image.rs"]
pub(crate) mod image;

#[path = "pipeline_handlers/ocr.rs"]
pub(crate) mod ocr;

#[path = "pipeline_handlers/pdf.rs"]
pub(crate) mod pdf;
#[path = "pipeline_handlers/speech.rs"]
pub(crate) mod speech;

#[path = "pipeline_handlers/subtitle.rs"]
pub(crate) mod subtitle;

#[path = "pipeline_handlers/text.rs"]
pub(crate) mod text;

#[path = "pipeline_handlers/web.rs"]
pub(crate) mod web;

#[path = "pipeline_handlers/video.rs"]
pub(crate) mod video;

#[path = "pipeline_handlers/hardsub.rs"]
pub(crate) mod hardsub;
