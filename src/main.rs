mod diagnose;

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use asus_osd::{
    config::{self, Config},
    event::{AuraMode, HardwareEvent, PowerProfile},
    osd::OsdService,
    sleep, sources,
};
use clap::{Parser, Subcommand, ValueEnum};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Listen for hardware changes and show OSDs.
    Daemon,
    /// Print hardware events as JSON lines.
    Watch,
    /// Report hardware and desktop interfaces.
    Diagnose,
    /// Preview a hardware OSD.
    Test { event: Preview },
    /// Show a custom OSD from a key binding or script.
    Show {
        #[arg(long)]
        icon: String,
        #[arg(long, default_value = "")]
        message: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        progress: Option<u8>,
    },
}

#[derive(Clone, ValueEnum)]
enum Preview {
    Profile,
    Kbd,
    Aura,
    Airplane,
    Camera,
    Fnlock,
    Touchpad,
}

impl From<Preview> for HardwareEvent {
    fn from(value: Preview) -> Self {
        match value {
            Preview::Profile => Self::PowerProfile(PowerProfile::Performance),
            Preview::Kbd => Self::KeyboardBacklight {
                percent: 67,
                level: 2,
                max: 3,
            },
            Preview::Aura => Self::AuraMode(AuraMode::Rainbow),
            Preview::Airplane => Self::AirplaneMode(true),
            Preview::Camera => Self::CameraPrivacy { enabled: false },
            Preview::Fnlock => Self::FnLock { enabled: true },
            Preview::Touchpad => Self::Touchpad { enabled: true },
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let command = Cli::parse().command.unwrap_or(Action::Daemon);
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let config = config::load_default()?;
    match command {
        Action::Daemon => listen(config, false).await?,
        Action::Watch => listen(config, true).await?,
        Action::Diagnose => diagnose::run(&config).await,
        Action::Test { event } => {
            OsdService::from_config(config)
                .await
                .present_event_force(&event.into())
                .await?
        }
        Action::Show {
            icon,
            message,
            progress,
        } => {
            OsdService::from_config(config)
                .await
                .present_event_force(&HardwareEvent::Custom {
                    icon,
                    title: String::new(),
                    message,
                    progress,
                })
                .await?
        }
    }
    Ok(())
}

async fn listen(config: Config, watch: bool) -> Result<(), Box<dyn Error>> {
    let mut term = signal(SignalKind::terminate())?;
    let sleep = sleep::spawn_monitor();
    let mut sleep_changes = sleep.subscribe();
    let (sender, mut events) = mpsc::channel::<sources::SourceEvent>(64);
    let mut tasks = JoinSet::new();
    let asusd = Arc::new(AtomicBool::new(false));
    let upower_kbd = Arc::new(AtomicBool::new(false));
    if config.sources.asusd {
        tasks.spawn(sources::asusd::run(
            sender.clone(),
            config.clone(),
            sleep.clone(),
            asusd.clone(),
        ));
    }
    if config.sources.upower {
        tasks.spawn(sources::upower::run(
            sender.clone(),
            config.clone(),
            sleep.clone(),
            asusd,
            upower_kbd.clone(),
        ));
    }
    if config.sources.rfkill {
        tasks.spawn(sources::rfkill::run(sender.clone(), sleep.clone()));
    }
    if config.sources.sysfs_leds {
        tasks.spawn(sources::sysfs_leds::run(
            sender.clone(),
            sleep.clone(),
            upower_kbd,
        ));
    }
    #[cfg(feature = "evdev")]
    if config.sources.wmi_evdev != config::WmiEvdevMode::Disabled {
        tasks.spawn(sources::wmi_evdev::run(
            sender.clone(),
            sleep.clone(),
            config.clone(),
        ));
    }

    let consume = async {
        let mut osd = if watch {
            None
        } else {
            Some(OsdService::from_config(config).await)
        };
        let mut output = std::io::stdout().lock();
        loop {
            tokio::select! {
                biased;
                _ = sleep_changes.changed() => {
                    while events.try_recv().is_ok() {}
                    if let Some(osd) = &mut osd { osd.reset(); }
                }
                received = events.recv() => {
                    let Some(mut item) = received else { break; };
                    if sleep.current().sleeping { continue; }
                    if let Some(osd) = &mut osd {
                        while let Ok(next) = events.try_recv() {
                            if osd.accepts(&next.event) { item = next; }
                        }
                        if let Err(error) = osd.present_event(&item.event).await {
                            tracing::warn!(%error, source = item.source, "OSD failed");
                        }
                    } else {
                        use std::io::Write;
                        writeln!(output, "{}", serde_json::to_string(&item)?)?;
                    }
                }
            }
        }
        Ok::<(), Box<dyn Error>>(())
    };
    tokio::select! {
        result = consume => result?,
        _ = term.recv() => {},
        result = tokio::signal::ctrl_c() => result?,
    }
    drop(sender);
    Ok(())
}
