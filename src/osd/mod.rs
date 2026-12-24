pub mod command;
pub mod notify;
pub mod omarchy;
pub mod swayosd;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use serde::Serialize;
use tracing::{debug, warn};
use zbus::Connection;

use crate::config::{BackendChoice, Config, TouchpadMode};
use crate::event::{HardwareEvent, PowerProfile, RadioKind, armoury_label};

use self::notify::NotifyBackend;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OsdPayload {
    pub icon: String,
    pub omarchy_icon: String,
    pub title: String,
    pub message: String,
    pub progress: Option<u8>,
    pub duration_ms: u64,
}

impl OsdPayload {
    pub fn overlay_text(&self) -> String {
        match self.message.as_str() {
            "On" | "Off" | "Toggled" if self.title != "ASUS OSD" => {
                format!("{} {}", self.title, self.message)
            }
            _ => self.message.clone(),
        }
    }

    pub fn from_event(event: &HardwareEvent, duration_ms: u64) -> Self {
        let on_off = |enabled: bool| if enabled { "On" } else { "Off" };

        let (icon, omarchy_icon, title, message, progress) = match event {
            HardwareEvent::PowerProfile(profile) => {
                let (icon, omarchy_icon) = match profile {
                    PowerProfile::Performance => {
                        ("power-profile-performance-symbolic", "\u{f0210}")
                    }
                    PowerProfile::Balanced => ("power-profile-balanced-symbolic", "\u{f0f86}"),
                    PowerProfile::Quiet | PowerProfile::LowPower | PowerProfile::Custom => {
                        ("power-profile-power-saver-symbolic", "\u{f032a}")
                    }
                };
                (
                    icon.to_string(),
                    omarchy_icon.to_string(),
                    "Power Profile".to_string(),
                    profile.label().to_string(),
                    None,
                )
            }
            HardwareEvent::KeyboardBacklight { percent, .. } => (
                "keyboard".to_string(),
                "keyboard".to_string(),
                "Keyboard Backlight".to_string(),
                format!("{percent}%"),
                Some(*percent),
            ),
            HardwareEvent::AuraMode(mode) => (
                "preferences-desktop-color-symbolic".to_string(),
                "\u{f03d8}".to_string(),
                "Aura Lighting".to_string(),
                mode.label(),
                None,
            ),
            HardwareEvent::SlashEnabled(enabled) => (
                "preferences-desktop-color-symbolic".to_string(),
                "\u{f03d8}".to_string(),
                "Slash Lighting".to_string(),
                on_off(*enabled).to_string(),
                None,
            ),
            HardwareEvent::AnimeEnabled(enabled) => (
                "video-display-symbolic".to_string(),
                "\u{f0379}".to_string(),
                "AniMe Matrix".to_string(),
                on_off(*enabled).to_string(),
                None,
            ),
            HardwareEvent::ArmouryToggle {
                name,
                label,
                enabled,
            } => (
                "preferences-system-symbolic".to_string(),
                "\u{f0493}".to_string(),
                if label.is_empty() {
                    armoury_label(name)
                } else {
                    label.clone()
                },
                on_off(*enabled).to_string(),
                None,
            ),
            HardwareEvent::AirplaneMode(enabled) => (
                "airplane-mode-symbolic".to_string(),
                "\u{f001d}".to_string(),
                "Airplane Mode".to_string(),
                on_off(*enabled).to_string(),
                None,
            ),
            HardwareEvent::WirelessRadio { kind, enabled } => {
                let (icon, glyph, label) = match kind {
                    RadioKind::Wifi => ("network-wireless-symbolic", "\u{f0928}", "Wi-Fi"),
                    RadioKind::Bluetooth => ("bluetooth-symbolic", "\u{f00af}", "Bluetooth"),
                    RadioKind::Other(_) => ("network-wireless-symbolic", "\u{f0928}", "Wireless"),
                };
                (
                    icon.to_string(),
                    glyph.to_string(),
                    label.to_string(),
                    on_off(*enabled).to_string(),
                    None,
                )
            }
            HardwareEvent::CameraPrivacy { enabled } => (
                "camera-web-symbolic".to_string(),
                if *enabled { "\u{f0100}" } else { "\u{f05df}" }.to_string(),
                "Camera".to_string(),
                if *enabled { "Camera On" } else { "Camera Off" }.to_string(),
                None,
            ),
            HardwareEvent::FnLock { enabled } => (
                "input-keyboard-symbolic".to_string(),
                "\u{f0313}".to_string(),
                "Fn Lock".to_string(),
                on_off(*enabled).to_string(),
                None,
            ),
            HardwareEvent::Touchpad { enabled } => (
                "input-touchpad-symbolic".to_string(),
                "touchpad".to_string(),
                "Touchpad".to_string(),
                on_off(*enabled).to_string(),
                None,
            ),
            HardwareEvent::CameraToggled => (
                "camera-web-symbolic".into(),
                "\u{f0100}".into(),
                "Camera".into(),
                "Toggled".into(),
                None,
            ),
            HardwareEvent::FnLockToggled => (
                "input-keyboard-symbolic".into(),
                "\u{f0313}".into(),
                "Fn Lock".into(),
                "Toggled".into(),
                None,
            ),
            HardwareEvent::TouchpadToggled => (
                "input-touchpad-symbolic".into(),
                "touchpad".into(),
                "Touchpad".into(),
                "Toggled".into(),
                None,
            ),
            HardwareEvent::Custom {
                icon,
                title,
                message,
                progress,
            } => (
                icon.clone(),
                icon.clone(),
                if title.is_empty() {
                    "ASUS OSD".to_string()
                } else {
                    title.clone()
                },
                message.clone(),
                progress.map(|value| value.min(100)),
            ),
        };

        Self {
            icon,
            omarchy_icon,
            title,
            message,
            progress,
            duration_ms,
        }
    }
}

