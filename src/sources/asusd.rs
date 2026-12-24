use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::StreamExt;
use tracing::{debug, info};
use zbus::connection::Connection;
use zbus::message::Sequence;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::dbus::{
    PositionGuard, decode_name_owner_changed, decode_properties_changed, message_path,
    name_owner_changed_stream, properties_changed_stream, service_exists,
};
use super::{EventSender, RECONNECT_BACKOFF, emit};
use crate::config::Config;
use crate::event::{AuraMode, HardwareEvent, PowerProfile, armoury_label};
use crate::sleep::SleepMonitor;

pub const SERVICE: &str = "xyz.ljones.Asusd";
const OBJECT_MANAGER_PATH: &str = "/xyz/ljones";
const PROPERTIES_PATH_NAMESPACE: &str = "/xyz/ljones";
const PLATFORM_INTERFACE: &str = "xyz.ljones.Platform";
const AURA_INTERFACE: &str = "xyz.ljones.Aura";
const SLASH_INTERFACE: &str = "xyz.ljones.Slash";
const ANIME_INTERFACE: &str = "xyz.ljones.Anime";
const ARMOURY_INTERFACE: &str = "xyz.ljones.AsusArmoury";

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

pub async fn run(
    events: EventSender,
    config: Config,
    sleep: SleepMonitor,
    asusd_active: Arc<AtomicBool>,
) {
    let mut sleep = sleep.subscribe();
    while !events.is_closed() {
        match run_connection(&events, &config, &mut sleep, &asusd_active).await {
            Ok(()) => debug!("asusd watcher connection ended"),
            Err(error) => {
                debug!(%error, "asusd watcher disconnected; retrying");
            }
        }
        asusd_active.store(false, Ordering::Relaxed);
        tokio::time::sleep(RECONNECT_BACKOFF).await;
    }
}

async fn run_connection(
    events: &EventSender,
    config: &Config,
    sleep: &mut crate::sleep::SleepSubscription,
    asusd_active: &Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let connection = Connection::system().await?;
    let mut properties =
        properties_changed_stream(&connection, SERVICE, PROPERTIES_PATH_NAMESPACE).await?;
    let mut name_owner = name_owner_changed_stream(&connection, SERVICE).await?;

    let mut active = false;
    let mut guard: PositionGuard<Sequence> = PositionGuard::default();
    let mut known: HashMap<String, HardwareEvent> = HashMap::new();

    match fetch_baseline(&connection).await {
        Ok((objects, position)) => {
            known = baseline_events(&objects, config);
            guard.reset(position);
            active = true;
            asusd_active.store(true, Ordering::Relaxed);
            info!(objects = known.len(), "asusd baseline loaded");
        }
        Err(error) => {
            asusd_active.store(false, Ordering::Relaxed);
            if service_exists(&connection, SERVICE).await? {
                return Err(error);
            }
            debug!(%error, "asusd is not currently running; waiting for owner change");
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

                known.clear();
                match fetch_baseline(&connection).await {
                    Ok((objects, position)) => {
                        known = baseline_events(&objects, config);
                        guard.reset(position);
                        active = true;
                        asusd_active.store(true, Ordering::Relaxed);
                        info!(objects = known.len(), "asusd baseline reloaded after wake");
                    }
                    Err(error) => {
                        active = false;
                        asusd_active.store(false, Ordering::Relaxed);
                        if service_exists(&connection, SERVICE).await? {
                            return Err(error);
                        }
                    }
                }
            }
            message = name_owner.next() => {
                let Some(message) = message else { return Ok(()); };
                let message = message?;
                let (name, _, new_owner) = decode_name_owner_changed(&message)?;
                if name != SERVICE {
                    continue;
                }

                if new_owner.is_empty() {
                    active = false;
                    known.clear();
                    asusd_active.store(false, Ordering::Relaxed);
                    info!("asusd disappeared from the bus");
                    continue;
                }

                match fetch_baseline(&connection).await {
                    Ok((objects, position)) => {
                        known = baseline_events(&objects, config);
                        guard.reset(position);
                        active = true;
                        asusd_active.store(true, Ordering::Relaxed);
                        info!(objects = known.len(), "asusd baseline replaced after owner change");
                    }
                    Err(error) => return Err(error),
                }
            }
            message = properties.next() => {
                let Some(message) = message else { return Ok(()); };
                let message = message?;
                if sleep.current().sleeping || !active || guard.is_stale(&message.recv_position()) {
                    continue;
                }

                let path = message_path(&message);
                let (interface, changed, _invalidated) = match decode_properties_changed(&message) {
                    Ok(parts) => parts,
                    Err(error) => {
                        debug!(%error, "ignoring malformed PropertiesChanged signal");
                        continue;
                    }
                };

                for (property, value) in changed {
                    let Some(event) = event_from_property(&path, &interface, &property, &value, config)
                    else {
                        continue;
                    };
                    let key = event_key(&path, &interface, &property);
                    if known.get(&key) == Some(&event) {
                        continue;
                    }
                    known.insert(key, event.clone());
                    if !emit(events, "asusd", event, serde_json::json!({ "path": path, "interface": interface, "property": property, "value": value })).await {
                        return Ok(());
                    }
                }
            }
        }
    }
}

