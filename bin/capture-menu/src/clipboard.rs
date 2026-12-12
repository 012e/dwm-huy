//! Native X11 clipboard integration powered by `arboard` (no `xclip`/`xsel` runtime dependency).
//!
//! On X11, clipboard contents vanish when the owning process exits unless a clipboard manager
//! captures them or a process stays alive to serve `SelectionRequest` events. To let
//! `capture-menu` exit immediately while keeping copied PNGs and text pasteable until replaced,
//! we spawn a detached copy of ourselves with [`CLIPBOARD_DAEMON_ARG`], stream the payload over
//! stdin, wait for a 1-byte readiness byte on stdout, and serve the selection via
//! `arboard::SetExtLinux::wait()`.

use std::borrow::Cow;
use std::env;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};

use arboard::{Clipboard, ImageData, LinuxClipboardKind, SetExtLinux};

/// Hidden internal CLI flag that runs `capture-menu` as a detached clipboard selection holder.
pub const CLIPBOARD_DAEMON_ARG: &str = "--__clipboard-daemon";

const TAG_TEXT: u8 = b'T';
const TAG_TEXT_WITH_PRIMARY: u8 = b'P';
const TAG_IMAGE_RGBA: u8 = b'I';

#[derive(Debug, PartialEq, Eq)]
enum ClipboardPayload {
    Text {
        text: String,
        copy_primary: bool,
    },
    Image {
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
}

impl ClipboardPayload {
    fn encode(&self) -> Vec<u8> {
        match self {
            ClipboardPayload::Text { text, copy_primary } => {
                let tag = if *copy_primary {
                    TAG_TEXT_WITH_PRIMARY
                } else {
                    TAG_TEXT
                };
                let mut out = Vec::with_capacity(1 + text.len());
                out.push(tag);
                out.extend_from_slice(text.as_bytes());
                out
            }
            ClipboardPayload::Image {
                width,
                height,
                rgba,
            } => {
                let mut out = Vec::with_capacity(9 + rgba.len());
                out.push(TAG_IMAGE_RGBA);
                out.extend_from_slice(&(*width as u32).to_le_bytes());
                out.extend_from_slice(&(*height as u32).to_le_bytes());
                out.extend_from_slice(rgba);
                out
            }
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let Some((&tag, rest)) = bytes.split_first() else {
            return Err("empty clipboard daemon payload".to_string());
        };
        match tag {
            TAG_TEXT | TAG_TEXT_WITH_PRIMARY => {
                let text = String::from_utf8(rest.to_vec())
                    .map_err(|e| format!("invalid UTF-8 clipboard payload: {e}"))?;
                Ok(ClipboardPayload::Text {
                    text,
                    copy_primary: tag == TAG_TEXT_WITH_PRIMARY,
                })
            }
            TAG_IMAGE_RGBA => {
                if rest.len() < 8 {
                    return Err("truncated image header in clipboard payload".to_string());
                }
                let width = u32::from_le_bytes(rest[0..4].try_into().expect("4 bytes")) as usize;
                let height = u32::from_le_bytes(rest[4..8].try_into().expect("4 bytes")) as usize;
                let expected = width
                    .checked_mul(height)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| "clipboard image dimensions overflow".to_string())?;
                if width == 0 || height == 0 || rest.len() - 8 != expected {
                    return Err(format!(
                        "invalid RGBA clipboard image size: got {} bytes for {}x{}",
                        rest.len() - 8,
                        width,
                        height
                    ));
                }
                Ok(ClipboardPayload::Image {
                    width,
                    height,
                    rgba: rest[8..].to_vec(),
                })
            }
            other => Err(format!("unknown clipboard payload tag: 0x{other:02x}")),
        }
    }
}

/// Copy UTF-8 `text` to the X11 CLIPBOARD (and optionally PRIMARY) using a detached `arboard` helper.
pub fn copy_text(text: &str, copy_primary: bool) -> Result<(), String> {
    let payload = ClipboardPayload::Text {
        text: text.to_string(),
        copy_primary,
    };
    spawn_clipboard_daemon(&payload)
}

/// Copy an RGBA image (`width * height * 4` bytes) to the X11 CLIPBOARD using a detached `arboard` helper.
pub fn copy_image_rgba(width: usize, height: usize, rgba: Vec<u8>) -> Result<(), String> {
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "clipboard image dimensions overflow".to_string())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(format!(
            "cannot copy invalid RGBA buffer ({} bytes for {}x{})",
            rgba.len(),
            width,
            height
        ));
    }
    let payload = ClipboardPayload::Image {
        width,
        height,
        rgba,
    };
    spawn_clipboard_daemon(&payload)
}