#[derive(Debug)]
pub enum OsdError {
    BackendUnavailable(String),
    Command { program: String, message: String },
    Io(std::io::Error),
    Dbus(zbus::Error),
    Json(serde_json::Error),
}

impl std::fmt::Display for OsdError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BackendUnavailable(message) => formatter.write_str(message),
            Self::Command { program, message } => {
                write!(formatter, "{program} failed: {message}")
            }
            Self::Io(error) => write!(formatter, "I/O error: {error}"),
            Self::Dbus(error) => write!(formatter, "D-Bus error: {error}"),
            Self::Json(error) => write!(formatter, "JSON error: {error}"),
        }
    }
}

impl std::error::Error for OsdError {}

impl From<std::io::Error> for OsdError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<zbus::Error> for OsdError {
    fn from(error: zbus::Error) -> Self {
        Self::Dbus(error)
    }
}

impl From<serde_json::Error> for OsdError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Clone, Debug)]
pub struct BackendEnvironment {
    pub omarchy_path_set: bool,
    pub omarchy_shell: Option<PathBuf>,
    pub swayosd_client: Option<PathBuf>,
    pub swayosd_running: bool,
}

pub fn backend_environment() -> BackendEnvironment {
    BackendEnvironment {
        omarchy_path_set: std::env::var_os("OMARCHY_PATH").is_some(),
        omarchy_shell: find_in_path("omarchy-shell").or_else(|| find_in_path("omarchy-osd")),
        swayosd_client: find_in_path("swayosd-client"),
        swayosd_running: process_named("swayosd-server"),
    }
}

pub fn select_backend(choice: BackendChoice, environment: &BackendEnvironment) -> BackendChoice {
    if choice != BackendChoice::Auto {
        return choice;
    }

    if environment.omarchy_path_set && environment.omarchy_shell.is_some() {
        return BackendChoice::Omarchy;
    }

    if environment.swayosd_client.is_some() && environment.swayosd_running {
        return BackendChoice::Swayosd;
    }

    BackendChoice::Notify
}

pub fn omarchy_available() -> bool {
    let environment = backend_environment();
    environment.omarchy_path_set && environment.omarchy_shell.is_some()
}

