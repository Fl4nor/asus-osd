use std::time::Duration;

use tokio::process::Command;

use super::{OsdError, OsdPayload};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

pub fn substitute_arguments(template: &[String], payload: &OsdPayload) -> Vec<String> {
    let progress = payload
        .progress
        .map(|value| value.to_string())
        .unwrap_or_default();

    template
        .iter()
        .map(|argument| {
            argument
                .replace("{title}", &payload.title)
                .replace("{message}", &payload.message)
                .replace("{icon}", &payload.icon)
                .replace("{progress}", &progress)
        })
        .collect()
}

pub async fn present(template: &[String], payload: &OsdPayload) -> Result<(), OsdError> {
    let arguments = substitute_arguments(template, payload);
    let Some((program, args)) = arguments.split_first() else {
        return Err(OsdError::BackendUnavailable("osd.command is empty".into()));
    };

    let output = tokio::time::timeout(
        COMMAND_TIMEOUT,
        Command::new(program).kill_on_drop(true).args(args).output(),
    )
    .await
    .map_err(|_| OsdError::Command {
        program: program.clone(),
        message: "command timed out".into(),
    })?
    .map_err(OsdError::Io)?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(OsdError::Command {
        program: program.clone(),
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
    fn placeholders_are_substituted_per_argument() {
        let payload = OsdPayload {
            icon: "keyboard".into(),
            omarchy_icon: "keyboard".into(),
            title: "Keyboard Backlight".into(),
            message: "67%".into(),
            progress: Some(67),
            duration_ms: 1200,
        };
        let template = vec![
            "notify-send".into(),
            "{title}".into(),
            "{message} ({progress}%)".into(),
            "--icon={icon}".into(),
        ];
        assert_eq!(
            substitute_arguments(&template, &payload),
            [
                "notify-send",
                "Keyboard Backlight",
                "67% (67%)",
                "--icon=keyboard"
            ]
        );
    }

    #[test]
    fn no_progress_becomes_empty_string() {
        let payload = OsdPayload {
            icon: "keyboard".into(),
            omarchy_icon: "keyboard".into(),
            title: "Profile".into(),
            message: "Balanced".into(),
            progress: None,
            duration_ms: 1200,
        };
        assert_eq!(
            substitute_arguments(&["cmd".into(), "{progress}".into()], &payload),
            ["cmd", ""]
        );
    }
}