pub async fn fetch_baseline(
    connection: &Connection,
) -> Result<(ManagedObjects, Sequence), Box<dyn std::error::Error + Send + Sync>> {
    let mut last_error = None;
    for path in ["/", OBJECT_MANAGER_PATH] {
        match connection
            .call_method(
                Some(SERVICE),
                path,
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .await
        {
            Ok(message) => {
                let position = message.recv_position();
                let objects: ManagedObjects = message.body().deserialize()?;
                return Ok((objects, position));
            }
            Err(error) => last_error = Some(error),
        }
    }

    Err(last_error
        .expect("at least one object manager path was attempted")
        .into())
}

fn baseline_events(objects: &ManagedObjects, config: &Config) -> HashMap<String, HardwareEvent> {
    let mut events = HashMap::new();

    for (path, interfaces) in objects {
        let path = path.as_str();
        for (interface, properties) in interfaces {
            for (property, value) in properties {
                if let Some(event) = event_from_property(path, interface, property, value, config) {
                    events.insert(event_key(path, interface, property), event);
                }
            }
        }
    }

    events
}

fn event_key(path: &str, interface: &str, property: &str) -> String {
    format!("{path}\0{interface}\0{property}")
}

fn event_from_property(
    path: &str,
    interface: &str,
    property: &str,
    value: &OwnedValue,
    config: &Config,
) -> Option<HardwareEvent> {
    match (interface, property) {
        (PLATFORM_INTERFACE, "PlatformProfile") => {
            let raw = u32::try_from(value).ok()?;
            let profile = PowerProfile::from_wire(raw).or_else(|| {
                debug!(value = raw, "unknown asusd PlatformProfile value");
                None
            })?;
            Some(HardwareEvent::PowerProfile(profile))
        }
        (AURA_INTERFACE, "LedMode") if path.starts_with("/xyz/ljones/aura") => {
            let raw = u32::try_from(value).ok()?;
            Some(HardwareEvent::AuraMode(AuraMode::from_wire(raw)))
        }
        (SLASH_INTERFACE, "Enabled")
            if path.starts_with("/xyz/ljones/aura") || path.starts_with("/xyz/ljones/slash") =>
        {
            Some(HardwareEvent::SlashEnabled(bool::try_from(value).ok()?))
        }
        (ANIME_INTERFACE, "EnableDisplay") if path.starts_with("/xyz/ljones/anime") => {
            Some(HardwareEvent::AnimeEnabled(bool::try_from(value).ok()?))
        }
        (ARMOURY_INTERFACE, "CurrentValue") if path.starts_with("/xyz/ljones/asus_armoury/") => {
            let name = path.rsplit('/').next()?;
            if !config.wants_armoury_attribute(name) {
                return None;
            }
            let value = i32::try_from(value).ok()?;
            Some(HardwareEvent::ArmouryToggle {
                name: name.to_string(),
                label: armoury_label(name),
                enabled: value != 0,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned<T: Into<OwnedValue>>(value: T) -> OwnedValue {
        value.into()
    }

    #[test]
    fn extracts_platform_profile() {
        let config = Config::default();
        let event = event_from_property(
            "/xyz/ljones",
            PLATFORM_INTERFACE,
            "PlatformProfile",
            &owned(1_u32),
            &config,
        );
        assert_eq!(
            event,
            Some(HardwareEvent::PowerProfile(PowerProfile::Performance))
        );
    }

    #[test]
    fn ignores_unknown_platform_profile() {
        let config = Config::default();
        assert_eq!(
            event_from_property(
                "/xyz/ljones",
                PLATFORM_INTERFACE,
                "PlatformProfile",
                &owned(99_u32),
                &config,
            ),
            None
        );
    }

    #[test]
    fn extracts_aura_slash_and_anime_from_live_paths() {
        let config = Config::default();
        assert_eq!(
            event_from_property(
                "/xyz/ljones/aura/19b6_2_1",
                AURA_INTERFACE,
                "LedMode",
                &owned(3_u32),
                &config,
            ),
            Some(HardwareEvent::AuraMode(AuraMode::Rainbow))
        );
        assert_eq!(
            event_from_property(
                "/xyz/ljones/aura/19b6_2_1",
                SLASH_INTERFACE,
                "Enabled",
                &owned(false),
                &config,
            ),
            Some(HardwareEvent::SlashEnabled(false))
        );
        assert_eq!(
            event_from_property(
                "/xyz/ljones/anime/0",
                ANIME_INTERFACE,
                "EnableDisplay",
                &owned(true),
                &config,
            ),
            Some(HardwareEvent::AnimeEnabled(true))
        );
    }

    #[test]
    fn armoury_only_reports_configured_toggles() {
        let config = Config::default();
        assert_eq!(
            event_from_property(
                "/xyz/ljones/asus_armoury/panel_overdrive",
                ARMOURY_INTERFACE,
                "CurrentValue",
                &owned(1_i32),
                &config,
            ),
            Some(HardwareEvent::ArmouryToggle {
                name: "panel_overdrive".into(),
                label: "Panel Overdrive".into(),
                enabled: true,
            })
        );
        assert_eq!(
            event_from_property(
                "/xyz/ljones/asus_armoury/ppt_pl1_spl",
                ARMOURY_INTERFACE,
                "CurrentValue",
                &owned(120_i32),
                &config,
            ),
            None
        );
    }
}
