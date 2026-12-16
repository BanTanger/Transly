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
#[serde(untagged, deny_unknown_fields)]
enum SetHardsubRegionArgs {
    Active { job_id: Id, region: RegionFields },
    Result { document_id: Id, region: RegionFields },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionFields {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

fn set_hardsub_region(host: &Host, arguments: Value) -> Result<Value, ApiError> {
    use crate::jobs::text::{create_video_job, write_video_region};
    use crate::jobs::types::OptionsArgs;
    use crate::jobs::util::{label, new_id};
    use transly_core::{Browser, InputVideoRef, InputVideoTag};

    let args: SetHardsubRegionArgs = serde_json::from_value(arguments)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false))?;
    let fields = match &args {
        SetHardsubRegionArgs::Active { region, .. } | SetHardsubRegionArgs::Result { region, .. } => region,
    };
    let region = BBox::new(fields.x0, fields.y0, fields.x1, fields.y1)
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "video.region_invalid", false))?;
    let unavailable = || api_error(ErrorCode::NotFound, "error.source_unavailable", false);
    match args {
        SetHardsubRegionArgs::Active { job_id, .. } => {
            if !matches!(host.video_ref(&job_id), Some(InputRef::Video(_))) {
                return Err(unavailable());
            }
            write_video_region(host, &job_id, &region).map_err(|error| error.to_api())?;
            Ok(json!({ "job_id": job_id, "region": region }))
        }
        SetHardsubRegionArgs::Result { document_id, .. } => {
            let (path, _) = crate::ui_dispatch::document_media_file(host, &document_id)
                .ok_or_else(unavailable)?;
            let document = host.db.get_document_entity(&document_id).map_err(|_| unavailable())?;
            let video = InputVideoRef {
                kind: InputVideoTag::Video,
                url: String::new(),
                browser: Browser::None,
                profile_ref: label("none"),
                media_path: Some(path.to_str().ok_or_else(unavailable)?.to_owned()),
            };
            let options = OptionsArgs { target_lang: Some(document.target_lang), ..Default::default() };
            let job = create_video_job(host, new_id(), Some(document.source_lang), options, video, Some(region))
                .map_err(|error| error.to_api())?;
            Ok(json!(job))
        }
    }
}
