//! Video panel data commands (T19).
//!
//! The panel itself is T21 scope; this module exposes the data it will render,
//! so the fixed compliance declaration and the accepted version are available
//! through the command table rather than buried in Settings.

use serde_json::{json, Value};

use transly_core::{
    ApiError, ErrorCode, VIDEO_LINK_DECLARATION_TEXT, VIDEO_LINK_DECLARATION_VERSION,
};

use crate::jobs::error::api_error;
use crate::jobs::host::Host;

pub(crate) fn invoke(host: &Host, command: &str, _arguments: Value) -> Result<Value, ApiError> {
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
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}
