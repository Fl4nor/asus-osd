use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::time::{Duration, Instant};

use tokio::io::unix::AsyncFd;
use tracing::{debug, info};

use super::{EventSender, RECONNECT_BACKOFF, emit};
use crate::event::{HardwareEvent, RadioKind};

pub const DEBOUNCE_WINDOW: Duration = Duration::from_millis(150);

const RFKILL_OP_ADD: u8 = 0;
const RFKILL_OP_DEL: u8 = 1;
const RFKILL_OP_CHANGE: u8 = 2;
const RFKILL_OP_CHANGE_ALL: u8 = 3;

const RFKILL_TYPE_ALL: u8 = 0;
const RFKILL_TYPE_WLAN: u8 = 1;
const RFKILL_TYPE_BLUETOOTH: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RfkillEvent {
    pub idx: u32,
    pub radio_type: u8,
    pub op: u8,
    pub soft: bool,
    pub hard: bool,
}

impl RfkillEvent {
    pub fn parse(bytes: &[u8; 8]) -> Self {
        Self {
            idx: u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            radio_type: bytes[4],
            op: bytes[5],
            soft: bytes[6] != 0,
            hard: bytes[7] != 0,
        }
    }

    pub fn blocked(self) -> bool {
        self.soft || self.hard
    }
}

#[derive(Clone, Copy, Debug)]
struct RadioState {
    kind: RadioKind,
    blocked: bool,
}

#[derive(Clone, Copy, Debug)]
struct PendingChange {
    idx: u32,
    kind: RadioKind,
    initial_blocked: bool,
    current_blocked: bool,
}