pub fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn process_named(name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };

    entries.flatten().any(|entry| {
        let file_name = entry.file_name();
        if !file_name
            .to_string_lossy()
            .bytes()
            .all(|byte| byte.is_ascii_digit())
        {
            return false;
        }

        let comm = entry.path().join("comm");
        std::fs::read_to_string(comm)
            .map(|value| value.trim() == name)
            .unwrap_or(false)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentationOutcome {
    Shown,
    SkippedDuplicate,
    SkippedByConfig,
    SkippedForDesktop,
}

pub struct OsdService {
    config: Config,
    backend_choice: BackendChoice,
    omarchy_program: Option<PathBuf>,
    swayosd_program: Option<PathBuf>,
    notify: NotifyBackend,
    session_connection: Option<Connection>,
    omarchy_detected: bool,
    last_event: Option<(HardwareEvent, Instant)>,
}

impl OsdService {
    pub async fn from_config(config: Config) -> Self {
        let environment = backend_environment();
        let selected = select_backend(config.osd.backend, &environment);
        let omarchy_detected = environment.omarchy_path_set && environment.omarchy_shell.is_some();
        Self {
            config,
            backend_choice: selected,
            omarchy_program: environment.omarchy_shell,
            swayosd_program: environment.swayosd_client,
            notify: NotifyBackend::default(),
            session_connection: Connection::session().await.ok(),
            omarchy_detected,
            last_event: None,
        }
    }

    pub fn selected_backend(&self) -> BackendChoice {
        self.backend_choice
    }

    pub fn backend_name(&self) -> &'static str {
        match self.backend_choice {
            BackendChoice::Omarchy => "omarchy",
            BackendChoice::Swayosd => "swayosd",
            BackendChoice::Notify => "notify",
            BackendChoice::Command => "command",
            BackendChoice::Auto => "auto",
        }
    }

    pub fn reset(&mut self) {
        self.last_event = None;
    }

    pub fn accepts(&self, event: &HardwareEvent) -> bool {
        self.config.events_enabled(event)
    }

    pub async fn present_event(
        &mut self,
        event: &HardwareEvent,
    ) -> Result<PresentationOutcome, OsdError> {
        if !self.config.events_enabled(event) {
            return Ok(PresentationOutcome::SkippedByConfig);
        }

        if self.should_skip_for_desktop(event).await {
            return Ok(PresentationOutcome::SkippedForDesktop);
        }

        if !matches!(
            event,
            HardwareEvent::Custom { .. }
                | HardwareEvent::CameraToggled
                | HardwareEvent::FnLockToggled
                | HardwareEvent::TouchpadToggled
        ) && self.last_event.as_ref().is_some_and(|(last, time)| {
            last == event && time.elapsed() < Duration::from_millis(150)
        }) {
            return Ok(PresentationOutcome::SkippedDuplicate);
        }

        let payload = OsdPayload::from_event(event, self.config.osd.duration_ms);
        self.present_payload(&payload).await?;
        self.last_event = Some((event.clone(), Instant::now()));
        Ok(PresentationOutcome::Shown)
    }

    pub async fn present_event_force(&mut self, event: &HardwareEvent) -> Result<(), OsdError> {
        let payload = OsdPayload::from_event(event, self.config.osd.duration_ms);
        self.present_payload(&payload).await
    }

    pub async fn present_payload(&mut self, payload: &OsdPayload) -> Result<(), OsdError> {
        debug!(
            backend = self.backend_name(),
            title = %payload.title,
            message = %payload.message,
            progress = ?payload.progress,
            "presenting OSD"
        );

        let result = self.present_with_primary(payload).await;
        if result.is_ok() {
            return Ok(());
        }

        if self.backend_choice != BackendChoice::Notify {
            warn!(
                backend = self.backend_name(),
                error = %result.as_ref().unwrap_err(),
                "primary OSD backend failed; falling back to notifications"
            );
            self.notify.present(payload).await?;
            return Ok(());
        }

        result
    }

    async fn present_with_primary(&mut self, payload: &OsdPayload) -> Result<(), OsdError> {
        match self.backend_choice {
            BackendChoice::Omarchy => {
                let program = self.omarchy_program.as_ref().ok_or_else(|| {
                    OsdError::BackendUnavailable("omarchy-shell is not in PATH".into())
                })?;
                omarchy::present(program, payload).await
            }
            BackendChoice::Swayosd => {
                let program = self.swayosd_program.as_ref().ok_or_else(|| {
                    OsdError::BackendUnavailable("swayosd-client is not in PATH".into())
                })?;
                swayosd::present(program, payload).await
            }
            BackendChoice::Notify => self.notify.present(payload).await,
            BackendChoice::Command => command::present(&self.config.osd.command, payload).await,
            BackendChoice::Auto => unreachable!("auto is resolved during construction"),
        }
    }

    async fn should_skip_for_desktop(&mut self, event: &HardwareEvent) -> bool {
        match event {
            HardwareEvent::Touchpad { .. } | HardwareEvent::TouchpadToggled => {
                self.config.events.touchpad == TouchpadMode::Auto && self.omarchy_detected
            }
            HardwareEvent::KeyboardBacklight { .. } => {
                if !self.config.keyboard_backlight.defer_to_desktop {
                    return false;
                }

                self.session_name_has_owner("org.kde.Solid.PowerManagement")
                    .await
                    || self
                        .session_name_has_owner("org.gnome.SettingsDaemon.MediaKeys")
                        .await
            }
            _ => false,
        }
    }

    async fn session_name_has_owner(&mut self, name: &str) -> bool {
        if self.session_connection.is_none() {
            self.session_connection = Connection::session().await.ok();
        }

        let Some(connection) = self.session_connection.as_ref() else {
            return false;
        };

        let body = (name,);
        let call = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &body,
            )
            .map(|result| result.and_then(|message| message.body().deserialize::<bool>()));

        matches!(call.await, Ok(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{AuraMode, PowerProfile};

    #[test]
    fn auto_backend_prefers_omarchy_then_swayosd_then_notify() {
        let omarchy = BackendEnvironment {
            omarchy_path_set: true,
            omarchy_shell: Some(PathBuf::from("/usr/bin/omarchy-shell")),
            swayosd_client: Some(PathBuf::from("/usr/bin/swayosd-client")),
            swayosd_running: true,
        };
        assert_eq!(
            select_backend(BackendChoice::Auto, &omarchy),
            BackendChoice::Omarchy
        );

        let swayosd = BackendEnvironment {
            omarchy_path_set: false,
            omarchy_shell: Some(PathBuf::from("/usr/bin/omarchy-shell")),
            swayosd_client: Some(PathBuf::from("/usr/bin/swayosd-client")),
            swayosd_running: true,
        };
        assert_eq!(
            select_backend(BackendChoice::Auto, &swayosd),
            BackendChoice::Swayosd
        );

        let notify = BackendEnvironment {
            omarchy_path_set: false,
            omarchy_shell: None,
            swayosd_client: None,
            swayosd_running: false,
        };
        assert_eq!(
            select_backend(BackendChoice::Auto, &notify),
            BackendChoice::Notify
        );
    }

    #[test]
    fn explicit_backend_is_preserved() {
        let environment = BackendEnvironment {
            omarchy_path_set: true,
            omarchy_shell: Some(PathBuf::from("/usr/bin/omarchy-shell")),
            swayosd_client: None,
            swayosd_running: false,
        };
        assert_eq!(
            select_backend(BackendChoice::Notify, &environment),
            BackendChoice::Notify
        );
    }

    #[test]
    fn keyboard_backlight_payload_has_progress_and_percent_text() {
        let event = HardwareEvent::KeyboardBacklight {
            percent: 67,
            level: 2,
            max: 3,
        };
        let payload = OsdPayload::from_event(&event, 1200);
        assert_eq!(payload.icon, "keyboard");
        assert_eq!(payload.progress, Some(67));
        assert_eq!(payload.message, "67%");
        assert_eq!(payload.duration_ms, 1200);
    }

    #[test]
    fn profile_payload_uses_requested_glyphs() {
        assert_eq!(
            OsdPayload::from_event(
                &HardwareEvent::PowerProfile(PowerProfile::Performance),
                1200
            )
            .omarchy_icon,
            "\u{f0210}"
        );
        assert_eq!(
            OsdPayload::from_event(&HardwareEvent::PowerProfile(PowerProfile::Balanced), 1200)
                .omarchy_icon,
            "\u{f0f86}"
        );
        assert_eq!(
            OsdPayload::from_event(&HardwareEvent::PowerProfile(PowerProfile::Quiet), 1200)
                .omarchy_icon,
            "\u{f032a}"
        );
    }

    #[test]
    fn aura_payload_uses_mode_label() {
        let payload = OsdPayload::from_event(&HardwareEvent::AuraMode(AuraMode::Rainbow), 1200);
        assert_eq!(payload.message, "Rainbow");
        assert_eq!(payload.title, "Aura Lighting");
    }

    #[test]
    fn custom_payload_clamps_progress() {
        let payload = OsdPayload::from_event(
            &HardwareEvent::Custom {
                icon: "keyboard".into(),
                title: "Test".into(),
                message: "Boom".into(),
                progress: Some(150),
            },
            1200,
        );
        assert_eq!(payload.progress, Some(100));
        assert_eq!(payload.title, "Test");
    }
}
