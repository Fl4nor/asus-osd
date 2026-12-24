use std::collections::HashMap;

use zbus::message::{Message, Type};
use zbus::zvariant::OwnedValue;
use zbus::{Connection, MatchRule, MessageStream};

#[derive(Debug, Default)]
pub struct PositionGuard<T> {
    last_reset: Option<T>,
}

impl<T: Ord> PositionGuard<T> {
    pub fn reset(&mut self, position: T) {
        self.last_reset = Some(position);
    }

    pub fn is_stale(&self, position: &T) -> bool {
        self.last_reset
            .as_ref()
            .is_some_and(|reset| position < reset)
    }
}

pub async fn properties_changed_stream(
    connection: &Connection,
    sender: &'static str,
    path_namespace: &'static str,
) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(sender)?
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .path_namespace(path_namespace)?
        .build();

    MessageStream::for_match_rule(rule, connection, Some(128)).await
}

pub async fn properties_changed_stream_for_path(
    connection: &Connection,
    sender: &'static str,
    path: &'static str,
) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(sender)?
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .path(path)?
        .build();

    MessageStream::for_match_rule(rule, connection, Some(64)).await
}

pub async fn name_owner_changed_stream(
    connection: &Connection,
    service: &str,
) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, service)?
        .build();

    MessageStream::for_match_rule(rule, connection, Some(64)).await
}

pub async fn service_exists(connection: &Connection, service: &str) -> zbus::Result<bool> {
    let body = (service,);
    match connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &body,
        )
        .await
    {
        Ok(_) => Ok(true),
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

pub fn message_path(message: &Message) -> String {
    message
        .header()
        .path()
        .map(|path| path.as_str().to_string())
        .unwrap_or_default()
}

pub type PropertiesChanged = (String, HashMap<String, OwnedValue>, Vec<String>);

pub fn decode_properties_changed(message: &Message) -> zbus::Result<PropertiesChanged> {
    message.body().deserialize::<PropertiesChanged>()
}

pub fn decode_name_owner_changed(message: &Message) -> zbus::Result<(String, String, String)> {
    message.body().deserialize::<(String, String, String)>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_guard_drops_only_older_messages() {
        let mut guard = PositionGuard::default();
        assert!(!guard.is_stale(&0_u64));
        guard.reset(10);
        assert!(guard.is_stale(&9));
        assert!(!guard.is_stale(&10));
        assert!(!guard.is_stale(&11));
    }
}
