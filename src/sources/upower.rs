use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::StreamExt;
use futures_util::future::join_all;
use std::collections::HashMap;
use tracing::{debug, info};
use zbus::Connection;
use zbus::message::{Sequence, Type};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::dbus::{
    PositionGuard, decode_name_owner_changed, decode_properties_changed, message_path,
    name_owner_changed_stream, properties_changed_stream_for_path, service_exists,
};
use super::{EventSender, RECONNECT_BACKOFF, emit};
use crate::config::Config;
use crate::event::{HardwareEvent, PowerProfile, brightness_percent};
use crate::sleep::SleepMonitor;

const UPOWER_SERVICE: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_INTERFACE: &str = "org.freedesktop.UPower";
const KBD_INTERFACE: &str = "org.freedesktop.UPower.KbdBacklight";
const DEFAULT_KBD_PATH: &str = "/org/freedesktop/UPower/KbdBacklight";

const PROFILES_SERVICE: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const PROFILES_INTERFACE: &str = "org.freedesktop.UPower.PowerProfiles";

const LEGACY_PROFILES_SERVICE: &str = "net.hadess.PowerProfiles";
const LEGACY_PROFILES_PATH: &str = "/net/hadess/PowerProfiles";
const LEGACY_PROFILES_INTERFACE: &str = "net.hadess.PowerProfiles";

pub async fn run(
    events: EventSender,
    config: Config,
    sleep: SleepMonitor,
    asusd_active: Arc<AtomicBool>,
    upower_kbd_available: Arc<AtomicBool>,
) {
    let kbd = run_kbd(
        events.clone(),
        config.clone(),
        sleep.clone(),
        upower_kbd_available,
    );
    let profiles = run_profiles(events, config, sleep, asusd_active);
    tokio::join!(kbd, profiles);
}

async fn run_kbd(
    events: EventSender,
    config: Config,
    sleep: SleepMonitor,
    upower_kbd_available: Arc<AtomicBool>,
) {
    let mut sleep = sleep.subscribe();
    while !events.is_closed() {
        let result = run_kbd_connection(&events, &config, &mut sleep, &upower_kbd_available).await;
        upower_kbd_available.store(false, Ordering::Relaxed);
        if let Err(error) = result {
            debug!(%error, "UPower keyboard backlight watcher disconnected");
        }
        tokio::time::sleep(RECONNECT_BACKOFF).await;
    }
}

pub async fn enumerate_kbd_backlights(
    connection: &Connection,
) -> zbus::Result<Vec<OwnedObjectPath>> {
    let reply = connection
        .call_method(
            Some(UPOWER_SERVICE),
            UPOWER_PATH,
            Some(UPOWER_INTERFACE),
            "EnumerateKbdBacklights",
            &(),
        )
        .await;
    match reply {
        Ok(reply) => reply.body().deserialize(),
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
        {
            Ok(vec![OwnedObjectPath::try_from(DEFAULT_KBD_PATH)?])
        }
        Err(error) => Err(error),
    }
}

async fn run_kbd_connection(
    events: &EventSender,
    config: &Config,
    sleep: &mut crate::sleep::SleepSubscription,
    available: &AtomicBool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let connection = Connection::system().await?;
    let mut owners = name_owner_changed_stream(&connection, UPOWER_SERVICE).await?;
    let rule = zbus::MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(UPOWER_SERVICE)?
        .interface(KBD_INTERFACE)?
        .member("BrightnessChangedWithSource")?
        .path_namespace(DEFAULT_KBD_PATH)?
        .build();
    let mut signals = zbus::MessageStream::for_match_rule(rule, &connection, Some(128)).await?;
    loop {
        let mut baseline = HashMap::new();
        if service_exists(&connection, UPOWER_SERVICE).await? {
            for path in enumerate_kbd_backlights(&connection).await? {
                let proxy =
                    zbus::Proxy::new(&connection, UPOWER_SERVICE, path.as_str(), KBD_INTERFACE)
                        .await?;
                let Ok(max) = proxy.call::<_, _, i32>("GetMaxBrightness", &()).await else {
                    continue;
                };
                let Ok(reply) = proxy.call_method("GetBrightness", &()).await else {
                    continue;
                };
                if max > 0 {
                    baseline.insert(
                        path.to_string(),
                        (
                            max,
                            reply.body().deserialize::<i32>()?,
                            reply.recv_position(),
                        ),
                    );
                }
            }
        }
        available.store(!baseline.is_empty(), Ordering::Relaxed);
        info!(
            backlights = baseline.len(),
            "UPower keyboard backlight baseline loaded"
        );
        loop {
            tokio::select! {
                biased;
                changed = sleep.changed() => {
                    if !changed?.sleeping { break; }
                }
                owner = owners.next() => {
                    let Some(owner) = owner else { return Ok(()); };
                    if decode_name_owner_changed(&owner?)?.0 == UPOWER_SERVICE { break; }
                }
                message = signals.next() => {
                    let Some(message) = message else { return Ok(()); };
                    let message = message?;
                    if sleep.current().sleeping { continue; }
                    let path = message_path(&message);
                    let Some((max, last, position)) = baseline.get_mut(&path) else { continue; };
                    if message.recv_position() < *position { continue; }
                    let (raw_level, source): (i32, String) = message.body().deserialize()?;
                    let level = raw_level.clamp(0, *max);
                    if level == std::mem::replace(last, level) || !config.allows_kbd_backlight_source(&source) {
                        continue;
                    }
                    let max = *max as u32;
                    let event = HardwareEvent::KeyboardBacklight { percent: brightness_percent(level, max), level: level as u32, max };
                    if !emit(events, "upower", event, serde_json::json!({ "path": path, "level": raw_level, "source": source })).await { return Ok(()); }
                }
            }
        }
    }
}

