//! Cached `$PATH` executable discovery and detached/tmux command launching for `dmenu --run`.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::core::config::replace_file;
use crate::core::item::Item;
use crate::core::layout::TextMeasurer;
use crate::platform::linux::tmux::{
    should_scrub_ld_library_path, spawn_command_in_tmux_with_socket, user_shell,
    TMUX_MAX_DEAD_WINDOWS, TMUX_SCRUB_ENV,
};
use crate::render::font::FontEngine;

fn default_path_cache_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("dmenu_run"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".cache").join("dmenu_run"));
        }
    }
    None
}

fn is_path_cache_fresh(cache_path: &Path, path_env: &str) -> bool {
    let cache_mtime = match fs::metadata(cache_path).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    for raw_dir in path_env.split(':') {
        let dir = if raw_dir.is_empty() { "." } else { raw_dir };
        if let Ok(meta) = fs::metadata(dir) {
            if meta.is_dir() {
                if let Ok(dir_mtime) = meta.modified() {
                    if dir_mtime > cache_mtime {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn write_path_cache(cache_path: &Path, names: &[String]) {
    if let Some(parent) = cache_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let mut buf = String::with_capacity(names.iter().map(|s| s.len() + 1).sum());
    for name in names {
        buf.push_str(name);
        buf.push('\n');
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        cache_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("dmenu_run"),
        std::process::id()
    );
    let tmp_path = cache_path.with_file_name(tmp_name);
    if fs::write(&tmp_path, buf.as_bytes()).is_err() || replace_file(&tmp_path, cache_path).is_err()
    {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn discover_path_executables(path_env: &str, cache_path: Option<&Path>) -> Vec<String> {
    if let Some(cache) = cache_path {
        if is_path_cache_fresh(cache, path_env) {
            if let Ok(raw) = fs::read_to_string(cache) {
                if !raw.is_empty() {
                    return raw
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
            }
        }
    }

    let mut seen_dirs = HashSet::new();
    let mut names = Vec::with_capacity(2048);
    for raw_dir in path_env.split(':') {
        let dir = if raw_dir.is_empty() { "." } else { raw_dir };
        if !seen_dirs.insert(dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                continue;
            }
            if ft.is_file() || ft.is_symlink() {
                if let Ok(meta) = fs::metadata(entry.path()) {
                    if meta.is_file() && (meta.permissions().mode() & 0o111) != 0 {
                        names.push(name.to_owned());
                    }
                }
            }
        }
    }

    names.sort_unstable();
    names.dedup();

    if let Some(cache) = cache_path {
        write_path_cache(cache, &names);
    }

    names
}

pub fn discover_path_items(fonts: &mut FontEngine, lrpad: i32, measure_widths: bool) -> Vec<Item> {
    let path_env = std::env::var("PATH").unwrap_or_default();
    let cache_path = default_path_cache_path();
    let names = discover_path_executables(&path_env, cache_path.as_deref());
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        let width = if measure_widths {
            fonts.measure_text(&name) + lrpad
        } else {
            0
        };
        items.push(Item::normal(name, width));
    }
    items
}

fn is_simple_executable(cmdline: &str) -> bool {
    !cmdline.is_empty()
        && !cmdline.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '|' | '&'
                        | ';'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '$'
                        | '`'
                        | '\\'
                        | '"'
                        | '\''
                        | '*'
                        | '?'
                        | '['
                        | ']'
                        | '#'
                        | '~'
                        | '='
                        | '%'
                        | '!'
                        | '{'
                        | '}'
                )
        })
}

fn spawn_simple_executable_detached(cmdline: &str) -> bool {
    let trimmed = cmdline.trim();
    if !is_simple_executable(trimmed) {
        return false;
    }
    let mut cmd = Command::new(trimmed);
    for key in TMUX_SCRUB_ENV {
        cmd.env_remove(key);
    }
    if should_scrub_ld_library_path() {
        cmd.env_remove("LD_LIBRARY_PATH");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .is_ok()
}

fn spawn_shell_command_detached(cmdline: &str) {
    let shell = user_shell();
    let mut cmd = Command::new(shell);
    for key in TMUX_SCRUB_ENV {
        cmd.env_remove(key);
    }
    if should_scrub_ld_library_path() {
        cmd.env_remove("LD_LIBRARY_PATH");
    }
    let _ = cmd
        .arg("-c")
        .arg(cmdline)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

fn spawn_run_command_with_socket(
    cmdline: &str,
    tmux_session: Option<&str>,
    socket: Option<&str>,
    max_dead: usize,
) {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() {
        return;
    }
    // Launch plain standalone executables (e.g. GUI apps like `ghostty`, `firefox`)
    // detached directly instead of inside a tmux pane. Shell commands, pipelines,
    // commands with arguments, and shell aliases/functions still run in tmux.
    if spawn_simple_executable_detached(trimmed) {
        return;
    }
    if let Some(session) = tmux_session {
        if spawn_command_in_tmux_with_socket(trimmed, session, socket, max_dead) {
            return;
        }
    }
    spawn_shell_command_detached(trimmed);
}

pub fn spawn_run_command(cmdline: &str, tmux_session: Option<&str>) {
    spawn_run_command_with_socket(cmdline, tmux_session, None, TMUX_MAX_DEAD_WINDOWS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn simple_executable_classification() {
        assert!(is_simple_executable("firefox"));
        assert!(is_simple_executable("/usr/bin/firefox"));
        assert!(is_simple_executable("my-tool_2.0"));
        assert!(!is_simple_executable(""));
        assert!(!is_simple_executable("firefox https://example.com"));
        assert!(!is_simple_executable("echo hi | xclip"));
        assert!(!is_simple_executable("FOO=1 bar"));
        assert!(!is_simple_executable("~/bin/app"));
    }

    #[test]
    fn discovers_and_caches_path_executables() {
        let base =
            std::env::temp_dir().join(format!("dmenu-path-discover-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let bin1 = base.join("bin1");
        let bin2 = base.join("bin2");
        fs::create_dir_all(&bin1).unwrap();
        fs::create_dir_all(&bin2).unwrap();

        let make_file = |path: &Path, mode: u32| {
            fs::write(path, b"#!/bin/sh\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };

        make_file(&bin1.join("zeta"), 0o755);
        make_file(&bin1.join("alpha"), 0o755);
        make_file(&bin1.join("not_exec"), 0o644);
        make_file(&bin1.join(".hidden_exec"), 0o755);
        make_file(&bin2.join("beta"), 0o755);
        make_file(&bin2.join("alpha"), 0o755); // duplicate across dirs

        let path_env = format!("{}:{}", bin1.display(), bin2.display());
        let cache_file = base.join("cache").join("dmenu_run");

        let first = discover_path_executables(&path_env, Some(&cache_file));
        assert_eq!(first, vec!["alpha", "beta", "zeta"]);
        assert!(cache_file.exists());
        assert!(is_path_cache_fresh(&cache_file, &path_env));

        // Second call reads directly from cache
        let second = discover_path_executables(&path_env, Some(&cache_file));
        assert_eq!(second, vec!["alpha", "beta", "zeta"]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn spawns_simple_binary_detached_and_scrubs_tmux_env_for_shell_commands() {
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

        struct CleanupGuard {
            sock: String,
            dir: PathBuf,
        }
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                let _ = Command::new("tmux")
                    .args(["-L", &self.sock, "kill-server"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = fs::remove_dir_all(&self.dir);
            }
        }

        let sock = format!("dmenu-bin-test-{}", std::process::id());
        let dir = std::env::temp_dir().join(format!("dmenu-bin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _guard = CleanupGuard {
            sock: sock.clone(),
            dir: dir.clone(),
        };

        let status = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "new-session",
                "-d",
                "-s",
                "floaty",
                "-n",
                "main-shell",
                "sleep 30",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());

        for (k, v) in [
            ("GHOSTTY_SURFACE_ID", "0xdeadbeef"),
            ("GDK_PIXBUF_MODULE_FILE", "/snap/ghostty/fake.cache"),
            ("WINDOWID", "123456"),
        ] {
            let s = Command::new("tmux")
                .args(["-L", &sock, "set-environment", "-g", k, v])
                .status()
                .unwrap();
            assert!(s.success());
        }

        let marker = dir.join("binary-ran");
        let bin_path = dir.join("my-gui-bin");
        fs::write(
            &bin_path,
            format!(
                "#!/bin/sh\nprintf 'TMUX=%s\\nGHOSTTY=%s\\n' \"$TMUX\" \"$GHOSTTY_SURFACE_ID\" > \"{}\"\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).unwrap();

        spawn_run_command_with_socket(
            bin_path.to_str().unwrap(),
            Some("floaty"),
            Some(&sock),
            TMUX_MAX_DEAD_WINDOWS,
        );

        for _ in 0..40 {
            if marker.exists() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(marker.exists(), "expected detached binary to execute");
        let marker_content = fs::read_to_string(&marker).unwrap();
        assert_eq!(marker_content, "TMUX=\nGHOSTTY=\n");

        let wins_after_bin = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty",
                "-F",
                "#{window_name}",
            ])
            .output()
            .unwrap();
        assert!(wins_after_bin.status.success());
        let wins_str = String::from_utf8_lossy(&wins_after_bin.stdout);
        assert_eq!(
            wins_str.lines().collect::<Vec<_>>(),
            vec!["main-shell"],
            "plain binary should not spawn a tmux window, got:\n{}",
            wins_str
        );

        let env_marker = dir.join("shell-env");
        let shell_cmd = format!(
            "printf 'TMUX=%s\\nPANE=%s\\nGHOSTTY=%s\\nGDK=%s\\nWIN=%s\\n' \"$TMUX\" \"$TMUX_PANE\" \"$GHOSTTY_SURFACE_ID\" \"$GDK_PIXBUF_MODULE_FILE\" \"$WINDOWID\" > \"{}\"",
            env_marker.display()
        );
        spawn_run_command_with_socket(
            &shell_cmd,
            Some("floaty"),
            Some(&sock),
            TMUX_MAX_DEAD_WINDOWS,
        );

        for _ in 0..60 {
            if env_marker.exists() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(
            env_marker.exists(),
            "expected shell command to execute in tmux"
        );
        let env_content = fs::read_to_string(&env_marker).unwrap();
        assert_eq!(
            env_content, "TMUX=\nPANE=\nGHOSTTY=\nGDK=\nWIN=\n",
            "expected leaked tmux/terminal env vars to be scrubbed"
        );

        spawn_run_command_with_socket(
            "dmenu_nonexistent_alias_xyz_12345",
            Some("floaty"),
            Some(&sock),
            TMUX_MAX_DEAD_WINDOWS,
        );
        sleep(Duration::from_millis(200));
        let wins_after_alias = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty",
                "-F",
                "#{window_name}\t#{@dmenu_run}",
            ])
            .output()
            .unwrap();
        assert!(wins_after_alias.status.success());
        let alias_str = String::from_utf8_lossy(&wins_after_alias.stdout);
        assert!(
            alias_str.contains("dmenu_nonexistent_alias_\t1"),
            "expected non-binary single word to fall through to tmux, got:\n{}",
            alias_str
        );
    }
}