fn spawn_clipboard_daemon(payload: &ClipboardPayload) -> Result<(), String> {
    let exe = env::current_exe()
        .map_err(|e| format!("failed to locate current executable for clipboard daemon: {e}"))?;
    let mut child = Command::new(exe)
        .arg(CLIPBOARD_DAEMON_ARG)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn clipboard daemon: {e}"))?;

    let encoded = payload.encode();
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&encoded)
            .map_err(|e| format!("failed to write clipboard payload to daemon: {e}"))?;
    }

    // Wait for the daemon's 1-byte readiness handshake after `Clipboard::new()` succeeds.
    // Dropping `child.stdout` closes our read end cleanly while the daemon keeps serving X11.
    let mut ack = [0u8; 1];
    let ready = child
        .stdout
        .take()
        .is_some_and(|mut out| out.read_exact(&mut ack).is_ok() && ack[0] == b'1');
    if !ready {
        let status = child
            .wait()
            .map(|s| s.to_string())
            .unwrap_or_else(|e| e.to_string());
        return Err(format!(
            "clipboard daemon failed to initialize X11 clipboard ({status})"
        ));
    }
    Ok(())
}

/// Entry point when `capture-menu` is spawned internally with [`CLIPBOARD_DAEMON_ARG`].
pub fn run_clipboard_daemon() -> Result<(), String> {
    // Detach into a new session without a controlling terminal so short-lived PTY launchers
    // (e.g. `dmenu --run` running `fish -c capture-menu` in a tmux pane) do not kill this
    // selection holder with `SIGHUP` when the parent exits and the PTY closes.
    let _ = rustix::process::setsid();

    let mut raw = Vec::new();
    io::stdin()
        .read_to_end(&mut raw)
        .map_err(|e| format!("clipboard daemon failed reading stdin: {e}"))?;
    let payload = ClipboardPayload::decode(&raw)?;

    let mut clipboard =
        Clipboard::new().map_err(|e| format!("failed to open X11 clipboard: {e}"))?;

    // Signal readiness to the parent process so it can notify & exit immediately.
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(b"1");
    let _ = stdout.flush();
    drop(stdout);

    match payload {
        ClipboardPayload::Text { text, copy_primary } => {
            if copy_primary {
                let _ = clipboard
                    .set()
                    .clipboard(LinuxClipboardKind::Primary)
                    .text(text.as_str());
            }
            clipboard
                .set()
                .clipboard(LinuxClipboardKind::Clipboard)
                .wait()
                .text(text.as_str())
                .map_err(|e| format!("failed to set clipboard text: {e}"))
        }
        ClipboardPayload::Image {
            width,
            height,
            rgba,
        } => clipboard
            .set()
            .clipboard(LinuxClipboardKind::Clipboard)
            .wait()
            .image(ImageData {
                width,
                height,
                bytes: Cow::Owned(rgba),
            })
            .map_err(|e| format!("failed to set clipboard image: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_payload_roundtrips_with_and_without_primary() {
        for copy_primary in [false, true] {
            let p = ClipboardPayload::Text {
                text: "https://example.com/qr?a=1&b=2\nline2".to_string(),
                copy_primary,
            };
            let decoded = ClipboardPayload::decode(&p.encode()).unwrap();
            assert_eq!(decoded, p);
        }
    }

    #[test]
    fn image_payload_roundtrips_and_rejects_mismatched_size() {
        let p = ClipboardPayload::Image {
            width: 4,
            height: 3,
            rgba: vec![0xAB; 4 * 3 * 4],
        };
        let encoded = p.encode();
        let decoded = ClipboardPayload::decode(&encoded).unwrap();
        assert_eq!(decoded, p);

        // Truncated buffer should be rejected cleanly.
        assert!(ClipboardPayload::decode(&encoded[..encoded.len() - 1]).is_err());
    }
}
