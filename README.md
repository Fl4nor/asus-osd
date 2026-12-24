# asus-osd

On-screen feedback for ASUS laptop hardware keys on Linux. Runs in your user session and picks Omarchy, SwayOSD, or desktop notifications automatically. Hardware support depends on the interfaces your laptop and kernel expose.

![Animated key presses followed by Omarchy feedback for keyboard brightness, Aura lighting, power profiles, airplane mode, camera privacy, Fn Lock, and touchpad.](docs/asus-osd-demo.gif)

The key presses are illustrated. The OSDs were captured in Omarchy on a ROG Strix G16. Scenes labeled CLI preview show feedback on demand. Key assignments vary by model.

## Install

On Arch or Omarchy x86_64, download the package from [Releases](https://github.com/Fl4nor/asus-osd/releases/latest) and install it with `sudo pacman -U asus-osd-0.1.0-1-x86_64.pkg.tar.zst`. The package includes the user service.

To build from source with Rust 1.85+, run these commands from a release checkout.

```sh
cargo install --locked --path .
asus-osd diagnose
asus-osd test kbd
asus-osd daemon
```

On Omarchy, launch the daemon from your graphical session so it inherits `OMARCHY_PATH`. On other Hyprland or Sway setups, run SwayOSD or a notification daemon such as mako, dunst, or swaync.

For a Cargo install, install the systemd user unit and point it at the Cargo-installed binary. If you installed the Arch package, run only the final command.

```sh
install -Dm644 contrib/asus-osd.service ~/.config/systemd/user/asus-osd.service
sed -i 's|^ExecStart=.*|ExecStart=%h/.cargo/bin/asus-osd daemon|' ~/.config/systemd/user/asus-osd.service
systemctl --user daemon-reload
systemctl --user enable --now asus-osd.service
```

## Hardware

| Feedback | Interface |
| --- | --- |
| Power profiles | asusd or PowerProfiles |
| Keyboard backlight | UPower or ASUS sysfs LED |
| Aura, Slash, AniMe Matrix, Armoury toggles | asusd |
| Airplane mode and optional radio status | rfkill |
| Camera, Fn Lock, touchpad | ASUS LED or dedicated WMI hotkeys, depending on model |

The ROG Strix G16 G614FP exposes asusd, UPower keyboard backlight, rfkill, and dedicated WMI hotkeys. Report other models with the output of `asus-osd diagnose` and the relevant lines from `asus-osd watch` while pressing the key.

The daemon leaves volume, display brightness, and media keys to the desktop. It also defers keyboard-backlight feedback to KDE or GNOME and ignores external UPower brightness changes by default.

Most sources work as your regular user. To enable dedicated WMI hotkeys on systems where they are unreadable, optionally install [the udev rule](contrib/69-asus-osd-wmi.rules) under `/etc/udev/rules.d/` and reboot. The daemon opens only the separately named `Asus WMI hotkeys` input device.

## Configuration

Settings are optional. Place overrides in `~/.config/asus-osd/config.toml`, or point `ASUS_OSD_CONFIG` at another file.

```toml
[osd]
backend = "auto" # omarchy, swayosd, notify, or command
duration_ms = 1200

[events]
touchpad = "auto" # always or never
wireless_radio = false
armoury_toggles = ["panel_overdrive", "screen_auto_brightness"]

[keyboard_backlight]
source = "internal" # any
defer_to_desktop = true
```

For a custom backend, set `backend = "command"` and supply an argv array such as `command = ["notify-send", "{title}", "{message}"]`. Available placeholders are `{title}`, `{message}`, `{icon}`, and `{progress}`.

For key bindings, use `asus-osd show --icon keyboard --progress 67` or `asus-osd show --icon touchpad --message "Touchpad toggled"`.
