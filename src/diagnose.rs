use std::path::Path;

use asus_osd::{
    config::Config,
    osd::{backend_environment, select_backend},
    sources::{asusd, dbus::service_exists, sysfs_leds, upower},
};
use zbus::Connection;

pub async fn run(config: &Config) {
    println!("# asus-osd diagnostic report\n");
    for (label, file) in [
        ("Product", "/sys/class/dmi/id/product_name"),
        ("Board", "/sys/class/dmi/id/board_name"),
        ("Kernel", "/proc/sys/kernel/osrelease"),
    ] {
        println!("- {label}: {}", read(file));
    }
    println!(
        "- OSD backend: {:?}",
        select_backend(config.osd.backend, &backend_environment())
    );
    println!(
        "- /dev/rfkill readable: {}",
        std::fs::File::open("/dev/rfkill").is_ok()
    );
    if let Ok(entries) = std::fs::read_dir("/sys/class/rfkill") {
        for entry in entries.flatten() {
            let path = entry.path();
            println!(
                "  - {} ({}) soft={} hard={}",
                read(path.join("name")),
                read(path.join("type")),
                read(path.join("soft")),
                read(path.join("hard"))
            );
        }
    }
    for (path, _) in sysfs_leds::devices() {
        println!("- LED hardware events: `{}`", path.display());
    }
    #[cfg(feature = "evdev")]
    {
        let paths = asus_osd::sources::wmi_evdev::devices();
        if paths.is_empty() {
            println!("- Asus WMI hotkeys: absent");
        }
        for path in paths {
            println!(
                "- Asus WMI hotkeys: `{}`, readable: {}",
                path.display(),
                asus_osd::sources::wmi_evdev::open(&path).is_ok()
            );
        }
    }
    #[cfg(not(feature = "evdev"))]
    println!("- Asus WMI hotkeys: support disabled at build time");

    if let Ok(system) = Connection::system().await {
        if service_exists(&system, asusd::SERVICE).await == Ok(true) {
            if let Ok(platform) = zbus::Proxy::new(
                &system,
                asusd::SERVICE,
                "/xyz/ljones",
                "xyz.ljones.Platform",
            )
            .await
            {
                println!(
                    "- asusd: {}",
                    platform
                        .get_property::<String>("Version")
                        .await
                        .unwrap_or_else(|_| "version unavailable".into())
                );
            }
            if let Ok((objects, _)) = asusd::fetch_baseline(&system).await {
                let mut objects: Vec<_> = objects.into_iter().collect();
                objects.sort_by(|(left, _), (right, _)| left.as_str().cmp(right.as_str()));
                for (path, interfaces) in objects {
                    let mut interfaces: Vec<_> = interfaces.keys().map(String::as_str).collect();
                    interfaces.sort_unstable();
                    if !interfaces.is_empty() {
                        println!("  - `{path}` ({})", interfaces.join(", "));
                    }
                }
            }
        } else {
            println!("- asusd: unavailable");
        }
        match upower::enumerate_kbd_backlights(&system).await {
            Ok(paths) if !paths.is_empty() => {
                for path in paths {
                    println!("- UPower keyboard backlight: `{path}`");
                }
            }
            _ => println!("- UPower keyboard backlight: unavailable"),
        }
        for (service, path) in [
            (
                "org.freedesktop.UPower.PowerProfiles",
                "/org/freedesktop/UPower/PowerProfiles",
            ),
            ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
        ] {
            if service_exists(&system, service).await == Ok(true) {
                if let Ok(proxy) = zbus::Proxy::new(&system, service, path, service).await {
                    println!(
                        "- {service}: {}",
                        proxy
                            .get_property::<String>("ActiveProfile")
                            .await
                            .unwrap_or_else(|_| "profile unavailable".into())
                    );
                }
            }
        }
    } else {
        println!("- System D-Bus: unavailable");
    }
    if let Ok(session) = Connection::session().await {
        for name in [
            "org.freedesktop.Notifications",
            "org.kde.Solid.PowerManagement",
            "org.gnome.SettingsDaemon.MediaKeys",
        ] {
            println!(
                "- {name}: {}",
                if service_exists(&session, name).await == Ok(true) {
                    "active"
                } else {
                    "inactive"
                }
            );
        }
    } else {
        println!("- Session D-Bus: unavailable");
    }
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path)
        .map(|value| value.trim().to_owned())
        .unwrap_or_else(|_| "unavailable".into())
}
