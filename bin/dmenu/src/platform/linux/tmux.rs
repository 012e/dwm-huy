//! Tmux session spawning and dead-window pruning for `dmenu --run`.

use std::process::{Command, Stdio};

pub const TMUX_MAX_DEAD_WINDOWS: usize = 20;
const TMUX_WINDOW_NAME_MAX_CHARS: usize = 24;
const TMUX_DMENU_HOOK_SLOT: &str = "after-new-window[99]";
const TMUX_DMENU_WINDOW_TAG: &str = "@dmenu_run";

const TMUX_FORWARD_ENV: &[&str] = &[
    "DISPLAY",
    "XAUTHORITY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_RUNTIME_DIR",
    "SSH_AUTH_SOCK",
    "PATH",
    "LANG",
    "LC_ALL",
];

/// Variables injected by tmux or leaked from a host terminal/snap (e.g. `floatyghostty`) into
/// the tmux server environment that break or pollute apps launched from `dmenu --run`.
pub const TMUX_SCRUB_ENV: &[&str] = &[
    "TMUX",
    "TMUX_PANE",
    "WINDOWID",
    "GHOSTTY_BIN_DIR",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_SHELL_FEATURES",
    "GHOSTTY_SURFACE_ID",
    "GDK_PIXBUF_MODULE_FILE",
    "GDK_PIXBUF_MODULEDIR",
    "GTK_PATH",
    "TERMINFO",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
];

pub fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_owned())
}

pub fn should_scrub_ld_library_path() -> bool {
    std::env::var("LD_LIBRARY_PATH")
        .map(|v| v.is_empty())
        .unwrap_or(true)
}

