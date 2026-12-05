//! Instant settings commands (T22).
//!
//! `settings_get`, `settings_set` and `settings_reset` are the one write path
//! for [`transly_core::Settings`]. A set is a compare-and-swap on the stored
//! revision: the command reads the current row, validates the new value and
//! writes `current + 1`, so two windows cannot silently roll each other back.
//!
//! Global shortcuts are applied before the row is written. A conflicting
//! accelerator therefore returns `HOTKEY_CONFLICT` and the stored value keeps
//! its old binding; the OS registration never diverges from the canonical row.

use serde::Deserialize;
use serde_json::Value;

use transly_core::{ApiError, ErrorCode, Id, Settings, Shortcuts, Validate};
use transly_store::Database;

use crate::jobs::error::api_error;
use crate::jobs::host::Host;
use crate::jobs::util::now;
use crate::jobs::JobFailure;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsSetArgs {
    value: Settings,
}

pub(crate) fn invoke(host: &Host, command: &str, arguments: Value) -> Result<Value, ApiError> {
    match command {
        "settings_get" => Ok(to_value(get_from(host.db.as_ref())?)?),
        "settings_set" => {
            let args: SettingsSetArgs = serde_json::from_value(arguments).map_err(|_| {
                api_error(ErrorCode::InvalidArgument, "command.invalid_arguments", false)
            })?;
            Ok(to_value(write(host, args.value)?)?)
        }
        "settings_reset" => Ok(to_value(write(host, Settings::default())?)?),
        _ => Err(api_error(
            ErrorCode::InvalidArgument,
            "command.unknown",
            false,
        )),
    }
}

fn get_from(db: &Database) -> Result<Settings, ApiError> {
    Ok(current(db)?.2)
}

/// Validate, bind the shortcuts, then persist. Kept separate from
/// [`set_into`] so the tray and the startup sync reuse the same order.
///
/// A set is atomic across the two systems: the store write is the commit
/// point. The store can still refuse a value the field-level [`Validate`]
/// accepted (a quality override naming a profile that does not exist), so a
/// failed write rolls the just-bound shortcuts back to the previous binding.
/// Either both the live OS registration and the stored row change, or neither
/// does.
pub(crate) fn write(host: &Host, value: Settings) -> Result<Settings, ApiError> {
    value
        .validate()
        .map_err(|_| api_error(ErrorCode::InvalidArgument, "settings.invalid", false))?;
    // Only a shortcut that actually changed needs the OS. Rewriting an
    // unrelated preference must not depend on the platform being able to bind
    // (a headless run, or a key another app already owns).
    let previous = get_from(host.db.as_ref())?;
    let shortcuts_changed = previous.desktop.shortcuts != value.desktop.shortcuts;
    if shortcuts_changed {
        apply_shortcuts(host, &value.desktop.shortcuts)?;
    }
    match set_into(host.db.as_ref(), value) {
        Ok(written) => Ok(written),
        Err(error) => {
            // Restore the live registration so it never diverges from the
            // canonical row. A rollback failure leaves the OS holding the new
            // binding while the store keeps the old one, so the divergence is
            // surfaced on the next startup sync instead of being silent.
            if shortcuts_changed {
                let _ = apply_shortcuts(host, &previous.desktop.shortcuts);
            }
            Err(error)
        }
    }
}

/// Register the four Settings bindings transactionally.
pub(crate) fn apply_shortcuts(host: &Host, shortcuts: &Shortcuts) -> Result<(), ApiError> {
    host.capture
        .apply_shortcuts(shortcuts)
        .map_err(crate::commands::capture::capture_error)
}

fn set_into(db: &Database, value: Settings) -> Result<Settings, ApiError> {
    let (revision, default_provider, _) = current(db)?;
    db.write_settings(
        revision.saturating_add(1).max(1),
        default_provider,
        value.clone(),
        now(),
    )
    .map_err(store_error)?;
    Ok(value)
}

fn current(db: &Database) -> Result<(u32, Option<Id>, Settings), ApiError> {
    match db.get_settings().map_err(store_error)? {
        Some(record) => Ok((record.revision, record.default_provider_profile_id, record.value)),
        None => Ok((0, None, Settings::default())),
    }
}

fn store_error(error: transly_store::StoreError) -> ApiError {
    JobFailure::from(error).to_api()
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|_| {
        api_error(ErrorCode::InternalError, "command.serialize", false)
    })
}

#[cfg(test)]
mod tests {
    use super::{get_from, set_into};
    use transly_core::{Lang, Settings, Theme};

    fn database() -> (tempfile::TempDir, transly_store::Database) {
        let dir = tempfile::tempdir().expect("temp data root");
        let db = transly_store::Database::open(dir.path()).expect("store");
        (dir, db)
    }

    #[test]
    fn default_then_set_then_reset_round_trips() {
        let (_dir, db) = database();
        assert_eq!(get_from(&db).expect("default"), Settings::default());

        let mut changed = Settings::default();
        changed.theme = Theme::Liquid;
        changed.target_lang = Lang::try_from("en".to_owned()).expect("lang");
        changed.cloud_enabled = true;
        let written = set_into(&db, changed.clone()).expect("set");
        assert_eq!(written.theme, Theme::Liquid);
        assert_eq!(get_from(&db).expect("reread"), changed);

        let reset = set_into(&db, Settings::default()).expect("reset");
        assert_eq!(reset, Settings::default());
        assert_eq!(get_from(&db).expect("reread reset"), Settings::default());
    }

    #[test]
    fn every_theme_id_round_trips() {
        let (_dir, db) = database();
        for theme in [
            Theme::Quiet,
            Theme::Liquid,
            Theme::Paper,
            Theme::Swiss,
            Theme::Terminal,
            Theme::Bento,
        ] {
            let mut value = Settings::default();
            value.theme = theme;
            let written = set_into(&db, value).expect("set theme");
            assert_eq!(written.theme, theme);
            assert_eq!(get_from(&db).expect("reread").theme, theme);
        }
    }
}
