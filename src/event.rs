use std::fmt;
use std::str::FromStr;

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerProfile {
    Balanced,
    Performance,
    Quiet,
    LowPower,
    Custom,
}

impl PowerProfile {
    pub fn from_wire(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Balanced),
            1 => Some(Self::Performance),
            2 => Some(Self::Quiet),
            3 => Some(Self::LowPower),
            4 => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn as_wire(self) -> u32 {
        match self {
            Self::Balanced => 0,
            Self::Performance => 1,
            Self::Quiet => 2,
            Self::LowPower => 3,
            Self::Custom => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
            Self::Quiet => "Quiet",
            Self::LowPower => "Low Power",
            Self::Custom => "Custom",
        }
    }
}

impl fmt::Display for PowerProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

impl TryFrom<u32> for PowerProfile {
    type Error = u32;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::from_wire(value).ok_or(value)
    }
}

impl FromStr for PowerProfile {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "balanced" => Ok(Self::Balanced),
            "performance" => Ok(Self::Performance),
            "quiet" => Ok(Self::Quiet),
            "power-saver" | "power_saver" | "low-power" | "low_power" => Ok(Self::LowPower),
            "custom" => Ok(Self::Custom),
            other => Err(format!("unknown power profile: {other}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuraMode {
    Static,
    Breathe,
    Strobe,
    Rainbow,
    Star,
    Rain,
    Highlight,
    Laser,
    Ripple,
    Pulse,
    Comet,
    Flash,
    Music,
    Unknown(u32),
}

impl AuraMode {
    pub fn from_wire(value: u32) -> Self {
        match value {
            0 => Self::Static,
            1 => Self::Breathe,
            2 => Self::Strobe,
            3 => Self::Rainbow,
            4 => Self::Star,
            5 => Self::Rain,
            6 => Self::Highlight,
            7 => Self::Laser,
            8 => Self::Ripple,
            9 => Self::Pulse,
            10 => Self::Comet,
            11 => Self::Flash,
            12 => Self::Music,
            other => Self::Unknown(other),
        }
    }

    pub fn as_wire(self) -> u32 {
        match self {
            Self::Static => 0,
            Self::Breathe => 1,
            Self::Strobe => 2,
            Self::Rainbow => 3,
            Self::Star => 4,
            Self::Rain => 5,
            Self::Highlight => 6,
            Self::Laser => 7,
            Self::Ripple => 8,
            Self::Pulse => 9,
            Self::Comet => 10,
            Self::Flash => 11,
            Self::Music => 12,
            Self::Unknown(value) => value,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Static => "Static".into(),
            Self::Breathe => "Breathe".into(),
            Self::Strobe => "Strobe".into(),
            Self::Rainbow => "Rainbow".into(),
            Self::Star => "Star".into(),
            Self::Rain => "Rain".into(),
            Self::Highlight => "Highlight".into(),
            Self::Laser => "Laser".into(),
            Self::Ripple => "Ripple".into(),
            Self::Pulse => "Pulse".into(),
            Self::Comet => "Comet".into(),
            Self::Flash => "Flash".into(),
            Self::Music => "Music".into(),
            Self::Unknown(value) => format!("Aura Mode {value}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RadioKind {
    Wifi,
    Bluetooth,
    Other(u8),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum HardwareEvent {
    PowerProfile(PowerProfile),
    KeyboardBacklight {
        percent: u8,
        level: u32,
        max: u32,
    },
    AuraMode(AuraMode),
    SlashEnabled(bool),
    AnimeEnabled(bool),
    ArmouryToggle {
        name: String,
        label: String,
        enabled: bool,
    },
    AirplaneMode(bool),
    WirelessRadio {
        kind: RadioKind,
        enabled: bool,
    },
    CameraPrivacy {
        enabled: bool,
    },
    FnLock {
        enabled: bool,
    },
    Touchpad {
        enabled: bool,
    },
    CameraToggled,
    FnLockToggled,
    TouchpadToggled,
    Custom {
        icon: String,
        title: String,
        message: String,
        progress: Option<u8>,
    },
}

impl HardwareEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::PowerProfile(_) => "power_profile",
            Self::KeyboardBacklight { .. } => "keyboard_backlight",
            Self::AuraMode(_) => "aura_mode",
            Self::SlashEnabled(_) => "slash",
            Self::AnimeEnabled(_) => "anime",
            Self::ArmouryToggle { .. } => "armoury_toggle",
            Self::AirplaneMode(_) => "airplane_mode",
            Self::WirelessRadio { .. } => "wireless_radio",
            Self::CameraPrivacy { .. } | Self::CameraToggled => "camera_privacy",
            Self::FnLock { .. } | Self::FnLockToggled => "fn_lock",
            Self::Touchpad { .. } | Self::TouchpadToggled => "touchpad",
            Self::Custom { .. } => "custom",
        }
    }
}

pub fn brightness_percent(level: i32, max: u32) -> u8 {
    if max == 0 {
        return 0;
    }

    let clamped = level.clamp(0, max.min(i32::MAX as u32) as i32) as u64;
    let maximum = max as u64;
    ((clamped * 100 + maximum / 2) / maximum).min(100) as u8
}

pub fn armoury_label(name: &str) -> String {
    match name {
        "panel_overdrive" => "Panel Overdrive".into(),
        "screen_auto_brightness" => "Screen Auto Brightness".into(),
        "dgpu_disable" => "Discrete GPU".into(),
        "boot_sound" => "Boot Sound".into(),
        "panel_hdr" => "Panel HDR".into(),
        other => other
            .split('_')
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => {
                        first.to_uppercase().collect::<String>()
                            + chars.as_str().to_lowercase().as_str()
                    }
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_profile_wire_round_trip() {
        for value in 0..=4 {
            let profile = PowerProfile::from_wire(value).expect("known profile");
            assert_eq!(profile.as_wire(), value);
            assert_eq!(PowerProfile::try_from(value), Ok(profile));
        }
        assert_eq!(PowerProfile::from_wire(99), None);
        assert_eq!(PowerProfile::try_from(99), Err(99));
    }

    #[test]
    fn power_profile_upower_strings() {
        assert_eq!("balanced".parse(), Ok(PowerProfile::Balanced));
        assert_eq!("performance".parse(), Ok(PowerProfile::Performance));
        assert_eq!("power-saver".parse(), Ok(PowerProfile::LowPower));
        assert_eq!("quiet".parse(), Ok(PowerProfile::Quiet));
        assert_eq!("custom".parse(), Ok(PowerProfile::Custom));
        assert!("unknown".parse::<PowerProfile>().is_err());
    }

    #[test]
    fn aura_mode_wire_values_and_fallback() {
        assert_eq!(AuraMode::from_wire(0), AuraMode::Static);
        assert_eq!(AuraMode::from_wire(12), AuraMode::Music);
        assert_eq!(AuraMode::from_wire(42), AuraMode::Unknown(42));
        assert_eq!(AuraMode::Unknown(42).as_wire(), 42);
        assert_eq!(AuraMode::Unknown(42).label(), "Aura Mode 42");
    }

    #[test]
    fn brightness_rounding_and_bounds() {
        assert_eq!(brightness_percent(0, 100), 0);
        assert_eq!(brightness_percent(1, 3), 33);
        assert_eq!(brightness_percent(2, 3), 67);
        assert_eq!(brightness_percent(100, 100), 100);
        assert_eq!(brightness_percent(-10, 100), 0);
        assert_eq!(brightness_percent(500, 100), 100);
        assert_eq!(brightness_percent(10, 0), 0);
        assert_eq!(brightness_percent(i32::MAX, u32::MAX), 50);
    }

    #[test]
    fn armoury_labels() {
        assert_eq!(armoury_label("panel_overdrive"), "Panel Overdrive");
        assert_eq!(
            armoury_label("screen_auto_brightness"),
            "Screen Auto Brightness"
        );
        assert_eq!(armoury_label("some_future_toggle"), "Some Future Toggle");
    }
}