fn tmux_window_name(cmdline: &str) -> String {
    let mut name = String::new();
    let mut prev_ws = false;
    let mut chars = 0usize;
    for ch in cmdline.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws && !name.is_empty() {
                if chars >= TMUX_WINDOW_NAME_MAX_CHARS {
                    break;
                }
                name.push(' ');
                chars += 1;
                prev_ws = true;
            }
        } else if ch.is_control() {
            continue;
        } else {
            if chars >= TMUX_WINDOW_NAME_MAX_CHARS {
                break;
            }
            name.push(ch);
            chars += 1;
            prev_ws = false;
        }
    }
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == ";" {
        "cmd".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn tmux_command(socket: Option<&str>) -> Command {
    let mut cmd = Command::new("tmux");
    if let Some(sock) = socket {
        cmd.arg("-L").arg(sock);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn push_tmux_env_args(cmd: &mut Command) {
    for key in TMUX_FORWARD_ENV {
        if let Ok(val) = std::env::var(key) {
            if !val.is_empty() {
                cmd.arg("-e").arg(format!("{}={}", key, val));
            }
        }
    }
    if let Ok(val) = std::env::var("LD_LIBRARY_PATH") {
        if !val.is_empty() {
            cmd.arg("-e").arg(format!("LD_LIBRARY_PATH={}", val));
        }
    }
}

fn push_tmux_shell_command(cmd: &mut Command, shell: &str, safe_cmd: &str) {
    cmd.arg("env");
    for key in TMUX_SCRUB_ENV {
        cmd.arg("-u").arg(key);
    }
    if should_scrub_ld_library_path() {
        cmd.arg("-u").arg("LD_LIBRARY_PATH");
    }
    // Run the command with the user's default shell, then exec an interactive default shell
    // so the pane stays live for inspection/follow-up commands (no "Pane is dead").
    // Trapping INT in the POSIX wrapper lets Ctrl-C interrupt the running command while
    // still dropping into the interactive default shell afterwards.
    cmd.args([
        "/bin/sh",
        "-c",
        r#"trap ":" INT; "$1" -c "$2"; exec "$1""#,
        "_",
        shell,
        safe_cmd,
    ]);
}

fn select_dead_windows_to_prune(list_output: &str, max_dead: usize) -> Vec<String> {
    let mut total_dead = 0usize;
    let mut dead_inactive: Vec<(u64, String)> = Vec::new();

    for line in list_output.lines() {
        let mut parts = line.split('\t');
        let Some(win_id) = parts.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let dead = parts.next() == Some("1");
        let active = parts.next() == Some("1");
        let is_dmenu = parts.next() == Some("1");
        if dead && is_dmenu {
            total_dead += 1;
            if !active {
                let numeric_id = win_id
                    .strip_prefix('@')
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(u64::MAX);
                dead_inactive.push((numeric_id, win_id.to_owned()));
            }
        }
    }

    if total_dead <= max_dead {
        return Vec::new();
    }

    let to_remove = total_dead - max_dead;
    dead_inactive.sort_by_key(|(id, _)| *id);
    dead_inactive
        .into_iter()
        .take(to_remove)
        .map(|(_, win_id)| win_id)
        .collect()
}

fn prune_dead_tmux_windows(exact_session: &str, socket: Option<&str>, max_dead: usize) {
    let mut list_cmd = Command::new("tmux");
    if let Some(sock) = socket {
        list_cmd.arg("-L").arg(sock);
    }
    let Ok(output) = list_cmd
        .args([
            "list-windows",
            "-t",
            exact_session,
            "-F",
            "#{window_id}\t#{pane_dead}\t#{window_active}\t#{@dmenu_run}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let to_kill = select_dead_windows_to_prune(&stdout, max_dead);
    if to_kill.is_empty() {
        return;
    }

    let mut kill_cmd = tmux_command(socket);
    for (idx, win_id) in to_kill.iter().enumerate() {
        if idx > 0 {
            kill_cmd.arg(";");
        }
        kill_cmd.args(["kill-window", "-t", win_id]);
    }
    let _ = kill_cmd.status();
}

pub fn spawn_command_in_tmux_with_socket(
    cmdline: &str,
    session: &str,
    socket: Option<&str>,
    max_dead: usize,
) -> bool {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() {
        return true;
    }
    let session = session.trim();
    if session.is_empty() || session == ";" {
        return false;
    }

    let exact_session = format!("={}", session);
    let exact_target = format!("={}:", session);
    let win_name = tmux_window_name(trimmed);
    let shell = user_shell();
    // Avoid passing standalone ";" as an argv token, which tmux parses as a command separator.
    let safe_cmd = if trimmed == ";" { " ;" } else { trimmed };
    let hook_cmd = format!(
        "set-option -w {} 1 ; set-hook -u {}",
        TMUX_DMENU_WINDOW_TAG, TMUX_DMENU_HOOK_SLOT
    );

    // Fast path: session already exists. Install a one-shot session hook so `@dmenu_run 1`
    // applies only to this newly created background window, without affecting windows opened
    // manually in the session later.
    let mut existing = tmux_command(socket);
    existing.args([
        "set-hook",
        "-t",
        &exact_target,
        TMUX_DMENU_HOOK_SLOT,
        &hook_cmd,
        ";",
        "new-window",
        "-d",
        "-t",
        &exact_target,
        "-n",
        &win_name,
    ]);
    push_tmux_env_args(&mut existing);
    push_tmux_shell_command(&mut existing, &shell, safe_cmd);

    if existing.status().is_ok_and(|s| s.success()) {
        prune_dead_tmux_windows(&exact_session, socket, max_dead);
        return true;
    }

    // Cold start: create the detached session with our command as its first window and mark only
    // that window with `@dmenu_run 1`.
    let mut create = tmux_command(socket);
    create.args(["new-session", "-d", "-s", session, "-n", &win_name]);
    push_tmux_env_args(&mut create);
    push_tmux_shell_command(&mut create, &shell, safe_cmd);
    create.args([
        ";",
        "set-option",
        "-w",
        "-t",
        &exact_target,
        TMUX_DMENU_WINDOW_TAG,
        "1",
    ]);

    create.status().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn tmux_window_name_sanitizes_and_truncates() {
        assert_eq!(tmux_window_name("echo   hello\tworld"), "echo hello world");
        assert_eq!(tmux_window_name("   "), "cmd");
        assert_eq!(tmux_window_name(";"), "cmd");
        assert_eq!(tmux_window_name("\x1b\n"), "cmd");
        let long = "cargo test --workspace --all-targets --nocapture";
        let truncated = tmux_window_name(long);
        assert!(truncated.chars().count() <= TMUX_WINDOW_NAME_MAX_CHARS);
        assert_eq!(truncated, "cargo test --workspace -");
    }

    #[test]
    fn select_dead_windows_to_prune_keeps_live_active_and_newest_dead() {
        let listing = "\
@1\t1\t0\t
@10\t1\t0\t1
@2\t1\t0\t1
@5\t0\t0\t1
@12\t1\t0\t1
@15\t1\t1\t1
";
        // 4 dead dmenu windows (3 inactive: @2, @10, @12; 1 active: @15),
        // 1 live dmenu window (@5), and 1 non-dmenu dead window (@1, untouched).
        // With max_dead = 2, prune oldest 2 inactive dead dmenu windows: @2 and @10.
        assert_eq!(
            select_dead_windows_to_prune(listing, 2),
            vec!["@2".to_owned(), "@10".to_owned()]
        );
        // With max_dead = 4, nothing to prune.
        assert!(select_dead_windows_to_prune(listing, 4).is_empty());
    }

    #[test]
    fn spawns_commands_in_isolated_tmux_session_and_prunes_dead_windows() {
        if Command::new("tmux")
            .arg("-V")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            return;
        }

        struct TmuxTestGuard(String);
        impl Drop for TmuxTestGuard {
            fn drop(&mut self) {
                let _ = Command::new("tmux")
                    .args(["-L", &self.0, "kill-server"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }

        let sock = format!("dmenu-test-{}", std::process::id());
        let _guard = TmuxTestGuard(sock.clone());

        for (sess, win_name) in [("floaty-extra", "other"), ("floaty", "main-shell")] {
            let status = Command::new("tmux")
                .args([
                    "-L",
                    &sock,
                    "new-session",
                    "-d",
                    "-s",
                    sess,
                    "-n",
                    win_name,
                    "sleep 30",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        }

        assert!(spawn_command_in_tmux_with_socket(
            "echo fourth; exit 7",
            "floaty",
            Some(&sock),
            2
        ));
        sleep(Duration::from_millis(600));

        let extra_out = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty-extra",
                "-F",
                "#{window_id}\t#{pane_dead}",
            ])
            .output()
            .unwrap();
        assert!(extra_out.status.success());
        let extra_lines: Vec<&str> = std::str::from_utf8(&extra_out.stdout)
            .unwrap()
            .lines()
            .collect();
        assert_eq!(extra_lines.len(), 1);
        assert!(extra_lines[0].ends_with("\t0"));

        let user_win_status = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "new-window",
                "-d",
                "-t",
                "=floaty:",
                "-n",
                "user-ephemeral",
                "/bin/sh",
                "-c",
                "true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(user_win_status.success());
        sleep(Duration::from_millis(200));

        let floaty_out = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty",
                "-F",
                "#{window_id}\t#{window_name}\t#{pane_dead}\t#{window_active}\t#{@dmenu_run}",
            ])
            .output()
            .unwrap();
        assert!(floaty_out.status.success());
        let floaty_stdout = String::from_utf8_lossy(&floaty_out.stdout);
        let floaty_lines: Vec<&str> = floaty_stdout.lines().collect();
        assert!(
            !floaty_stdout.contains("user-ephemeral"),
            "user window should have closed normally:\n{}",
            floaty_stdout
        );
        let active_line = floaty_lines
            .iter()
            .find(|l| l.contains("\tmain-shell\t"))
            .expect("expected main-shell window in =floaty");
        assert!(
            active_line.ends_with("\tmain-shell\t0\t1\t"),
            "expected main-shell to remain active (background spawns), got: {}",
            active_line
        );
        let fourth_line = floaty_lines
            .iter()
            .find(|l| l.contains("echo fourth; exit 7"))
            .expect("expected dmenu window in =floaty");
        assert!(
            fourth_line.ends_with("\t0\t0\t1"),
            "expected dmenu window to remain alive (pane_dead=0, inactive, @dmenu_run=1), got: {}",
            fourth_line
        );
        let fourth_id = fourth_line.split('\t').next().unwrap();

        let send_followup = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "send-keys",
                "-t",
                fourth_id,
                "echo followup_ok",
                "Enter",
            ])
            .status()
            .unwrap();
        assert!(send_followup.success());

        let mut captured = String::new();
        for _ in 0..40 {
            let pane_out = Command::new("tmux")
                .args([
                    "-L",
                    &sock,
                    "capture-pane",
                    "-t",
                    fourth_id,
                    "-p",
                    "-S",
                    "-",
                ])
                .output()
                .unwrap();
            assert!(pane_out.status.success());
            captured = String::from_utf8_lossy(&pane_out.stdout).into_owned();
            if captured.contains("fourth") && captured.contains("followup_ok") {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(
            captured.contains("fourth") && captured.contains("followup_ok"),
            "expected command + follow-up interactive output in pane, got:\n{}",
            captured
        );

        let send_exit = Command::new("tmux")
            .args(["-L", &sock, "send-keys", "-t", fourth_id, "exit", "Enter"])
            .status()
            .unwrap();
        assert!(send_exit.success());
        let mut closed = false;
        for _ in 0..40 {
            let after_exit = Command::new("tmux")
                .args([
                    "-L",
                    &sock,
                    "list-windows",
                    "-t",
                    "=floaty",
                    "-F",
                    "#{window_id}",
                ])
                .output()
                .unwrap();
            let ids = String::from_utf8_lossy(&after_exit.stdout);
            if !ids.lines().any(|id| id == fourth_id) {
                closed = true;
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(
            closed,
            "expected window {} to close cleanly after `exit`",
            fourth_id
        );

        assert!(spawn_command_in_tmux_with_socket(
            "echo cold; exit 5",
            "coldstart",
            Some(&sock),
            2
        ));
        sleep(Duration::from_millis(400));
        let cold_out = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=coldstart",
                "-F",
                "#{window_name}\t#{pane_dead}\t#{@dmenu_run}",
            ])
            .output()
            .unwrap();
        assert!(cold_out.status.success());
        let cold_stdout = String::from_utf8_lossy(&cold_out.stdout);
        assert!(
            cold_stdout.contains("echo cold; exit 5\t0\t1"),
            "unexpected coldstart window output:\n{}",
            cold_stdout
        );
    }
}
