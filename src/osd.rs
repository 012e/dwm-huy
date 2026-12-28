//! Non-blocking OSD actions executed via `conf ... --json` with progress-bar notifications.

use std::process::Command;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread;

use crate::types::OsdAction;
use crate::util;

/// Command execution abstraction for deterministic unit testing of OSD actions.
pub trait OsdRunner {
    fn run_output(&mut self, argv: &[String]) -> Option<String>;
    fn spawn_notify(&mut self, argv: &[String]);
}

/// Production OSD runner executing `conf` synchronously and spawning notifications detached.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemOsdRunner;

impl OsdRunner for SystemOsdRunner {
    fn run_output(&mut self, argv: &[String]) -> Option<String> {
        let (prog, args) = argv.split_first()?;
        match Command::new(prog).args(args).output() {
            Ok(out) if out.status.success() => {
                Some(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                eprintln!(
                    "dwm: '{}' exited with {}: {}",
                    argv.join(" "),
                    out.status,
                    err.trim()
                );
                None
            }
            Err(err) => {
                eprintln!("dwm: execvp '{prog}' failed: {err}");
                None
            }
        }
    }

    fn spawn_notify(&mut self, argv: &[String]) {
        util::spawn_detached(argv);
    }
}

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn find_json_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let mut rest = json;
    while let Some(pos) = rest.find(&needle) {
        let after_key = &rest[pos + needle.len()..];
        let trimmed = after_key.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            return Some(after_colon.trim_start());
        }
        rest = after_key;
    }
    None
}

fn is_json_delim(ch: char) -> bool {
    ch.is_ascii_whitespace() || matches!(ch, ',' | '}' | ']')
}

/// Parse an unsigned integer field from a `conf --json` output payload.
pub fn parse_json_u32(json: &str, key: &str) -> Option<u32> {
    let val = find_json_field(json, key)?;
    let digits_end = val
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(val.len());
    if digits_end == 0 {
        return None;
    }
    if let Some(next) = val[digits_end..].chars().next()
        && !is_json_delim(next)
    {
        return None;
    }
    val[..digits_end].parse().ok()
}

/// Parse a boolean field from a `conf --json` output payload.
pub fn parse_json_bool(json: &str, key: &str) -> Option<bool> {
    let val = find_json_field(json, key)?;
    if let Some(rest) = val.strip_prefix("true")
        && rest.chars().next().is_none_or(is_json_delim)
    {
        return Some(true);
    }
    if let Some(rest) = val.strip_prefix("false")
        && rest.chars().next().is_none_or(is_json_delim)
    {
        return Some(false);
    }
    None
}

/// Build the `dunstify` progress-bar command for volume/mute notifications.
pub fn build_volume_notify_cmd(volume: u32, muted: bool) -> Vec<String> {
    let mut cmd = vec![
        "dunstify".to_string(),
        "-a".to_string(),
        "progress_bar".to_string(),
        "-t".to_string(),
        "1000".to_string(),
        "-h".to_string(),
        "string:x-dunst-stack-tag:volume".to_string(),
        "-h".to_string(),
        format!("int:value:{volume}"),
        "Volume".to_string(),
    ];
    if muted {
        cmd.push("--hints=string:hlcolor:#cc241d".to_string());
    }
    cmd
}

/// Build the `notify-send` progress-bar command for brightness notifications.
pub fn build_brightness_notify_cmd(percent: u32) -> Vec<String> {
    vec![
        "notify-send".to_string(),
        "-a".to_string(),
        "progress_bar".to_string(),
        "-t".to_string(),
        "1000".to_string(),
        "-h".to_string(),
        "string:x-dunst-stack-tag:brightness".to_string(),
        "-h".to_string(),
        format!("int:value:{percent}"),
        "Brightness".to_string(),
    ]
}

