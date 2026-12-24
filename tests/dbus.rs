use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader as AsyncReader, Lines};
use tokio::process::ChildStdout;
use zbus::{Connection, interface, object_server::SignalEmitter};

struct Bus {
    process: Child,
    address: String,
}

impl Bus {
    fn new() -> Self {
        let mut process = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.is_empty());
        Self {
            process,
            address: address.trim().into(),
        }
    }

    async fn connect(&self) -> Connection {
        zbus::connection::Builder::address(self.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct UPower;
#[interface(name = "org.freedesktop.UPower")]
impl UPower {
    #[zbus(property)]
    fn daemon_version(&self) -> &str {
        "test"
    }
}

struct Backlight(i32);

#[interface(name = "org.freedesktop.UPower.KbdBacklight")]
impl Backlight {
    fn get_brightness(&self) -> i32 {
        self.0
    }
    fn get_max_brightness(&self) -> i32 {
        3
    }
}

struct Platform(u32);

#[interface(name = "xyz.ljones.Platform")]
impl Platform {
    #[zbus(property)]
    fn platform_profile(&self) -> u32 {
        self.0
    }
}

const AURA_PATH: &str = "/xyz/ljones/aura/test";
const ARMOURY_PATH: &str = "/xyz/ljones/asus_armoury/panel_overdrive";

struct Aura;
#[interface(name = "xyz.ljones.Aura")]
impl Aura {
    #[zbus(property)]
    fn led_mode(&self) -> u32 {
        0
    }
}

struct Slash;
#[interface(name = "xyz.ljones.Slash")]
impl Slash {
    #[zbus(property)]
    fn enabled(&self) -> bool {
        true
    }
}

struct Armoury;
#[interface(name = "xyz.ljones.AsusArmoury")]
impl Armoury {
    #[zbus(property)]
    fn current_value(&self) -> i32 {
        0
    }
}

struct Profiles;

#[interface(name = "org.freedesktop.UPower.PowerProfiles")]
impl Profiles {
    #[zbus(property)]
    fn active_profile(&self) -> &str {
        "balanced"
    }
}

const ROOT: &str = "/xyz/ljones";
const KBD: &str = "/org/freedesktop/UPower/KbdBacklight";
const PPD: &str = "org.freedesktop.UPower.PowerProfiles";
const PPD_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const LOGIN: &str = "/org/freedesktop/login1";

async fn profile_signal(
    connection: &Connection,
    path: &str,
    interface: &str,
    property: &str,
    value: zbus::zvariant::Value<'_>,
) {
    let emitter = SignalEmitter::new(connection, path).unwrap();
    emitter
        .emit(
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(
                interface,
                std::collections::HashMap::from([(property, value)]),
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap();
}

async fn event(
    lines: &mut Lines<AsyncReader<ChildStdout>>,
    source: &str,
    kind: &str,
) -> serde_json::Value {
    let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
        .await
        .expect("event timeout")
        .unwrap()
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["source"], source);
    assert_eq!(value["event"]["type"], kind);
    value["event"]["data"].clone()
}

async fn quiet(lines: &mut Lines<AsyncReader<ChildStdout>>) {
    assert!(
        tokio::time::timeout(Duration::from_millis(150), lines.next_line())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn watch_filters_sources_and_resets_baselines() {
    let bus = Bus::new();
    let asusd = bus.connect().await;
    asusd
        .object_server()
        .at("/", zbus::fdo::ObjectManager)
        .await
        .unwrap();
    asusd.object_server().at(ROOT, Platform(0)).await.unwrap();
    asusd.object_server().at(AURA_PATH, Aura).await.unwrap();
    asusd.object_server().at(AURA_PATH, Slash).await.unwrap();
    asusd
        .object_server()
        .at(ARMOURY_PATH, Armoury)
        .await
        .unwrap();
    asusd.request_name("xyz.ljones.Asusd").await.unwrap();
    let upower = bus.connect().await;
    upower
        .object_server()
        .at("/org/freedesktop/UPower", UPower)
        .await
        .unwrap();
    upower.object_server().at(KBD, Backlight(0)).await.unwrap();
    upower.request_name("org.freedesktop.UPower").await.unwrap();
    upower.object_server().at(PPD_PATH, Profiles).await.unwrap();
    upower.request_name(PPD).await.unwrap();
    let login = bus.connect().await;
    login.request_name("org.freedesktop.login1").await.unwrap();
    let login = SignalEmitter::new(&login, LOGIN).unwrap();

    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    std::fs::write(
        &config,
        "[sources]\nrfkill=false\nsysfs_leds=false\nwmi_evdev='disabled'",
    )
    .unwrap();
    let mut watch = tokio::process::Command::new(env!("CARGO_BIN_EXE_asus-osd"));
    let mut watch = watch
        .args(["watch"])
        .env("DBUS_SYSTEM_BUS_ADDRESS", &bus.address)
        .env("ASUS_OSD_CONFIG", config)
        .env("RUST_LOG", "asus_osd=debug")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = AsyncReader::new(watch.stdout.take().unwrap()).lines();
    let mut logs = AsyncReader::new(watch.stderr.take().unwrap()).lines();
    let wait_log = |mut logs: Lines<AsyncReader<tokio::process::ChildStderr>>,
                    needle: &'static str| async move {
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(line) = logs.next_line().await.unwrap() {
                if line.contains(needle) {
                    return;
                }
            }
            panic!("watch exited before {needle}");
        })
        .await
        .expect(needle);
        logs
    };
    let mut ready = [false; 3];
    tokio::time::timeout(Duration::from_secs(3), async {
        while !ready.iter().all(|value| *value) {
            let line = logs.next_line().await.unwrap().unwrap();
            ready[0] |= line.contains("asusd baseline loaded");
            ready[1] |= line.contains("UPower keyboard backlight baseline loaded");
            ready[2] |= line.contains("power profile baseline loaded");
        }
    })
    .await
    .expect("initial baselines");
    quiet(&mut output).await;

    profile_signal(&asusd, AURA_PATH, "xyz.ljones.Aura", "LedMode", 3u32.into()).await;
    assert_eq!(event(&mut output, "asusd", "aura_mode").await, "rainbow");
    profile_signal(
        &asusd,
        AURA_PATH,
        "xyz.ljones.Slash",
        "Enabled",
        false.into(),
    )
    .await;
    assert_eq!(event(&mut output, "asusd", "slash_enabled").await, false);
    profile_signal(
        &asusd,
        ARMOURY_PATH,
        "xyz.ljones.AsusArmoury",
        "CurrentValue",
        1i32.into(),
    )
    .await;
    assert_eq!(
        event(&mut output, "asusd", "armoury_toggle").await["enabled"],
        true
    );

    let kbd = SignalEmitter::new(&upower, KBD).unwrap();
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(1i32, "external"),
    )
    .await
    .unwrap();
    quiet(&mut output).await;
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(2i32, "internal"),
    )
    .await
    .unwrap();
    assert_eq!(
        event(&mut output, "upower", "keyboard_backlight").await["percent"],
        67
    );

    profile_signal(
        &asusd,
        ROOT,
        "xyz.ljones.Platform",
        "PlatformProfile",
        1u32.into(),
    )
    .await;
    assert_eq!(
        event(&mut output, "asusd", "power_profile").await,
        "performance"
    );
    profile_signal(
        &upower,
        PPD_PATH,
        PPD,
        "ActiveProfile",
        "performance".into(),
    )
    .await;
    quiet(&mut output).await;

    login
        .emit(
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            &(true,),
        )
        .await
        .unwrap();
    quiet(&mut output).await;
    profile_signal(
        &asusd,
        ROOT,
        "xyz.ljones.Platform",
        "PlatformProfile",
        2u32.into(),
    )
    .await;
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(3i32, "internal"),
    )
    .await
    .unwrap();
    quiet(&mut output).await;
    login
        .emit(
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            &(false,),
        )
        .await
        .unwrap();
    logs = wait_log(logs, "asusd baseline reloaded after wake").await;
    quiet(&mut output).await;

    asusd.release_name("xyz.ljones.Asusd").await.unwrap();
    logs = wait_log(logs, "asusd disappeared from the bus").await;
    profile_signal(
        &upower,
        PPD_PATH,
        PPD,
        "ActiveProfile",
        "power-saver".into(),
    )
    .await;
    assert_eq!(
        event(&mut output, "upower_power_profiles", "power_profile").await,
        "low_power"
    );

    let replacement = bus.connect().await;
    replacement
        .object_server()
        .at("/", zbus::fdo::ObjectManager)
        .await
        .unwrap();
    replacement
        .object_server()
        .at(ROOT, Platform(2))
        .await
        .unwrap();
    replacement.request_name("xyz.ljones.Asusd").await.unwrap();
    let _logs = wait_log(logs, "asusd baseline replaced after owner change").await;
    profile_signal(
        &replacement,
        ROOT,
        "xyz.ljones.Platform",
        "PlatformProfile",
        2u32.into(),
    )
    .await;
    quiet(&mut output).await;
    profile_signal(
        &replacement,
        ROOT,
        "xyz.ljones.Platform",
        "PlatformProfile",
        0u32.into(),
    )
    .await;
    assert_eq!(
        event(&mut output, "asusd", "power_profile").await,
        "balanced"
    );
}

