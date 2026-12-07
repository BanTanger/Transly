//! Video panel data commands (T19, T35).
//!
//! The panel itself is T21 scope; this module exposes the data it will render,
//! so the fixed compliance declaration and the accepted version are available
//! through the command table rather than buried in Settings. The hardsub
//! region writer (T35) is the product seam the subtitle-bar/T21 flow calls
//! after the user confirms a box: it validates the normalized rectangle and
//! writes the `region-<job>.json` manifest the worker's picture branch reads.

use serde::Deserialize;
use serde_json::{json, Value};

use transly_core::{
    ApiError, BBox, ErrorCode, Id, InputRef, VIDEO_LINK_DECLARATION_TEXT,
    VIDEO_LINK_DECLARATION_VERSION,
};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;

pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "video_link_declaration" => {
            let accepted = host
                .db
                .get_settings()
                .map_err(|error| crate::jobs::JobFailure::from(error).to_api())?
                .map(|record| record.value.video_link.declaration_version)
                .unwrap_or(0);
            Ok(json!({
                "declaration_version": VIDEO_LINK_DECLARATION_VERSION,
                "declaration_text": VIDEO_LINK_DECLARATION_TEXT,
                "accepted_version": accepted,
            }))
        }
        "video_set_hardsub_region" => set_hardsub_region(host, arguments),
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetHardsubRegionArgs {
    job_id: Id,
    region: RegionFields,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionFields {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

/// Write the user-confirmed hardsub region manifest for a local video Job.
///
/// The rectangle is validated with the frozen [`BBox`] structural rules (finite
/// normalized coordinates, `0 <= x0 < x1 <= 1`, `0 <= y0 < y1 <= 1`); the
/// pixel-minimum check stays in the engine's `detect_region`, which has the
/// probed frame size. Only a local video Job (a granted media path, never a
/// link) carries a region; anything else is refused before any file is written.
fn set_hardsub_region(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    let args: SetHardsubRegionArgs = serde_json::from_value(arguments)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false))?;
    let region = BBox::new(args.region.x0, args.region.y0, args.region.x1, args.region.y1)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "video.region_invalid", false))?;
    let is_local_video = host
        .video_ref(&args.job_id)
        .map(|reference| match reference {
            InputRef::Video(video) => video
                .media_path
                .as_deref()
                .is_some_and(|path| !path.is_empty()),
            _ => false,
        })
        .unwrap_or(false);
    if !is_local_video {
        return Err(api_error(
            ErrorCode::NotFound,
            "video.region_requires_local_video",
            false,
        ));
    }
    let workspace = host
        .workspace
        .as_ref()
        .ok_or_else(|| api_error(ErrorCode::InternalError, "error.workspace_unavailable", false))?;
    let manifest = json!({
        "x0": region.x0(),
        "y0": region.y0(),
        "x1": region.x1(),
        "y1": region.y1(),
    });
    let path = workspace.join(format!("region-{}.json", args.job_id));
    let bytes = serde_json::to_vec(&manifest)
        .map_err(|_| api_error(ErrorCode::InternalError, "command.serialize", false))?;
    std::fs::write(&path, bytes)
        .map_err(|_| api_error(ErrorCode::StorageError, "video.region_write_failed", false))?;
    Ok(json!({ "job_id": args.job_id, "region": manifest }))
}
