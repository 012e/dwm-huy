//! Low-level utilities: UTF-8 decoding, safe numeric conversions, and process helpers.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// Version string reported by `dwm -v` and default status bar fallback.
pub const VERSION: &str = "6.8";

/// Unicode replacement character (U+FFFD), emitted for invalid UTF-8 sequences.
pub const UTF_INVALID: u32 = 0xFFFD;

/// Safely convert a finite positive `f64` to a non-negative `i32`, clamped to `0..=i32::MAX`.
/// Avoids undefined behavior on negative, NaN, infinite, or overflowing float values.
#[inline]
pub fn float_to_nonneg_int(f: f64) -> i32 {
    if !f.is_finite() || f <= 0.0 {
        0
    } else if f >= i32::MAX as f64 {
        i32::MAX
    } else {
        f as i32
    }
}

/// Return the expected UTF-8 byte sequence length from its leading byte, or `0` if invalid.
#[inline]
pub fn utf8_len(lead: u8) -> usize {
    let b = lead >> 3;
    if b < 16 {
        1
    } else if b < 24 {
        0
    } else if b < 28 {
        2
    } else if b < 30 {
        3
    } else if b == 30 {
        4
    } else {
        0
    }
}

#[inline]
fn utf8_lead_mask(len: usize) -> u32 {
    match len {
        1 => 0x7F,
        2 => 0x1F,
        3 => 0x0F,
        4 => 0x07,
        _ => 0,
    }
}

#[inline]
fn utf8_overlong_min(len: usize) -> u32 {
    match len {
        1 => 0x0,
        2 => 0x80,
        3 => 0x0800,
        4 => 0x10000,
        _ => 0,
    }
}

/// Decode one UTF-8 codepoint starting at `pos` in `bytes`.
///
/// Returns `(codepoint, bytes_consumed, is_error)`.
/// Mirrors `drw.c:utf8decode` and guarantees `bytes_consumed >= 1` whenever `pos < bytes.len()`.
pub fn utf8_decode(bytes: &[u8], pos: usize) -> (u32, usize, bool) {
    let Some(&b0) = bytes.get(pos) else {
        return (UTF_INVALID, 0, true);
    };
    let len = utf8_len(b0);
    if len == 0 {
        return (UTF_INVALID, 1, true);
    }

    let mut cp = (b0 as u32) & utf8_lead_mask(len);
    for i in 1..len {
        let Some(&bi) = bytes.get(pos + i) else {
            return (UTF_INVALID, i, true);
        };
        if (bi & 0xC0) != 0x80 {
            return (UTF_INVALID, i, true);
        }
        cp = (cp << 6) | ((bi & 0x3F) as u32);
    }

    if cp > 0x10FFFF || (cp >> 11) == 0x1B || cp < utf8_overlong_min(len) {
        (UTF_INVALID, len, true)
    } else {
        (cp, len, false)
    }
}

/// Resolve the dwm autostart directory (`$XDG_DATA_HOME/dwm` or `$HOME/.local/share/dwm`,
/// falling back to `$HOME/.dwm` if the primary path is not a directory).
pub fn resolve_autostart_dir<F>(
    home: Option<&str>,
    xdg_data_home: Option<&str>,
    is_dir: F,
) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool,
{
    let home = home?;
    let primary = match xdg_data_home {
        Some(xdg) if !xdg.is_empty() => PathBuf::from(xdg).join("dwm"),
        _ => PathBuf::from(home).join(".local").join("share").join("dwm"),
    };
    if is_dir(&primary) {
        Some(primary)
    } else {
        Some(PathBuf::from(home).join(".dwm"))
    }
}

/// Check whether `path` is an existing regular file with execute permission (`X_OK`).
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

/// Locale check: pure-Rust UTF-8 handling does not depend on C `setlocale`.
pub fn set_locale_ctype() -> bool {
    true
}

/// Process signal setup: detached children are reaped safely via [`ChildReaper`] without
/// altering process-global `SIGCHLD`, so synchronous child waits remain thread-safe.
pub fn setup_sigchld() {}

struct ChildReaper {
    children: Mutex<Vec<Child>>,
    wake: Condvar,
}

fn child_reaper() -> &'static Arc<ChildReaper> {
    static REAPER: OnceLock<Arc<ChildReaper>> = OnceLock::new();
    REAPER.get_or_init(|| {
        let reaper = Arc::new(ChildReaper {
            children: Mutex::new(Vec::new()),
            wake: Condvar::new(),
        });
        let bg = Arc::clone(&reaper);
        let _ = thread::Builder::new()
            .name("dwm-reaper".to_string())
            .spawn(move || {
                let mut guard = bg.children.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    while guard.is_empty() {
                        guard = bg.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    guard.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
                    if !guard.is_empty() {
                        let (g, _) = bg
                            .wake
                            .wait_timeout(guard, Duration::from_millis(250))
                            .unwrap_or_else(|e| e.into_inner());
                        guard = g;
                    }
                }
            });
        reaper
    })
}

/// Spawn a detached background child process in its own process group and reap it automatically
/// upon exit without leaking zombie processes.
pub fn spawn_detached(argv: &[String]) {
    let Some((prog, args)) = argv.split_first() else {
        return;
    };
    match Command::new(prog).args(args).process_group(0).spawn() {
        Ok(child) => {
            let reaper = child_reaper();
            let mut guard = reaper.children.lock().unwrap_or_else(|e| e.into_inner());
            guard.push(child);
            reaper.wake.notify_one();
        }
        Err(err) => {
            eprintln!("dwm: execvp '{prog}' failed: {err}");
        }
    }
}

/// Spawn a child process and block until it exits, returning its raw POSIX wait status
/// (`0` on normal exit with code `0`, or `-1` if spawning failed).
pub fn spawn_wait(argv: &[String]) -> i32 {
    let Some((prog, args)) = argv.split_first() else {
        return 0;
    };
    match Command::new(prog).args(args).status() {
        Ok(status) => status.into_raw(),
        Err(err) => {
            eprintln!("dwm: execvp '{prog}' failed: {err}");
            -1
        }
    }
}
