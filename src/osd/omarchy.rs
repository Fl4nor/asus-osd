use std::path::Path;
use std::time::Duration;

use serde_json::json;
use tokio::process::Command;

use super::{OsdError, OsdPayload};

const IPC_TIMEOUT: Duration = Duration::from_secs(3);

pub fn payload_json(payload: &OsdPayload) -> Result<String, serde_json::Error> {
    let value = if let Some(progress) = payload.progress {
        json!({
            "icon": payload.omarchy_icon,
            "message": "",
            "value": progress.to_string(),
            "max": "100",
            "progressText": format!("{progress}%"),
            "duration": payload.duration_ms.to_string(),
        })
    } else {
        json!({
            "icon": payload.omarchy_icon,
            "message": payload.overlay_text(),
            "duration": payload.duration_ms.to_string(),
        })
    };

    serde_json::to_string(&value)
}

pub async fn present(program: &Path, payload: &OsdPayload) -> Result<(), OsdError> {
    let json = payload_json(payload)?;
    let progress = payload.progress.map(|value| value.to_string());
    let message = payload.overlay_text();
    let duration = payload.duration_ms.to_string();
    let mut command = Command::new(program);
    command.kill_on_drop(true);
    if program
        .file_name()
        .is_some_and(|name| name == "omarchy-osd")
    {
        command.args(["--icon", &payload.omarchy_icon, "--duration", &duration]);
        if let Some(progress) = &progress {
            command.args(["--progress", progress]);
        } else {
            command.args(["--message", &message]);
        }
    } else {
        command.args(["osd", "show", &json]);
    }
    let output = tokio::time::timeout(IPC_TIMEOUT, command.output())
        .await
        .map_err(|_| OsdError::Command {
            program: program.display().to_string(),
            message: "IPC timed out".into(),
        })?
        .map_err(OsdError::Io)?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(OsdError::Command {
        program: program.display().to_string(),
        message: if stderr.is_empty() {
            format!("exited with {}", output.status)
        } else {
            stderr
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_payload_leaves_message_empty() {
        let payload = OsdPayload {
            icon: "keyboard".into(),
            omarchy_icon: "keyboard".into(),
            title: "Keyboard Backlight".into(),
            message: "67%".into(),
            progress: Some(67),
            duration_ms: 1200,
        };
        let value: serde_json::Value =
            serde_json::from_str(&payload_json(&payload).expect("serialize")).expect("json");
        assert_eq!(value["icon"], "keyboard");
        assert_eq!(value["message"], "");
        assert_eq!(value["value"], "67");
        assert_eq!(value["max"], "100");
        assert_eq!(value["progressText"], "67%");
        assert_eq!(value["duration"], "1200");
    }

    #[test]
    fn message_payload_escapes_special_characters() {
        let payload = OsdPayload {
            icon: "keyboard".into(),
            omarchy_icon: "keyboard".into(),
            title: "Profile".into(),
            message: "A \"quoted\" \\ message\nline".into(),
            progress: None,
            duration_ms: 900,
        };
        let encoded = payload_json(&payload).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&encoded).expect("json");
        assert_eq!(value["message"], "A \"quoted\" \\ message\nline");
        assert_eq!(value["duration"], "900");
    }

    #[test]
    fn message_payload_uses_glyph_or_named_icon_verbatim() {
        let payload = OsdPayload {
            icon: "airplane-mode-symbolic".into(),
            omarchy_icon: "\u{f001d}".into(),
            title: "Airplane Mode".into(),
            message: "On".into(),
            progress: None,
            duration_ms: 1200,
        };
        let encoded = payload_json(&payload).expect("serialize");
        assert!(encoded.contains('\u{f001d}'));
    }
}
