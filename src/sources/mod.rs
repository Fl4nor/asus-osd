pub mod asusd;
pub mod dbus;
pub mod rfkill;
pub mod sysfs_leds;
pub mod upower;
#[cfg(feature = "evdev")]
pub mod wmi_evdev;

use tokio::sync::mpsc;
use tracing::debug;

use crate::event::HardwareEvent;

pub const RECONNECT_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Debug, serde::Serialize)]
pub struct SourceEvent {
    pub source: &'static str,
    pub event: HardwareEvent,
    pub raw: serde_json::Value,
}

pub type EventSender = mpsc::Sender<SourceEvent>;

pub async fn emit(
    events: &EventSender,
    source: &'static str,
    event: HardwareEvent,
    raw: serde_json::Value,
) -> bool {
    match events.send(SourceEvent { source, event, raw }).await {
        Ok(()) => true,
        Err(_) => {
            debug!(source, "event receiver closed");
            false
        }
    }
}
