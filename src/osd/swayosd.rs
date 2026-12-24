use std::path::Path;
use std::time::Duration;

use tokio::process::Command;

use super::{OsdError, OsdPayload};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);

pub fn arguments(payload: &OsdPayload) -> Vec<String> {
    let mut args = vec!["--custom-icon".to_string(), payload.icon.clone()];

    if let Some(progress) = payload.progress {
        args.push("--custom-progress".into());
        args.push(format!("{:.2}", progress as f64 / 100.0));
        args.push("--custom-progress-text".into());
        args.push(format!("{progress}%"));
    } else {
        args.push("--custom-message".into());
        args.push(payload.overlay_text());
    }

    args
}

pub async fn present(program: &Path, payload: &OsdPayload) -> Result<(), OsdError> {
    let output = tokio::time::timeout(
        COMMAND_TIMEOUT,
        Command::new(program)
            .kill_on_drop(true)
            .args(arguments(payload))
            .output(),
    )
    .await
    .map_err(|_| OsdError::Command {
        program: program.display().to_string(),
        message: "command timed out".into(),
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
    fn message_arguments_use_custom_message() {
        let payload = OsdPayload {
            icon: "keyboard".into(),
            omarchy_icon: "keyboard".into(),
            title: "Profile".into(),
            message: "Performance".into(),
            progress: None,
            duration_ms: 1200,
        };
        assert_eq!(
            arguments(&payload),
            [
                "--custom-icon",
                "keyboard",
                "--custom-message",
                "Performance"
            ]
        );
    }

    #[test]
    fn progress_arguments_convert_percent_to_fraction() {
        let payload = OsdPayload {
            icon: "keyboard".into(),
            omarchy_icon: "keyboard".into(),
            title: "Keyboard Backlight".into(),
            message: "67%".into(),
            progress: Some(67),
            duration_ms: 1200,
        };
        let args = arguments(&payload);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--custom-progress", "0.67"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--custom-progress-text", "67%"])
        );
    }
}