/// Merge two consecutive same-direction delta [`OsdAction`]s queued during rapid key repeats.
pub const fn coalesce_osd(cur: OsdAction, next: OsdAction) -> Option<OsdAction> {
    match (cur, next) {
        (OsdAction::VolumeUp(a), OsdAction::VolumeUp(b)) => {
            let sum = a.saturating_add(b);
            Some(OsdAction::VolumeUp(if sum > 150 { 150 } else { sum }))
        }
        (OsdAction::VolumeDown(a), OsdAction::VolumeDown(b)) => {
            let sum = a.saturating_add(b);
            Some(OsdAction::VolumeDown(if sum > 150 { 150 } else { sum }))
        }
        (OsdAction::BrightnessUp(a), OsdAction::BrightnessUp(b)) => {
            let sum = a.saturating_add(b);
            Some(OsdAction::BrightnessUp(if sum > 100 { 100 } else { sum }))
        }
        (OsdAction::BrightnessDown(a), OsdAction::BrightnessDown(b)) => {
            let sum = a.saturating_add(b);
            Some(OsdAction::BrightnessDown(if sum > 100 { 100 } else { sum }))
        }
        _ => None,
    }
}

/// Execute an [`OsdAction`] via `conf ... --json` and emit its OSD notification.
pub fn execute_osd<R: OsdRunner>(runner: &mut R, action: OsdAction) {
    match action {
        OsdAction::VolumeUp(step) | OsdAction::VolumeDown(step) => {
            let dir = if matches!(action, OsdAction::VolumeUp(_)) {
                "up"
            } else {
                "down"
            };
            let step_str = step.to_string();
            let Some(vol_out) =
                runner.run_output(&svec(&["conf", "audio", "volume", dir, &step_str, "--json"]))
            else {
                return;
            };
            let Some(volume) = parse_json_u32(&vol_out, "volume") else {
                return;
            };
            let muted = runner
                .run_output(&svec(&["conf", "audio", "mute", "get", "--json"]))
                .and_then(|s| parse_json_bool(&s, "muted"))
                .unwrap_or(false);
            runner.spawn_notify(&build_volume_notify_cmd(volume, muted));
        }
        OsdAction::VolumeMuteToggle => {
            let Some(mute_out) =
                runner.run_output(&svec(&["conf", "audio", "mute", "toggle", "--json"]))
            else {
                return;
            };
            let Some(muted) = parse_json_bool(&mute_out, "muted") else {
                return;
            };
            let volume = runner
                .run_output(&svec(&["conf", "audio", "volume", "get", "--json"]))
                .and_then(|s| parse_json_u32(&s, "volume"))
                .unwrap_or(0);
            runner.spawn_notify(&build_volume_notify_cmd(volume, muted));
        }
        OsdAction::BrightnessUp(step) | OsdAction::BrightnessDown(step) => {
            let dir = if matches!(action, OsdAction::BrightnessUp(_)) {
                "up"
            } else {
                "down"
            };
            let step_str = step.to_string();
            let Some(bright_out) = runner.run_output(&svec(&[
                "conf",
                "display",
                "brightness",
                dir,
                &step_str,
                "--json",
            ])) else {
                return;
            };
            let Some(percent) = parse_json_u32(&bright_out, "percent") else {
                return;
            };
            runner.spawn_notify(&build_brightness_notify_cmd(percent.min(100)));
        }
    }
}

