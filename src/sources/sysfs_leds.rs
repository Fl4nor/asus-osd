use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::{Interest, unix::AsyncFd};
use tokio::task::JoinSet;

use super::{EventSender, RECONNECT_BACKOFF, emit};
use crate::event::{HardwareEvent, brightness_percent};
use crate::sleep::SleepMonitor;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Led {
    Keyboard,
    Camera,
    FnLock,
}

pub fn devices() -> Vec<(PathBuf, Led)> {
    let Ok(entries) = fs::read_dir("/sys/class/leds") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let kind = if name == "asus::kbd_backlight" {
                Led::Keyboard
            } else if name.starts_with("asus") && name.contains("camera") {
                Led::Camera
            } else if name.starts_with("asus")
                && (name.contains("fn_lock") || name.contains("fnlock"))
            {
                Led::FnLock
            } else {
                return None;
            };
            entry
                .path()
                .join("brightness_hw_changed")
                .is_file()
                .then(|| (entry.path(), kind))
        })
        .collect()
}

pub async fn run(events: EventSender, sleep: SleepMonitor, upower_kbd: Arc<AtomicBool>) {
    let mut tasks = JoinSet::new();
    for (path, kind) in devices() {
        let events = events.clone();
        let sleep = sleep.clone();
        let upower_kbd = upower_kbd.clone();
        tasks.spawn(async move {
            while !events.is_closed() {
                if let Err(error) = watch(&path, kind, &events, &sleep, &upower_kbd).await {
                    tracing::debug!(path = %path.display(), %error, "LED watcher disconnected");
                }
                tokio::time::sleep(RECONNECT_BACKOFF).await;
            }
        });
    }
    while tasks.join_next().await.is_some() {}
}

fn read_change(mut file: &File) -> io::Result<Option<i32>> {
    file.seek(SeekFrom::Start(0))?;
    let mut value = String::new();
    match file.read_to_string(&mut value) {
        Ok(_) => value.trim().parse().map(Some).map_err(io::Error::other),
        Err(error) if error.raw_os_error() == Some(libc::ENODATA) => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_number(path: &Path) -> io::Result<i32> {
    fs::read_to_string(path)?
        .trim()
        .parse()
        .map_err(io::Error::other)
}

async fn watch(
    path: &Path,
    kind: Led,
    events: &EventSender,
    sleep: &SleepMonitor,
    upower_kbd: &AtomicBool,
) -> io::Result<()> {
    let file = File::open(path.join("brightness_hw_changed"))?;
    let max = read_number(&path.join("max_brightness"))?.max(1) as u32;
    // SAFETY: File owns the stable descriptor until AsyncFd unregisters it.
    let fd = unsafe { AsyncFd::register_with_interest(file, Interest::PRIORITY) }
        .map_err(|error| error.into_parts().1)?;
    read_change(fd.get_ref())?;
    let mut last = read_number(&path.join("brightness"))?;
    let mut sleep = sleep.subscribe();
    loop {
        tokio::select! {
            biased;
            state = sleep.changed() => {
                let Ok(state) = state else { return Ok(()); };
                if !state.sleeping {
                    read_change(fd.get_ref())?;
                    last = read_number(&path.join("brightness"))?;
                }
            }
            ready = fd.ready(Interest::PRIORITY) => {
                ready?.clear_ready();
                let Some(level) = read_change(fd.get_ref())? else { continue; };
                if level == std::mem::replace(&mut last, level) || sleep.current().sleeping {
                    continue;
                }
                let event = match kind {
                    Led::Keyboard if upower_kbd.load(Ordering::Relaxed) => continue,
                    Led::Keyboard => HardwareEvent::KeyboardBacklight { percent: brightness_percent(level, max), level: level.clamp(0, max as i32) as u32, max },
                    Led::Camera => HardwareEvent::CameraPrivacy { enabled: level == 0 },
                    Led::FnLock => HardwareEvent::FnLock { enabled: level != 0 },
                };
                if !emit(events, "sysfs_leds", event, serde_json::json!({ "path": path, "level": level })).await { return Ok(()); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_from_start_even_after_previous_read() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"2\n").unwrap();
        assert_eq!(read_change(&file).unwrap(), Some(2));
        assert_eq!(read_change(&file).unwrap(), Some(2));
    }
}
