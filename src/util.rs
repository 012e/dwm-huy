//! Low-level utilities: UTF-8 decoding, safe numeric conversions, and POSIX helpers.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};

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
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `cpath` is a valid NUL-terminated path string.
    unsafe { libc::access(cpath.as_ptr(), libc::X_OK) == 0 }
}

/// Initialize C `LC_CTYPE` locale from environment variables.
pub fn set_locale_ctype() -> bool {
    // SAFETY: Passing empty C string selects the environment locale.
    unsafe { !libc::setlocale(libc::LC_CTYPE, c"".as_ptr()).is_null() }
}

/// Install `SIGCHLD = SIG_IGN` with `SA_NOCLDSTOP | SA_NOCLDWAIT | SA_RESTART` and reap zombies.
pub fn setup_sigchld() {
    // SAFETY: Standard POSIX sigaction / waitpid setup.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = libc::SA_NOCLDSTOP | libc::SA_NOCLDWAIT | libc::SA_RESTART;
        sa.sa_sigaction = libc::SIG_IGN;
        libc::sigaction(libc::SIGCHLD, &sa, std::ptr::null_mut());
        while libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) > 0 {}
    }
}

/// Spawn a detached background child process, closing the X11 socket FD and restoring `SIGCHLD`.
pub fn spawn_detached(x11_fd: Option<RawFd>, argv: &[String]) {
    if argv.is_empty() {
        return;
    }
    let Ok(c_args): Result<Vec<CString>, _> = argv.iter().map(|s| CString::new(s.as_str())).collect()
    else {
        return;
    };
    let mut ptrs: Vec<*const libc::c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(std::ptr::null());

    // SAFETY: After fork, the child only invokes async-signal-safe POSIX calls and `_exit`.
    unsafe {
        let pid = libc::fork();
        if pid == 0 {
            if let Some(fd) = x11_fd {
                libc::close(fd);
            }
            libc::setsid();
            let mut sa: libc::sigaction = std::mem::zeroed();
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0;
            sa.sa_sigaction = libc::SIG_DFL;
            libc::sigaction(libc::SIGCHLD, &sa, std::ptr::null_mut());
            libc::execvp(ptrs[0], ptrs.as_ptr());
            let err = *libc::__errno_location();
            libc::fprintf(
                stderr_stream(),
                c"dwm: execvp '%s' failed: %s\n".as_ptr(),
                ptrs[0],
                libc::strerror(err),
            );
            libc::_exit(1);
        }
    }
}

/// Spawn a child process and block until it exits, temporarily restoring `SIGCHLD = SIG_DFL`
/// so `waitpid` receives the exit status reliably.
pub fn spawn_wait(x11_fd: Option<RawFd>, argv: &[String]) -> i32 {
    if argv.is_empty() {
        return 0;
    }
    let Ok(c_args): Result<Vec<CString>, _> = argv.iter().map(|s| CString::new(s.as_str())).collect()
    else {
        return -1;
    };
    let mut ptrs: Vec<*const libc::c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(std::ptr::null());

    // SAFETY: Standard POSIX fork/execvp/waitpid with SIGCHLD save/restore.
    unsafe {
        let mut old_sa: libc::sigaction = std::mem::zeroed();
        let mut dfl_sa: libc::sigaction = std::mem::zeroed();
        libc::sigemptyset(&mut dfl_sa.sa_mask);
        dfl_sa.sa_flags = 0;
        dfl_sa.sa_sigaction = libc::SIG_DFL;
        libc::sigaction(libc::SIGCHLD, &dfl_sa, &mut old_sa);

        let pid = libc::fork();
        if pid == 0 {
            if let Some(fd) = x11_fd {
                libc::close(fd);
            }
            libc::execvp(ptrs[0], ptrs.as_ptr());
            let err = *libc::__errno_location();
            libc::fprintf(
                stderr_stream(),
                c"dwm: execvp '%s' failed: %s\n".as_ptr(),
                ptrs[0],
                libc::strerror(err),
            );
            libc::_exit(127);
        }

        let mut status: libc::c_int = -1;
        if pid > 0 {
            while libc::waitpid(pid, &mut status, 0) < 0 && *libc::__errno_location() == libc::EINTR
            {
            }
        }
        libc::sigaction(libc::SIGCHLD, &old_sa, std::ptr::null_mut());
        while libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) > 0 {}

        if pid > 0 { status } else { -1 }
    }
}

unsafe extern "C" {
    static stderr: *mut libc::FILE;
}

#[inline]
unsafe fn stderr_stream() -> *mut libc::FILE {
    unsafe { stderr }
}