/// Queue an [`OsdAction`] onto the serialized background OSD worker thread.
pub fn trigger(action: OsdAction) {
    static TX: OnceLock<Sender<OsdAction>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<OsdAction>();
        let _ = thread::Builder::new()
            .name("dwm-osd".to_string())
            .spawn(move || {
                let mut runner = SystemOsdRunner;
                let mut pending: Option<OsdAction> = None;
                loop {
                    let mut cur = match pending.take() {
                        Some(act) => act,
                        None => match rx.recv() {
                            Ok(act) => act,
                            Err(_) => break,
                        },
                    };
                    while let Ok(next) = rx.try_recv() {
                        if let Some(merged) = coalesce_osd(cur, next) {
                            cur = merged;
                        } else {
                            pending = Some(next);
                            break;
                        }
                    }
                    execute_osd(&mut runner, cur);
                }
            });
        tx
    });
    let _ = tx.send(action);
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct MockOsdRunner {
        outputs: VecDeque<Option<String>>,
        ran: Vec<Vec<String>>,
        notified: Vec<Vec<String>>,
    }

    impl MockOsdRunner {
        fn with_outputs(outputs: Vec<Option<&str>>) -> Self {
            Self {
                outputs: outputs
                    .into_iter()
                    .map(|o| o.map(str::to_string))
                    .collect(),
                ran: Vec::new(),
                notified: Vec::new(),
            }
        }
    }

    impl OsdRunner for MockOsdRunner {
        fn run_output(&mut self, argv: &[String]) -> Option<String> {
            self.ran.push(argv.to_vec());
            self.outputs.pop_front().flatten()
        }

        fn spawn_notify(&mut self, argv: &[String]) {
            self.notified.push(argv.to_vec());
        }
    }

    #[test]
    fn json_field_parsers_handle_conf_payloads_and_edge_cases() {
        assert_eq!(parse_json_u32(r#"{"volume": 45}"#, "volume"), Some(45));
        assert_eq!(
            parse_json_u32(
                r#"{"backend": "logind", "device": "intel_backlight", "percent": 90, "raw": 19200, "max": 21333}"#,
                "percent"
            ),
            Some(90)
        );
        assert_eq!(parse_json_bool(r#"{"muted": true}"#, "muted"), Some(true));
        assert_eq!(parse_json_bool(r#"{"muted": false}"#, "muted"), Some(false));

        // String value containing a key-like substring must not false-match.
        assert_eq!(
            parse_json_u32(r#"{"device": "\"percent\" 12", "percent": 80}"#, "percent"),
            Some(80)
        );
        assert_eq!(parse_json_u32(r#"{"volume": 12abc}"#, "volume"), None);
        assert_eq!(parse_json_u32(r#"{"volume": -5}"#, "volume"), None);
        assert_eq!(parse_json_bool(r#"{"muted": trueish}"#, "muted"), None);
        assert_eq!(parse_json_u32("{}", "volume"), None);
    }

    #[test]
    fn coalesce_osd_merges_same_direction_and_clamps() {
        assert_eq!(
            coalesce_osd(OsdAction::VolumeUp(5), OsdAction::VolumeUp(5)),
            Some(OsdAction::VolumeUp(10))
        );
        assert_eq!(
            coalesce_osd(OsdAction::VolumeUp(100), OsdAction::VolumeUp(80)),
            Some(OsdAction::VolumeUp(150))
        );
        assert_eq!(
            coalesce_osd(OsdAction::VolumeDown(5), OsdAction::VolumeDown(10)),
            Some(OsdAction::VolumeDown(15))
        );
        assert_eq!(
            coalesce_osd(OsdAction::BrightnessUp(60), OsdAction::BrightnessUp(60)),
            Some(OsdAction::BrightnessUp(100))
        );
        assert_eq!(
            coalesce_osd(OsdAction::BrightnessDown(10), OsdAction::BrightnessDown(20)),
            Some(OsdAction::BrightnessDown(30))
        );

        assert_eq!(
            coalesce_osd(OsdAction::VolumeUp(5), OsdAction::VolumeDown(5)),
            None
        );
        assert_eq!(
            coalesce_osd(OsdAction::VolumeUp(5), OsdAction::VolumeMuteToggle),
            None
        );
        assert_eq!(
            coalesce_osd(OsdAction::BrightnessUp(10), OsdAction::VolumeUp(5)),
            None
        );
    }

    #[test]
    fn execute_osd_volume_up_unmuted_and_down_muted() {
        let mut runner = MockOsdRunner::with_outputs(vec![
            Some(r#"{"volume": 55}"#),
            Some(r#"{"muted": false}"#),
        ]);
        execute_osd(&mut runner, OsdAction::VolumeUp(5));
        assert_eq!(
            runner.ran,
            vec![
                svec(&["conf", "audio", "volume", "up", "5", "--json"]),
                svec(&["conf", "audio", "mute", "get", "--json"]),
            ]
        );
        assert_eq!(runner.notified, vec![build_volume_notify_cmd(55, false)]);
        assert!(!runner.notified[0].iter().any(|a| a.contains("hlcolor")));

        let mut muted_runner = MockOsdRunner::with_outputs(vec![
            Some(r#"{"volume": 35}"#),
            Some(r#"{"muted": true}"#),
        ]);
        execute_osd(&mut muted_runner, OsdAction::VolumeDown(5));
        assert_eq!(
            muted_runner.ran,
            vec![
                svec(&["conf", "audio", "volume", "down", "5", "--json"]),
                svec(&["conf", "audio", "mute", "get", "--json"]),
            ]
        );
        assert_eq!(
            muted_runner.notified,
            vec![build_volume_notify_cmd(35, true)]
        );
        assert!(
            muted_runner.notified[0]
                .iter()
                .any(|a| a == "--hints=string:hlcolor:#cc241d")
        );
    }

    #[test]
    fn execute_osd_mute_toggle_and_brightness() {
        let mut toggle_on = MockOsdRunner::with_outputs(vec![
            Some(r#"{"muted": true}"#),
            Some(r#"{"volume": 40}"#),
        ]);
        execute_osd(&mut toggle_on, OsdAction::VolumeMuteToggle);
        assert_eq!(
            toggle_on.ran,
            vec![
                svec(&["conf", "audio", "mute", "toggle", "--json"]),
                svec(&["conf", "audio", "volume", "get", "--json"]),
            ]
        );
        assert_eq!(toggle_on.notified, vec![build_volume_notify_cmd(40, true)]);

        let mut toggle_off = MockOsdRunner::with_outputs(vec![
            Some(r#"{"muted": false}"#),
            Some(r#"{"volume": 40}"#),
        ]);
        execute_osd(&mut toggle_off, OsdAction::VolumeMuteToggle);
        assert_eq!(
            toggle_off.notified,
            vec![build_volume_notify_cmd(40, false)]
        );

        let mut bright = MockOsdRunner::with_outputs(vec![Some(
            r#"{"backend": "logind", "device": "intel_backlight", "percent": 90, "raw": 19200, "max": 21333}"#,
        )]);
        execute_osd(&mut bright, OsdAction::BrightnessDown(10));
        assert_eq!(
            bright.ran,
            vec![svec(&[
                "conf",
                "display",
                "brightness",
                "down",
                "10",
                "--json"
            ])]
        );
        assert_eq!(bright.notified, vec![build_brightness_notify_cmd(90)]);

        let mut bright_up = MockOsdRunner::with_outputs(vec![Some(r#"{"percent": 100}"#)]);
        execute_osd(&mut bright_up, OsdAction::BrightnessUp(10));
        assert_eq!(
            bright_up.ran,
            vec![svec(&[
                "conf",
                "display",
                "brightness",
                "up",
                "10",
                "--json"
            ])]
        );
        assert_eq!(bright_up.notified, vec![build_brightness_notify_cmd(100)]);
    }

    #[test]
    fn execute_osd_skips_notification_when_primary_command_fails() {
        let mut runner = MockOsdRunner::with_outputs(vec![None]);
        execute_osd(&mut runner, OsdAction::VolumeUp(5));
        assert_eq!(runner.ran.len(), 1);
        assert!(runner.notified.is_empty());

        let mut bright_err = MockOsdRunner::with_outputs(vec![Some("invalid json")]);
        execute_osd(&mut bright_err, OsdAction::BrightnessUp(10));
        assert!(bright_err.notified.is_empty());
    }
}
