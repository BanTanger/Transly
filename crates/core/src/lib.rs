#![forbid(unsafe_code)]
//! Authoritative domain contracts for Transly.
//!
//! This crate is the single source of truth for the persistent entities, the
//! Stage graph, the Job state machine and the IPC boundary shapes defined by
//! `docs/design/15-data-model.md`, `docs/design/18-video-link.md` and
//! `docs/design/20-desktop-integration.md`.
//!
//! Consumers (the Rust app, the Python engine and the front-end) generate their
//! own types from `contracts/schema.json`, which
//! `cargo run -p transly-core --bin export-contracts` writes from these types.
//! No consumer redefines a business entity.

pub mod contracts;
pub mod enums;
pub mod entities;
pub mod export;
pub mod ipc;
pub mod jobs;
pub mod settings;
pub mod values;
pub mod workflow;

pub use contracts::{
    check_case, collect_schema_defs, is_contract, is_public_contract, job_error_domain_rules,
    x_transly, CONTRACTS, CONTRACT_VERSION, SCHEMA_ID, TYPES,
};
pub use enums::*;
pub use entities::*;
pub use export::*;
pub use ipc::*;
pub use jobs::*;
pub use settings::*;
pub use values::{
    validate_relative_path, Accelerator, BBox, ContainerPath, Digest, Id, Label, Lang, Point,
    Polygon, Range, Time, Validate, Validation,
};
pub use workflow::{
    stage_in_pipeline, stage_paths, state_transitions, transport_job_error, validate_stage_path,
    validate_stage_trace, StagePath, StageTrace, StateTransition,
};