struct ProfileWatcher {
    service: &'static str,
    path: &'static str,
    interface: &'static str,
}

async fn run_profiles(
    events: EventSender,
    config: Config,
    sleep: SleepMonitor,
    asusd_active: Arc<AtomicBool>,
) {
    let primary = run_profile_service(
        ProfileWatcher {
            service: PROFILES_SERVICE,
            path: PROFILES_PATH,
            interface: PROFILES_INTERFACE,
        },
        events.clone(),
        config.clone(),
        sleep.subscribe(),
        asusd_active.clone(),
    );
    let legacy = run_profile_service(
        ProfileWatcher {
            service: LEGACY_PROFILES_SERVICE,
            path: LEGACY_PROFILES_PATH,
            interface: LEGACY_PROFILES_INTERFACE,
        },
        events,
        config,
        sleep.subscribe(),
        asusd_active,
    );
    join_all([primary, legacy]).await;
}

async fn run_profile_service(
    watcher: ProfileWatcher,
    events: EventSender,
    _config: Config,
    mut sleep: crate::sleep::SleepSubscription,
    asusd_active: Arc<AtomicBool>,
) {
    loop {
        match run_profile_service_connection(&watcher, &events, &mut sleep, &asusd_active).await {
            Ok(()) => debug!(service = watcher.service, "power profile stream ended"),
            Err(error) => {
                debug!(service = watcher.service, %error, "power profile watcher disconnected")
            }
        }
        tokio::time::sleep(RECONNECT_BACKOFF).await;
    }
}

async fn run_profile_service_connection(
    watcher: &ProfileWatcher,
    events: &EventSender,
    sleep: &mut crate::sleep::SleepSubscription,
    asusd_active: &Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let connection = Connection::system().await?;
    let mut name_owner = name_owner_changed_stream(&connection, watcher.service).await?;
    let mut properties =
        properties_changed_stream_for_path(&connection, watcher.service, watcher.path).await?;

    let mut guard: PositionGuard<Sequence> = PositionGuard::default();
    let mut active = false;
    let mut last_profile = None;

    match fetch_profile_baseline(&connection, watcher).await {
        Ok((profile, position)) => {
            last_profile = profile;
            guard.reset(position);
            active = true;
            debug!(
                service = watcher.service,
                profile = ?last_profile,
                "power profile baseline loaded"
            );
        }
        Err(error) => {
            if !service_exists(&connection, watcher.service).await? {
                debug!(
                    service = watcher.service,
                    "power profile service is not running"
                );
            } else {
                return Err(error);
            }
        }
    }

    loop {
        tokio::select! {
            biased;
            changed = sleep.changed() => {
                changed?;
                if sleep.current().sleeping {
                    continue;
                }
                match fetch_profile_baseline(&connection, watcher).await {
                    Ok((profile, position)) => {
                        last_profile = profile;
                        guard.reset(position);
                        active = true;
                    }
                    Err(error) => {
                        active = false;
                        if service_exists(&connection, watcher.service).await? {
                            return Err(error);
                        }
                    }
                }
            }
            message = name_owner.next() => {
                let Some(message) = message else { return Ok(()); };
                let message = message?;
                let (name, _, new_owner) = decode_name_owner_changed(&message)?;
                if name != watcher.service {
                    continue;
                }
                if new_owner.is_empty() {
                    active = false;
                    last_profile = None;
                    continue;
                }
                let (profile, position) = fetch_profile_baseline(&connection, watcher).await?;
                last_profile = profile;
                guard.reset(position);
                active = true;
            }
            message = properties.next() => {
                let Some(message) = message else { return Ok(()); };
                let message = message?;
                if sleep.current().sleeping || !active || guard.is_stale(&message.recv_position()) {
                    continue;
                }
                let (interface, changed, _invalidated) = decode_properties_changed(&message)?;
                if interface != watcher.interface {
                    continue;
                }
                let Some(value) = changed.get("ActiveProfile") else {
                    continue;
                };
                let Ok(raw) = <&str>::try_from(value) else {
                    continue;
                };
                let Ok(profile) = raw.parse::<PowerProfile>() else {
                    debug!(service = watcher.service, profile = raw, "unknown power profile");
                    continue;
                };
                let previous = last_profile.replace(profile);
                if asusd_active.load(Ordering::Relaxed) || (watcher.service == LEGACY_PROFILES_SERVICE && service_exists(&connection, PROFILES_SERVICE).await?) {
                    debug!(service = watcher.service, "ignoring power profile because asusd is active");
                    continue;
                }
                if previous == Some(profile) {
                    continue;
                }
                if !emit(events, "upower_power_profiles", HardwareEvent::PowerProfile(profile), serde_json::json!({ "service": watcher.service, "active_profile": raw })).await {
                    return Ok(());
                }
            }
        }
    }
}

async fn fetch_profile_baseline(
    connection: &Connection,
    watcher: &ProfileWatcher,
) -> Result<(Option<PowerProfile>, Sequence), Box<dyn std::error::Error + Send + Sync>> {
    let body = (watcher.interface, "ActiveProfile");
    let reply = connection
        .call_method(
            Some(watcher.service),
            watcher.path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &body,
        )
        .await?;
    let value: OwnedValue = reply.body().deserialize()?;
    let raw = <&str>::try_from(&value)?;
    Ok((raw.parse().ok(), reply.recv_position()))
}

#[cfg(test)]
mod tests {
    use crate::event::brightness_percent;

    #[test]
    fn upower_percent_rounding_matches_three_step_backlight() {
        assert_eq!(brightness_percent(1, 3), 33);
        assert_eq!(brightness_percent(2, 3), 67);
        assert_eq!(brightness_percent(3, 3), 100);
    }
}
