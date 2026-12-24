use std::collections::HashMap;

use zbus::Connection;
use zbus::zvariant::Value;

use super::{OsdError, OsdPayload};

const DESTINATION: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

#[derive(Default)]
pub struct NotifyBackend {
    connection: Option<Connection>,
    last: Option<(String, u32)>,
}

impl NotifyBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn present(&mut self, payload: &OsdPayload) -> Result<(), OsdError> {
        if self.connection.is_none() {
            self.connection = Some(Connection::session().await?);
        }
        let connection = self
            .connection
            .as_ref()
            .expect("session connection initialized");

        let owner = match connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(DESTINATION,),
            )
            .await
        {
            Ok(reply) => Some(reply.body().deserialize::<String>()?),
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
            {
                None
            }
            Err(error) => {
                self.connection = None;
                self.last = None;
                return Err(error.into());
            }
        };

        let replaces_id = match &self.last {
            Some((last_owner, id)) if Some(last_owner) == owner.as_ref() => *id,
            _ => 0,
        };

        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("transient", Value::Bool(true));
        if let Some(progress) = payload.progress {
            hints.insert("value", Value::I32(i32::from(progress)));
        }

        let actions: Vec<&str> = Vec::new();
        let timeout_ms = payload.duration_ms.min(i32::MAX as u64) as i32;
        let args = (
            "asus-osd",
            replaces_id,
            payload.icon.as_str(),
            payload.title.as_str(),
            payload.message.as_str(),
            actions,
            hints,
            timeout_ms,
        );

        let reply = connection
            .call_method(
                Some(owner.as_deref().unwrap_or(DESTINATION)),
                PATH,
                Some(INTERFACE),
                "Notify",
                &args,
            )
            .await?;
        let notification_id: u32 = reply.body().deserialize()?;
        self.last = reply
            .header()
            .sender()
            .map(|sender| (sender.to_string(), notification_id));
        Ok(())
    }

    pub fn last_notification(&self) -> Option<(&str, u32)> {
        self.last.as_ref().map(|(owner, id)| (owner.as_str(), *id))
    }
}
