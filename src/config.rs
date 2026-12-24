use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::event::{HardwareEvent, RadioKind};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub osd: OsdConfig,
    pub events: EventsConfig,
    pub keyboard_backlight: KeyboardBacklightConfig,
    pub sources: SourcesConfig,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OsdConfig {
    pub backend: BackendChoice,
    pub duration_ms: u64,
    pub command: Vec<String>,
}

impl Default for OsdConfig {
    fn default() -> Self {
        Self {
            backend: BackendChoice::Auto,
            duration_ms: 1200,
            command: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendChoice {
    #[default]
    Auto,
    Omarchy,
    Swayosd,
    Notify,
    Command,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct EventsConfig {
    pub power_profile: bool,
    pub keyboard_backlight: bool,
    pub aura_mode: bool,
    pub slash: bool,
    pub anime: bool,
    pub airplane_mode: bool,
    pub wireless_radio: bool,
    pub camera_privacy: bool,
    pub fn_lock: bool,
    pub touchpad: TouchpadMode,
    pub armoury_toggles: Vec<String>,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            power_profile: true,
            keyboard_backlight: true,
            aura_mode: true,
            slash: true,
            anime: true,
            airplane_mode: true,
            wireless_radio: false,
            camera_privacy: true,
            fn_lock: true,
            touchpad: TouchpadMode::Auto,
            armoury_toggles: vec!["panel_overdrive".into(), "screen_auto_brightness".into()],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchpadMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeyboardBacklightConfig {
    pub source: KeyboardBacklightSource,
    pub defer_to_desktop: bool,
}

impl Default for KeyboardBacklightConfig {
    fn default() -> Self {
        Self {
            source: KeyboardBacklightSource::Internal,
            defer_to_desktop: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardBacklightSource {
    #[default]
    Internal,
    Any,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourcesConfig {
    pub asusd: bool,
    pub upower: bool,
    pub rfkill: bool,
    pub sysfs_leds: bool,
    pub wmi_evdev: WmiEvdevMode,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        Self {
            asusd: true,
            upower: true,
            rfkill: true,
            sysfs_leds: true,
            wmi_evdev: WmiEvdevMode::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WmiEvdevMode {
    #[default]
    Auto,
    Enabled,
    Disabled,
}

#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    Invalid(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "failed to read {}: {source}", path.display())
            }
            Self::Parse { path, source } => {
                write!(formatter, "invalid TOML in {}: {source}", path.display())
            }
            Self::Invalid(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConfigError {}

pub fn default_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ASUS_OSD_CONFIG") {
        return Some(PathBuf::from(path));
    }

    directories::BaseDirs::new().map(|dirs| dirs.config_dir().join("asus-osd/config.toml"))
}

pub fn load_default() -> Result<Config, ConfigError> {
    match default_path() {
        Some(path) => Config::load(Some(&path)),
        None => Ok(Config::default()),
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self, ConfigError> {
        let Some(path) = path else {
            return Ok(Self::default());
        };

        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };

        let config: Self = toml::from_str(&contents).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.osd.duration_ms == 0 {
            return Err(ConfigError::Invalid(
                "osd.duration_ms must be greater than zero".into(),
            ));
        }

        if self.osd.backend == BackendChoice::Command && self.osd.command.is_empty() {
            return Err(ConfigError::Invalid(
                "osd.command must not be empty when osd.backend = \"command\"".into(),
            ));
        }

        for name in &self.events.armoury_toggles {
            if name.trim().is_empty() {
                return Err(ConfigError::Invalid(
                    "events.armoury_toggles must not contain empty names".into(),
                ));
            }
        }

        Ok(())
    }

    pub fn events_enabled(&self, event: &HardwareEvent) -> bool {
        match event {
            HardwareEvent::PowerProfile(_) => self.events.power_profile,
            HardwareEvent::KeyboardBacklight { .. } => self.events.keyboard_backlight,
            HardwareEvent::AuraMode(_) => self.events.aura_mode,
            HardwareEvent::SlashEnabled(_) => self.events.slash,
            HardwareEvent::AnimeEnabled(_) => self.events.anime,
            HardwareEvent::ArmouryToggle { name, .. } => {
                self.events.armoury_toggles.iter().any(|item| item == name)
            }
            HardwareEvent::AirplaneMode(_) => self.events.airplane_mode,
            HardwareEvent::WirelessRadio { .. } => self.events.wireless_radio,
            HardwareEvent::CameraPrivacy { .. } | HardwareEvent::CameraToggled => {
                self.events.camera_privacy
            }
            HardwareEvent::FnLock { .. } | HardwareEvent::FnLockToggled => self.events.fn_lock,
            HardwareEvent::Touchpad { .. } | HardwareEvent::TouchpadToggled => {
                self.events.touchpad != TouchpadMode::Never
            }
            HardwareEvent::Custom { .. } => true,
        }
    }

    pub fn allows_kbd_backlight_source(&self, source: &str) -> bool {
        match self.keyboard_backlight.source {
            KeyboardBacklightSource::Any => true,
            KeyboardBacklightSource::Internal => source == "internal",
        }
    }

    pub fn wants_armoury_attribute(&self, name: &str) -> bool {
        self.events.armoury_toggles.iter().any(|item| item == name)
    }
}

pub fn radio_kind_label(kind: RadioKind) -> &'static str {
    match kind {
        RadioKind::Wifi => "Wi-Fi",
        RadioKind::Bluetooth => "Bluetooth",
        RadioKind::Other(_) => "Wireless",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{AuraMode, PowerProfile};

    #[test]
    fn defaults_match_documented_values() {
        let config = Config::default();
        assert_eq!(config.osd.backend, BackendChoice::Auto);
        assert_eq!(config.osd.duration_ms, 1200);
        assert_eq!(
            config.events.armoury_toggles,
            ["panel_overdrive", "screen_auto_brightness"]
        );
        assert_eq!(config.events.touchpad, TouchpadMode::Auto);
        assert_eq!(
            config.keyboard_backlight.source,
            KeyboardBacklightSource::Internal
        );
        assert!(config.keyboard_backlight.defer_to_desktop);
        assert_eq!(config.sources.wmi_evdev, WmiEvdevMode::Auto);
        assert!(config.osd.command.is_empty());
    }

    #[test]
    fn partial_toml_overrides_keep_other_defaults() {
        let config: Config = toml::from_str(
            r#"
            [osd]
            backend = "notify"
            duration_ms = 900

            [events]
            aura_mode = false
            armoury_toggles = ["panel_overdrive"]

            [sources]
            rfkill = false
            "#,
        )
        .expect("valid config");

        assert_eq!(config.osd.backend, BackendChoice::Notify);
        assert_eq!(config.osd.duration_ms, 900);
        assert!(!config.events.aura_mode);
        assert_eq!(config.events.armoury_toggles, ["panel_overdrive"]);
        assert!(config.events.slash);
        assert!(config.sources.asusd);
        assert!(!config.sources.rfkill);
    }

    #[test]
    fn missing_file_uses_defaults() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("missing.toml");
        assert_eq!(
            Config::load(Some(&path)).expect("default config"),
            Config::default()
        );
    }

    #[test]
    fn invalid_toml_reports_path_and_parse_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("config.toml");
        fs::write(&path, "[osd]\nbackend = ").expect("write config");

        let error = Config::load(Some(&path)).expect_err("invalid TOML");
        let message = error.to_string();
        assert!(message.contains(path.to_str().expect("utf-8 path")));
        assert!(message.contains("invalid TOML"));
    }

    #[test]
    fn command_backend_requires_command() {
        let mut config = Config::default();
        config.osd.backend = BackendChoice::Command;
        assert!(config.validate().is_err());
        config.osd.command = vec!["notify-send".into(), "{message}".into()];
        assert!(config.validate().is_ok());
    }

    #[test]
    fn zero_duration_is_rejected() {
        let mut config = Config::default();
        config.osd.duration_ms = 0;
        let error = config.validate().expect_err("zero duration");
        assert!(error.to_string().contains("duration_ms"));
    }

    #[test]
    fn event_filters_follow_configuration() {
        let mut config = Config::default();
        assert!(config.events_enabled(&HardwareEvent::PowerProfile(PowerProfile::Balanced)));
        assert!(config.events_enabled(&HardwareEvent::AuraMode(AuraMode::Static)));
        assert!(!config.events_enabled(&HardwareEvent::WirelessRadio {
            kind: RadioKind::Wifi,
            enabled: true,
        }));
        assert!(config.events_enabled(&HardwareEvent::ArmouryToggle {
            name: "panel_overdrive".into(),
            label: "Panel Overdrive".into(),
            enabled: true,
        }));
        assert!(!config.events_enabled(&HardwareEvent::ArmouryToggle {
            name: "ppt_pl1_spl".into(),
            label: "Ppt Pl1 Spl".into(),
            enabled: true,
        }));

        config.events.touchpad = TouchpadMode::Never;
        assert!(!config.events_enabled(&HardwareEvent::Touchpad { enabled: true }));
    }

    #[test]
    fn keyboard_backlight_source_filter() {
        let mut config = Config::default();
        assert!(config.allows_kbd_backlight_source("internal"));
        assert!(!config.allows_kbd_backlight_source("external"));
        config.keyboard_backlight.source = KeyboardBacklightSource::Any;
        assert!(config.allows_kbd_backlight_source("external"));
    }
}
