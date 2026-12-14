//! `capture-menu`: minimal dwm-styled X11 capture tool with built-in screenshot + arrow
//! pointer annotations, OCR (`ocr-select`), and instant full-screen QR scanning (auto-copies
//! when 1 QR is on screen; prompts via clickable numbered overlay only when multiple QR codes
//! are detected).

mod annotate;
mod qr;
mod render;
mod x11_app;

use std::env;
use std::path::PathBuf;
use std::process;

use crate::x11_app::{AppOptions, run_app};
use x11_overlay::clipboard::{CLIPBOARD_DAEMON_ARG, run_clipboard_daemon};

const HELP: &str = "\
capture-menu - minimal X11 capture tool with arrow annotation, OCR, and QR scanning

USAGE:
    capture-menu [OPTIONS]

OPTIONS:
        --screenshot            Skip the picker UI and immediately select a screenshot region
        --qr                    Skip the picker UI and immediately scan screen for QR codes
    -fn, --font <SPEC>          Fontconfig font spec (default: from dwm's src/config.rs)
        --ocr-cmd <CMD>         Override OCR command (default: sibling/PATH 'ocr-select')
        --save-dir <DIR>        Directory for saved screenshots (default: $XDG_PICTURES_DIR or ~/Pictures)
    -o, --output <PATH>         Save screenshot to a specific PNG path when saving
        --stdout                Print copied QR/OCR text or saved screenshot path to stdout
        --no-notify             Disable desktop notifications (notify-send)
        --no-primary            Copy text to CLIPBOARD only (skip PRIMARY selection)
    -h, --help                  Print this help message

PICKER CONTROLS:
    Drag anywhere               Select a region and enter arrow annotation editor
    Ctrl+C                      Copy the whole screen to clipboard and exit
    1 / S                       Enter screenshot region selection
    2 / O                       Launch OCR (ocr-select)
    3 / Q                       Scan screen for QR code(s)
    Left / Right / H / L / Tab  Move selection
    Enter / Space / Click pill  Confirm selection
    Esc / Right-click / Click   Cancel and exit

SCREENSHOT EDITOR CONTROLS (arrow pointer active by default):
    Drag inside region          Draw an arrow pointer annotation
    Enter / Space / Ctrl+C      Copy annotated PNG to clipboard and exit
    S / Ctrl+S                  Save annotated PNG to file and exit
    Z / Ctrl+Z / Backspace      Undo last arrow
    Shift+Z / Ctrl+Y            Redo undone arrow
    C / 1-5                     Cycle or pick arrow color
    Scroll / + / -              Adjust arrow thickness
    R                           Re-select screenshot region
    Esc / Right-click           Cancel active drag or exit

MULTI-QR OVERLAY CONTROLS (shown only when 2+ QR codes are on screen):
    Click / 1-9                 Copy that QR code to clipboard and exit
    Arrows / H J K L / Tab      Cycle highlighted QR code (previewed in HUD)
    Enter / Space               Copy highlighted QR code and exit
    Esc / Q / Right-click       Cancel and exit
";

enum CliCommand {
    Help,
    ClipboardDaemon,
    Run(AppOptions),
}

fn split_cmd(spec: &str) -> Result<Vec<String>, String> {
    let parts: Vec<String> = spec.split_whitespace().map(str::to_string).collect();
    if parts.is_empty() {
        return Err("command override cannot be empty".to_string());
    }
    Ok(parts)
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliCommand, String> {
    let mut opts = AppOptions::default();
    let mut it = args.into_iter().skip(1);

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            CLIPBOARD_DAEMON_ARG => return Ok(CliCommand::ClipboardDaemon),
            "--screenshot" => opts.direct_screenshot = true,
            "--qr" => opts.direct_qr = true,
            "-fn" | "--font" => {
                let val = it
                    .next()
                    .ok_or_else(|| format!("{arg} requires a font spec"))?;
                opts.font = val;
                opts.custom_font = true;
            }
            "--ocr-cmd" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--ocr-cmd requires a command string".to_string())?;
                opts.ocr_cmd = Some(split_cmd(&val)?);
            }
            "--save-dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--save-dir requires a directory path".to_string())?;
                opts.save_dir = Some(PathBuf::from(val));
            }
            "-o" | "--output" => {
                let val = it
                    .next()
                    .ok_or_else(|| format!("{arg} requires a file path"))?;
                opts.output_path = Some(PathBuf::from(val));
            }
            "--stdout" => opts.print_stdout = true,
            "--no-notify" => opts.notify = false,
            "--no-primary" => opts.copy_primary = false,
            other => return Err(format!("unknown option: '{other}' (try --help)")),
        }
    }

    Ok(CliCommand::Run(opts))
}

fn main() {
    match parse_args(env::args()) {
        Ok(CliCommand::Help) => print!("{HELP}"),
        Ok(CliCommand::ClipboardDaemon) => {
            if let Err(e) = run_clipboard_daemon() {
                eprintln!("capture-menu: {e}");
                process::exit(1);
            }
        }
        Ok(CliCommand::Run(opts)) => {
            if let Err(e) = run_app(opts) {
                eprintln!("capture-menu: {e}");
                process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("capture-menu: {e}");
            process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_all_flags() {
        let CliCommand::Run(opts) = parse_args([
            "capture-menu".into(),
            "--screenshot".into(),
            "--qr".into(),
            "-fn".into(),
            "monospace:size=14".into(),
            "--ocr-cmd".into(),
            "ocr-select -m tiny".into(),
            "--save-dir".into(),
            "/tmp/shots".into(),
            "-o".into(),
            "/tmp/out.png".into(),
            "--stdout".into(),
            "--no-notify".into(),
            "--no-primary".into(),
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert!(opts.direct_screenshot);
        assert!(opts.direct_qr);
        assert!(opts.custom_font);
        assert_eq!(opts.font, "monospace:size=14");
        assert_eq!(
            opts.ocr_cmd,
            Some(vec!["ocr-select".into(), "-m".into(), "tiny".into()])
        );
        assert_eq!(opts.save_dir, Some(PathBuf::from("/tmp/shots")));
        assert_eq!(opts.output_path, Some(PathBuf::from("/tmp/out.png")));
        assert!(opts.print_stdout);
        assert!(!opts.notify);
        assert!(!opts.copy_primary);
    }

    #[test]
    fn cli_rejects_unknown_flag() {
        assert!(parse_args(["capture-menu".into(), "--bogus".into()]).is_err());
    }
}
