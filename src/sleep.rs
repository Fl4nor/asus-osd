use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use tracing::{debug, warn};
use zbus::Connection;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SleepState {
    pub sleeping: bool,
    pub generation: u64,
}

#[derive(Clone, Debug)]
pub struct SleepMonitor {
    receiver: watch::Receiver<SleepState>,
}

impl SleepMonitor {
    pub fn subscribe(&self) -> SleepSubscription {
        SleepSubscription {
            receiver: self.receiver.clone(),
        }
    }

    pub fn current(&self) -> SleepState {
        *self.receiver.borrow()
    }
}

#[derive(Clone, Debug)]
pub struct SleepSubscription {
    receiver: watch::Receiver<SleepState>,
}

impl SleepSubscription {
    pub fn current(&self) -> SleepState {
        *self.receiver.borrow()
    }

    pub async fn changed(&mut self) -> Result<SleepState, watch::error::RecvError> {
        self.receiver.changed().await?;
        Ok(*self.receiver.borrow_and_update())
    }

    pub async fn wait_until_awake(&mut self) -> Result<(), watch::error::RecvError> {
        loop {
            let state = self.changed().await?;
            if !state.sleeping {
                return Ok(());
            }
        }
    }
}

pub fn spawn_monitor() -> SleepMonitor {
    let initial = SleepState::default();
    let (sender, receiver) = watch::channel(initial);
    tokio::spawn(async move {
        loop {
            match run_monitor(sender.clone()).await {
                Ok(()) => {
                    warn!("login1 PrepareForSleep stream ended; reconnecting");
                }
                Err(error) => {
                    debug!(%error, "login1 PrepareForSleep unavailable; retrying");
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    SleepMonitor { receiver }
}

async fn run_monitor(
    sender: watch::Sender<SleepState>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let connection = Connection::system().await?;
    let proxy = zbus::Proxy::new(
        &connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let mut stream = proxy.receive_signal("PrepareForSleep").await?;

    while let Some(message) = stream.next().await {
        let sleeping: bool = message.body().deserialize()?;
        sender.send_modify(|state| {
            state.sleeping = sleeping;
            state.generation += 1;
        });
    }

    Ok(())
}
