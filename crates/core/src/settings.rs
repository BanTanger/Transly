//! Canonical Settings from `docs/design/15-data-model.md` §2.10, plus the
//! `video_link` and desktop extensions from `docs/design/18-video-link.md` and
//! `docs/design/20-desktop-integration.md` §4.
//!
//! There is no second configuration source: hotkeys, device choice, floating
//! ball and speech bar live here, and portable export carries only the
//! whitelisted subset.

use crate::enums::{Browser, Quality, SpeechBarTextColor, Theme};
use crate::values::{Accelerator, Id, Lang, Validate, Validation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub ui_language: Lang,
    pub target_lang: Lang,
    pub quality: Quality,
    pub bilingual: bool,
    pub theme: Theme,
    pub quality_overrides: QualityOverrides,
    pub cloud_enabled: bool,
    pub history_enabled: bool,
    pub video_link: VideoLinkSettings,
    pub desktop: DesktopSettings,
}

impl Validate for Settings {
    fn validate(&self) -> Validation {
        if self.ui_language.is_unknown() || self.target_lang.is_unknown() {
            return Err("INVALID_ARGUMENT");
        }
        self.desktop.validate()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ui_language: lang("zh-Hans"),
            target_lang: lang("zh-Hans"),
            quality: Quality::Standard,
            bilingual: false,
            theme: Theme::Quiet,
            quality_overrides: QualityOverrides::default(),
            cloud_enabled: false,
            history_enabled: true,
            video_link: VideoLinkSettings {
                browser_preference: Browser::Firefox,
                declaration_version: 0,
            },
            desktop: DesktopSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QualityOverrides {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub fast: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub standard: Option<Id>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub refined: Option<Id>,
}

impl Validate for QualityOverrides {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VideoLinkSettings {
    pub browser_preference: Browser,
    pub declaration_version: u32,
}

impl Validate for VideoLinkSettings {
    fn validate(&self) -> Validation {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesktopSettings {
    pub shortcuts: Shortcuts,
    pub auto_selection_enabled: bool,
    pub floating_ball: FloatingBall,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub audio_device_id: Option<String>,
    pub start_at_login: bool,
    pub speech_bar: SpeechBar,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            shortcuts: Shortcuts::default(),
            auto_selection_enabled: false,
            floating_ball: FloatingBall::default(),
            audio_device_id: None,
            start_at_login: false,
            speech_bar: SpeechBar::default(),
        }
    }
}

impl Validate for DesktopSettings {
    fn validate(&self) -> Validation {
        if let Some(device) = &self.audio_device_id {
            if device.is_empty() {
                return Err("INVALID_ARGUMENT");
            }
        }
        self.shortcuts.validate()?;
        self.floating_ball.validate()?;
        self.speech_bar.validate()
    }
}

/// One binding per action; `null` means unbound or disabled.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Shortcuts {
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub launcher: Option<Accelerator>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub selection: Option<Accelerator>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub screenshot: Option<Accelerator>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub speech: Option<Accelerator>,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            launcher: Some(accelerator("CmdOrCtrl+Shift+Space")),
            selection: Some(accelerator("CmdOrCtrl+Shift+Y")),
            screenshot: None,
            speech: None,
        }
    }
}

impl Validate for Shortcuts {
    fn validate(&self) -> Validation {
        let bindings = [&self.launcher, &self.selection, &self.screenshot, &self.speech];
        let mut seen = std::collections::BTreeSet::new();
        if bindings
            .into_iter()
            .flatten()
            .all(|binding| seen.insert(binding.as_str()))
        {
            Ok(())
        } else {
            Err("INVALID_ARGUMENT")
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FloatingBall {
    pub enabled: bool,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub x: Option<f64>,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub y: Option<f64>,
}

impl Validate for FloatingBall {
    fn validate(&self) -> Validation {
        match (self.x, self.y) {
            (None, None) => Ok(()),
            (Some(x), Some(y)) if normalized(x) && normalized(y) => Ok(()),
            _ => Err("INVALID_GEOMETRY"),
        }
    }
}

/// Speech bar window state. `position` is normalized workspace coordinates;
/// `null` means bottom-center of the primary display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpeechBar {
    #[schemars(range(min = 360, max = 1200))]
    pub width_px: u16,
    #[schemars(range(min = 0.85, max = 1.6))]
    pub font_scale: f64,
    #[schemars(range(min = 40, max = 100))]
    pub opacity: u8,
    pub text_color: SpeechBarTextColor,
    #[serde(deserialize_with = "crate::values::required_nullable")]
    pub position: Option<BarPosition>,
    pub locked: bool,
    pub calibration_enabled: bool,
}

impl Default for SpeechBar {
    fn default() -> Self {
        Self {
            width_px: 720,
            font_scale: 1.0,
            opacity: 92,
            text_color: SpeechBarTextColor::FollowTheme,
            position: None,
            locked: true,
            calibration_enabled: false,
        }
    }
}

impl Validate for SpeechBar {
    fn validate(&self) -> Validation {
        if !(360..=1200).contains(&self.width_px)
            || !self.font_scale.is_finite()
            || !(0.85..=1.6).contains(&self.font_scale)
            || !(40..=100).contains(&self.opacity)
        {
            return Err("INVALID_ARGUMENT");
        }
        if let Some(position) = &self.position {
            position.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BarPosition {
    #[schemars(range(min = 0.0, max = 1.0))]
    pub x: f64,
    #[schemars(range(min = 0.0, max = 1.0))]
    pub y: f64,
}

impl Validate for BarPosition {
    fn validate(&self) -> Validation {
        if normalized(self.x) && normalized(self.y) {
            Ok(())
        } else {
            Err("INVALID_GEOMETRY")
        }
    }
}

fn normalized(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn lang(tag: &str) -> Lang {
    Lang::try_from(tag).expect("canonical language tag")
}

fn accelerator(binding: &str) -> Accelerator {
    Accelerator::try_from(binding).expect("canonical accelerator")
}
