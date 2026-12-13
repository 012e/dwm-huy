//! Linux clipboard copy helper (`xclip` / `xsel` / `wl-copy`).

use std::io::Write;
use std::process::{Command, Stdio};

/// Copy `text` to the Linux clipboard via an external clipboard utility that persists
/// ownership after `dmenu` exits. Stdout/stderr are redirected to null so backgrounded
/// clipboard helpers (like `xclip`) never keep `dmenu_run`'s stdout pipe open.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let candidates: &[(&str, &[&str])] = &[
        ("xclip", &["-in", "-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("wl-copy", &[]),
    ];

    let mut last_err = None;
    for (prog, args) in candidates {
        match try_copy_with(prog, args, text) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(format!("{}: {}", prog, err)),
        }
    }

    Err(last_err
        .unwrap_or_else(|| "no clipboard utility found (tried xclip, xsel, wl-copy)".to_owned()))
}

fn try_copy_with(prog: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(text.as_bytes()) {
            let _ = child.wait();
            return Err(e.to_string());
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("exited with status {}", status))
    }
}