struct Notifications(tokio::sync::mpsc::UnboundedSender<(u32, Option<i32>)>, u32);

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: &str,
        replaces_id: u32,
        _icon: &str,
        _summary: &str,
        _body: &str,
        _actions: Vec<String>,
        hints: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        assert_eq!(
            hints
                .get("transient")
                .and_then(|value| bool::try_from(value).ok()),
            Some(true)
        );
        self.0
            .send((
                replaces_id,
                hints
                    .get("value")
                    .and_then(|value| i32::try_from(value).ok()),
            ))
            .unwrap();
        self.1
    }
}

#[tokio::test]
async fn notify_reuses_id_only_for_same_owner_and_defers_to_desktop() {
    let bus = Bus::new();
    let upower = bus.connect().await;
    upower
        .object_server()
        .at("/org/freedesktop/UPower", UPower)
        .await
        .unwrap();
    upower.object_server().at(KBD, Backlight(0)).await.unwrap();
    upower.request_name("org.freedesktop.UPower").await.unwrap();
    let desktop = bus.connect().await;
    let desktop_name = "org.kde.Solid.PowerManagement";
    desktop.request_name(desktop_name).await.unwrap();
    let (sent, mut notifications) = tokio::sync::mpsc::unbounded_channel();
    let start_server = |connection: Connection, sent: tokio::sync::mpsc::UnboundedSender<_>, id| async move {
        connection
            .object_server()
            .at("/org/freedesktop/Notifications", Notifications(sent, id))
            .await
            .unwrap();
        connection
            .request_name("org.freedesktop.Notifications")
            .await
            .unwrap();
        connection
    };
    let first = start_server(bus.connect().await, sent.clone(), 42).await;
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    std::fs::write(&config, "[osd]\nbackend='notify'\n[sources]\nasusd=false\nrfkill=false\nsysfs_leds=false\nwmi_evdev='disabled'").unwrap();
    let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_asus-osd"))
        .args(["daemon"])
        .env("DBUS_SYSTEM_BUS_ADDRESS", &bus.address)
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("ASUS_OSD_CONFIG", config)
        .env("RUST_LOG", "asus_osd=info")
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut logs = AsyncReader::new(daemon.stderr.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(line) = logs.next_line().await.unwrap() {
            if line.contains("UPower keyboard backlight baseline loaded") {
                return;
            }
        }
        panic!("daemon exited during startup");
    })
    .await
    .expect("keyboard baseline");
    let kbd = SignalEmitter::new(&upower, KBD).unwrap();
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(1i32, "internal"),
    )
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(150), notifications.recv())
            .await
            .is_err()
    );
    desktop.release_name(desktop_name).await.unwrap();
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(2i32, "internal"),
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), notifications.recv())
            .await
            .unwrap(),
        Some((0, Some(67)))
    );
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(3i32, "internal"),
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), notifications.recv())
            .await
            .unwrap(),
        Some((42, Some(100)))
    );
    first
        .release_name("org.freedesktop.Notifications")
        .await
        .unwrap();
    let _second = start_server(bus.connect().await, sent, 72).await;
    kbd.emit(
        "org.freedesktop.UPower.KbdBacklight",
        "BrightnessChangedWithSource",
        &(0i32, "internal"),
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), notifications.recv())
            .await
            .unwrap(),
        Some((0, Some(0)))
    );
}