#[derive(Debug)]
struct Pending {
    deadline: Instant,
    changes: Vec<PendingChange>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RfkillEffects {
    pub events: Vec<HardwareEvent>,
    pub deadline: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct RfkillTracker {
    devices: HashMap<u32, RadioState>,
    pending: Option<Pending>,
}

impl RfkillTracker {
    pub fn apply(&mut self, event: RfkillEvent, now: Instant) -> RfkillEffects {
        let mut events = Vec::new();
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.deadline <= now)
        {
            events.extend(self.flush(now));
        }

        match event.op {
            RFKILL_OP_ADD => {
                self.devices.insert(
                    event.idx,
                    RadioState {
                        kind: radio_kind(event.radio_type),
                        blocked: event.blocked(),
                    },
                );
            }
            RFKILL_OP_DEL => {
                self.devices.remove(&event.idx);
            }
            RFKILL_OP_CHANGE => {
                let blocked = event.blocked();
                if let Some(state) = self.devices.get_mut(&event.idx) {
                    let previous = state.blocked;
                    state.blocked = blocked;
                    if previous != blocked {
                        let kind = state.kind;
                        self.record_change(event.idx, kind, previous, blocked, now);
                    }
                } else {
                    let kind = radio_kind(event.radio_type);
                    self.devices.insert(event.idx, RadioState { kind, blocked });
                }
            }
            RFKILL_OP_CHANGE_ALL => {
                let blocked = event.blocked();
                let updated: Vec<(u32, RadioKind, bool)> = self
                    .devices
                    .iter()
                    .filter(|(_, state)| {
                        event.radio_type == RFKILL_TYPE_ALL
                            || state.kind == radio_kind(event.radio_type)
                    })
                    .map(|(idx, state)| (*idx, state.kind, state.blocked))
                    .collect();

                for (idx, kind, previous) in updated {
                    if previous == blocked {
                        continue;
                    }
                    if let Some(state) = self.devices.get_mut(&idx) {
                        state.blocked = blocked;
                    }
                    self.record_change(idx, kind, previous, blocked, now);
                }
            }
            _ => {}
        }

        RfkillEffects {
            events,
            deadline: self.pending.as_ref().map(|pending| pending.deadline),
        }
    }

    pub fn flush(&mut self, now: Instant) -> Vec<HardwareEvent> {
        let Some(pending) = self.pending.take() else {
            return Vec::new();
        };
        if now < pending.deadline {
            self.pending = Some(pending);
            return Vec::new();
        }

        let effective: Vec<PendingChange> = pending
            .changes
            .into_iter()
            .filter(|change| change.initial_blocked != change.current_blocked)
            .collect();
        if effective.is_empty() {
            return Vec::new();
        }

        if let Some(blocked) = self.airplane_blocked(&effective) {
            return vec![HardwareEvent::AirplaneMode(blocked)];
        }

        let changed_kinds: HashSet<_> = effective.iter().map(|change| change.kind).collect();
        changed_kinds
            .into_iter()
            .filter_map(|kind| {
                let radios = self
                    .devices
                    .iter()
                    .filter(|(_, device)| device.kind == kind);
                let enabled = radios.clone().any(|(_, device)| !device.blocked);
                let was_enabled = radios.into_iter().any(|(idx, device)| {
                    let blocked = effective
                        .iter()
                        .find(|change| change.idx == *idx)
                        .map_or(device.blocked, |change| change.initial_blocked);
                    !blocked
                });
                (enabled != was_enabled).then_some(HardwareEvent::WirelessRadio { kind, enabled })
            })
            .collect()
    }

    fn raw_states(&self) -> serde_json::Value {
        let states: BTreeMap<_, _> = self
            .devices
            .iter()
            .map(|(index, state)| {
                (
                    index.to_string(),
                    serde_json::json!({"kind": state.kind, "blocked": state.blocked}),
                )
            })
            .collect();
        serde_json::json!({ "devices": states })
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    fn record_change(
        &mut self,
        idx: u32,
        kind: RadioKind,
        previous: bool,
        current: bool,
        now: Instant,
    ) {
        let pending = self.pending.get_or_insert_with(|| Pending {
            deadline: now + DEBOUNCE_WINDOW,
            changes: Vec::new(),
        });

        if let Some(change) = pending.changes.iter_mut().find(|change| change.idx == idx) {
            change.current_blocked = current;
        } else {
            pending.changes.push(PendingChange {
                idx,
                kind,
                initial_blocked: previous,
                current_blocked: current,
            });
        }
    }

    fn airplane_blocked(&self, effective: &[PendingChange]) -> Option<bool> {
        let mut kind_states: HashMap<RadioKind, Option<bool>> = HashMap::new();
        for state in self.devices.values() {
            kind_states
                .entry(state.kind)
                .and_modify(|value| {
                    if *value != Some(state.blocked) {
                        *value = None;
                    }
                })
                .or_insert(Some(state.blocked));
        }

        if kind_states.len() < 2 {
            return None;
        }

        let changed_kinds: HashSet<RadioKind> =
            effective.iter().map(|change| change.kind).collect();
        if changed_kinds.len() != kind_states.len()
            || !kind_states.keys().all(|kind| changed_kinds.contains(kind))
        {
            return None;
        }

        let states: Vec<bool> = kind_states.values().copied().collect::<Option<Vec<_>>>()?;
        let first = *states.first()?;
        if states.iter().all(|state| *state == first) {
            Some(first)
        } else {
            None
        }
    }
}

fn radio_kind(radio_type: u8) -> RadioKind {
    match radio_type {
        RFKILL_TYPE_WLAN => RadioKind::Wifi,
        RFKILL_TYPE_BLUETOOTH => RadioKind::Bluetooth,
        other => RadioKind::Other(other),
    }
}

pub async fn run(events: EventSender, sleep: crate::sleep::SleepMonitor) {
    let mut sleep = sleep.subscribe();
    while !events.is_closed() {
        if sleep.current().sleeping && sleep.wait_until_awake().await.is_err() {
            return;
        }
        let result = tokio::select! {
            biased;
            _ = sleep.changed() => continue,
            result = run_device(&events) => result,
        };
        match result {
            Ok(()) => debug!("rfkill stream ended"),
            Err(error) => debug!(%error, "rfkill watcher disconnected; retrying"),
        }
        tokio::time::sleep(RECONNECT_BACKOFF).await;
    }
}

async fn run_device(events: &EventSender) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open("/dev/rfkill")?;
    let async_fd = register_rfkill(file)?;
    let mut tracker = RfkillTracker::default();

    loop {
        match read_event(async_fd.get_ref().as_raw_fd()) {
            Ok(event) => {
                let _ = tracker.apply(event, Instant::now());
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error.into()),
        }
    }

    tracker.pending = None;
    info!(devices = tracker.device_count(), "rfkill baseline loaded");
    let mut deadline = None;

    loop {
        let timer = async {
            match deadline {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            ready = async_fd.readable() => {
                let mut guard = ready?;
                loop {
                    match guard.try_io(|inner| read_event(inner.get_ref().as_raw_fd())) {
                        Ok(Ok(event)) => {
                            let effects = tracker.apply(event, Instant::now());
                            for event in effects.events {
                                if !emit(events, "rfkill", event, tracker.raw_states()).await {
                                    return Ok(());
                                }
                            }
                            deadline = effects.deadline;
                        }
                        Ok(Err(error)) => return Err(error.into()),
                        Err(_would_block) => break,
                    }
                }
            }
            _ = timer => {
                let flushed = tracker.flush(Instant::now());
                deadline = tracker.pending.as_ref().map(|pending| pending.deadline);
                for event in flushed {
                    if !emit(events, "rfkill", event, tracker.raw_states()).await {
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[allow(deprecated)]
fn register_rfkill(file: File) -> std::io::Result<AsyncFd<File>> {
    AsyncFd::new(file)
}

fn read_event(fd: i32) -> std::io::Result<RfkillEvent> {
    let mut buffer = [0_u8; 8];
    let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast::<libc::c_void>(), buffer.len()) };
    if read < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if read == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "/dev/rfkill reached end of file",
        ));
    }
    if read as usize != buffer.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "short rfkill event",
        ));
    }
    Ok(RfkillEvent::parse(&buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(idx: u32, radio_type: u8) -> RfkillEvent {
        RfkillEvent {
            idx,
            radio_type,
            op: RFKILL_OP_ADD,
            soft: false,
            hard: false,
        }
    }

    fn change(idx: u32, radio_type: u8, blocked: bool) -> RfkillEvent {
        RfkillEvent {
            idx,
            radio_type,
            op: RFKILL_OP_CHANGE,
            soft: blocked,
            hard: false,
        }
    }

    #[test]
    fn parses_little_endian_native_rfkill_struct() {
        let bytes = [0, 0, 0, 0, RFKILL_TYPE_WLAN, RFKILL_OP_CHANGE, 1, 0];
        let event = RfkillEvent::parse(&bytes);
        assert_eq!(event.idx, 0);
        assert_eq!(event.radio_type, RFKILL_TYPE_WLAN);
        assert_eq!(event.op, RFKILL_OP_CHANGE);
        assert!(event.soft);
        assert!(!event.hard);
        assert!(event.blocked());
    }

    #[test]
    fn initial_add_snapshot_does_not_emit() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        let effects = tracker.apply(add(0, RFKILL_TYPE_BLUETOOTH), now);
        assert!(effects.events.is_empty());
        assert_eq!(effects.deadline, None);
        let effects = tracker.apply(add(1, RFKILL_TYPE_WLAN), now);
        assert!(effects.events.is_empty());
        assert!(tracker.flush(now + DEBOUNCE_WINDOW).is_empty());
        assert_eq!(tracker.device_count(), 2);
    }

    #[test]
    fn coalesces_wlan_and_bluetooth_into_airplane_mode() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        tracker.apply(add(0, RFKILL_TYPE_BLUETOOTH), now);
        tracker.apply(add(1, RFKILL_TYPE_WLAN), now);

        let first = tracker.apply(change(1, RFKILL_TYPE_WLAN, true), now);
        assert!(first.events.is_empty());
        assert!(first.deadline.is_some());
        let second = tracker.apply(
            change(0, RFKILL_TYPE_BLUETOOTH, true),
            now + Duration::from_millis(50),
        );
        assert!(second.events.is_empty());

        let events = tracker.flush(now + DEBOUNCE_WINDOW + Duration::from_millis(1));
        assert_eq!(events, [HardwareEvent::AirplaneMode(true)]);
    }

