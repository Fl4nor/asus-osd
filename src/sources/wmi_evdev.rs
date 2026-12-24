use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use evdev::Key;
use tokio::io::{Interest, unix::AsyncFd};
use tokio::task::JoinSet;

use super::{EventSender, RECONNECT_BACKOFF, emit, sysfs_leds};
use crate::config::{Config, TouchpadMode};
use crate::event::HardwareEvent;
use crate::sleep::SleepMonitor;

pub fn devices() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let event = name.to_str()?.strip_prefix("event")?;
            if event.is_empty() || !event.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let label = fs::read_to_string(entry.path().join("device/name")).ok()?;
            (label.trim_end() == "Asus WMI hotkeys").then(|| Path::new("/dev/input").join(name))
        })
        .collect()
}

pub fn open(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    let device = file.metadata()?.rdev();
    let name = fs::read_to_string(format!(
        "/sys/dev/char/{}:{}/device/name",
        libc::major(device),
        libc::minor(device)
    ))?;
    if name.trim_end() != "Asus WMI hotkeys" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "device is not Asus WMI hotkeys",
        ));
    }
    Ok(file)
}

pub async fn run(events: EventSender, sleep: SleepMonitor, config: Config) {
    let touchpad = match config.events.touchpad {
        TouchpadMode::Always => true,
        TouchpadMode::Never => false,
        TouchpadMode::Auto => !crate::osd::omarchy_available(),
    };
    let leds = if config.sources.sysfs_leds {
        sysfs_leds::devices()
    } else {
        Vec::new()
    };
    let camera = config.events.camera_privacy
        && !leds
            .iter()
            .any(|(_, kind)| *kind == sysfs_leds::Led::Camera);
    let fn_lock = config.events.fn_lock
        && !leds
            .iter()
            .any(|(_, kind)| *kind == sysfs_leds::Led::FnLock);
    let mut tasks = JoinSet::new();
    for path in devices() {
        let events = events.clone();
        let sleep = sleep.clone();
        let enabled = config.sources.wmi_evdev == crate::config::WmiEvdevMode::Enabled;
        tasks.spawn(async move {
            while !events.is_closed() {
                match open(&path) {
                    Ok(file) => {
                        if let Err(error) =
                            watch(file, &events, &sleep, touchpad, camera, fn_lock).await
                        {
                            tracing::debug!(%error, "WMI stream ended");
                        }
                    }
                    Err(error) => {
                        tracing::debug!(path = %path.display(), %error, "WMI device unavailable");
                        if !enabled {
                            break;
                        }
                    }
                }
                tokio::time::sleep(RECONNECT_BACKOFF).await;
            }
        });
    }
    while tasks.join_next().await.is_some() {}
}

async fn watch(
    file: File,
    events: &EventSender,
    sleep: &SleepMonitor,
    touchpad: bool,
    camera: bool,
    fn_lock: bool,
) -> io::Result<()> {
    // SAFETY: File owns the stable descriptor until AsyncFd unregisters it.
    let fd = unsafe { AsyncFd::register(file) }.map_err(|error| error.into_parts().1)?;
    let mut subscription = sleep.subscribe();
    loop {
        tokio::select! {
            biased;
            _ = subscription.changed() => {
                return Ok(());
            }
            input = fd.async_io(Interest::READABLE, read_input) => {
                let input = input?;
                if input.type_ == 1 && input.value == 1 && !sleep.current().sleeping {
                    if let Some(event) = key_event(Key(input.code), touchpad, camera, fn_lock) {
                        if !emit(events, "wmi_evdev", event, serde_json::json!({ "key_code": input.code, "value": input.value })).await { return Ok(()); }
                    }
                }
            }
        }
    }
}

fn read_input(mut file: &File) -> io::Result<libc::input_event> {
    let mut event = MaybeUninit::<libc::input_event>::zeroed();
    // SAFETY: The zeroed storage is valid for byte writes and input_event contains only integers.
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(event.as_mut_ptr().cast(), size_of::<libc::input_event>())
    };
    let size = file.read(bytes)?;
    if size != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "short input event",
        ));
    }
    // SAFETY: A complete kernel record initialized the storage.
    Ok(unsafe { event.assume_init() })
}

fn key_event(key: Key, touchpad: bool, camera: bool, fn_lock: bool) -> Option<HardwareEvent> {
    match key {
        Key::KEY_TOUCHPAD_ON if touchpad => Some(HardwareEvent::Touchpad { enabled: true }),
        Key::KEY_TOUCHPAD_OFF if touchpad => Some(HardwareEvent::Touchpad { enabled: false }),
        Key::KEY_TOUCHPAD_TOGGLE if touchpad => Some(HardwareEvent::TouchpadToggled),
        Key(0x24b) if camera => Some(HardwareEvent::CameraPrivacy { enabled: true }),
        Key(0x24c) if camera => Some(HardwareEvent::CameraPrivacy { enabled: false }),
        Key(0x24d) if camera => Some(HardwareEvent::CameraToggled),
        Key::KEY_FN_ESC if fn_lock => Some(HardwareEvent::FnLockToggled),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_reports_unknown_state_without_typing_events() {
        assert_eq!(
            key_event(Key::KEY_FN_ESC, true, true, true),
            Some(HardwareEvent::FnLockToggled)
        );
        assert_eq!(key_event(Key::KEY_TOUCHPAD_TOGGLE, false, true, true), None);
        assert_eq!(key_event(Key::KEY_A, true, true, true), None);
    }
}