    #[test]
    fn coalesces_unblocking_all_radios_into_airplane_off() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        let mut blocked_wifi = add(1, RFKILL_TYPE_WLAN);
        blocked_wifi.soft = true;
        let mut blocked_bluetooth = add(0, RFKILL_TYPE_BLUETOOTH);
        blocked_bluetooth.soft = true;
        tracker.apply(blocked_wifi, now);
        tracker.apply(blocked_bluetooth, now);

        tracker.apply(change(1, RFKILL_TYPE_WLAN, false), now);
        tracker.apply(
            change(0, RFKILL_TYPE_BLUETOOTH, false),
            now + Duration::from_millis(20),
        );
        assert_eq!(
            tracker.flush(now + DEBOUNCE_WINDOW),
            [HardwareEvent::AirplaneMode(false)]
        );
    }

    #[test]
    fn single_radio_change_emits_wireless_radio() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        tracker.apply(add(0, RFKILL_TYPE_BLUETOOTH), now);
        tracker.apply(add(1, RFKILL_TYPE_WLAN), now);
        tracker.apply(change(1, RFKILL_TYPE_WLAN, true), now);
        assert_eq!(
            tracker.flush(now + DEBOUNCE_WINDOW),
            [HardwareEvent::WirelessRadio {
                kind: RadioKind::Wifi,
                enabled: false,
            }]
        );
    }

    #[test]
    fn one_blocked_wifi_adapter_does_not_disable_wifi() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        tracker.apply(add(0, RFKILL_TYPE_WLAN), now);
        tracker.apply(add(1, RFKILL_TYPE_WLAN), now);
        tracker.apply(change(1, RFKILL_TYPE_WLAN, true), now);
        assert!(tracker.flush(now + DEBOUNCE_WINDOW).is_empty());
    }

    #[test]
    fn toggling_back_within_window_emits_nothing() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        tracker.apply(add(1, RFKILL_TYPE_WLAN), now);
        tracker.apply(change(1, RFKILL_TYPE_WLAN, true), now);
        tracker.apply(
            change(1, RFKILL_TYPE_WLAN, false),
            now + Duration::from_millis(30),
        );
        assert!(tracker.flush(now + DEBOUNCE_WINDOW).is_empty());
    }

    #[test]
    fn change_all_updates_every_tracked_radio() {
        let now = Instant::now();
        let mut tracker = RfkillTracker::default();
        tracker.apply(add(0, RFKILL_TYPE_BLUETOOTH), now);
        tracker.apply(add(1, RFKILL_TYPE_WLAN), now);
        tracker.apply(
            RfkillEvent {
                idx: 0,
                radio_type: RFKILL_TYPE_ALL,
                op: RFKILL_OP_CHANGE_ALL,
                soft: true,
                hard: false,
            },
            now,
        );
        assert_eq!(
            tracker.flush(now + DEBOUNCE_WINDOW),
            [HardwareEvent::AirplaneMode(true)]
        );
    }
}
