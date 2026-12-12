//! `capture-menu`: minimal dwm-styled X11 capture picker for Flameshot, OCR (`ocr-select`),
//! and instant full-screen QR scanning (auto-copies when 1 QR is on screen; prompts via
//! clickable numbered overlay only when multiple QR codes are detected).

mod qr;
mod render;
mod x11_app;

use std::env;
use std::process;

use crate::x11_app::{AppOptions, run_app};

const HELP: &str = "\
capture-menu - minimal X11 capture picker for Flameshot, OCR, and QR scanning

USAGE:
    capture-menu [OPTIONS]

OPTIONS:
        --qr                    Skip the picker UI and immediately scan screen for QR codes
    -fn, --font <SPEC>          Fontconfig font spec (default: from dwm's src/config.rs)
        --flameshot-cmd <CMD>   Override Flameshot command (default: 'flameshot gui')
        --ocr-cmd <CMD>         Override OCR command (default: sibling/PATH 'ocr-select')
        --stdout                Print copied QR/OCR text to stdout
        --no-notify             Disable desktop notifications (notify-send)
        --no-primary            Copy to CLIPBOARD only (skip PRIMARY selection)
    -h, --help                  Print this help message

PICKER CONTROLS:
    Drag anywhere               Select a region and open directly in Flameshot
    1 / F                       Launch Flameshot
    2 / O                       Launch OCR (ocr-select)
    3 / Q                       Scan screen for QR code(s)
    Left / Right / H / L / Tab  Move selection
    Enter / Space / Click pill  Confirm selection
    Esc / Right-click / Click   Cancel and exit

MULTI-QR OVERLAY CONTROLS (shown only when 2+ QR codes are on screen):
    Click / 1-9                 Copy that QR code to clipboard and exit
    Arrows / H J K L / Tab      Cycle highlighted QR code (previewed in HUD)
    Enter / Space               Copy highlighted QR code and exit
    Esc / Q / Right-click       Cancel and exit
";

enum CliCommand {
    Help,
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
            "--qr" => opts.direct_qr = true,
            "-fn" | "--font" => {
                let val = it
                    .next()
                    .ok_or_else(|| format!("{arg} requires a font spec"))?;
                opts.font = val;
                opts.custom_font = true;
            }
            "--flameshot-cmd" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--flameshot-cmd requires a command string".to_string())?;
                opts.flameshot_cmd = split_cmd(&val)?;
            }
            "--ocr-cmd" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--ocr-cmd requires a command string".to_string())?;
                opts.ocr_cmd = Some(split_cmd(&val)?);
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
            "--qr".into(),
            "-fn".into(),
            "monospace:size=14".into(),
            "--flameshot-cmd".into(),
            "flameshot gui --delay 100".into(),
            "--ocr-cmd".into(),
            "ocr-select -m tiny".into(),
            "--stdout".into(),
            "--no-notify".into(),
            "--no-primary".into(),
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert!(opts.direct_qr);
        assert!(opts.custom_font);
        assert_eq!(opts.font, "monospace:size=14");
        assert_eq!(
            opts.flameshot_cmd,
            vec!["flameshot", "gui", "--delay", "100"]
        );
        assert_eq!(
            opts.ocr_cmd,
            Some(vec!["ocr-select".into(), "-m".into(), "tiny".into()])
        );
        assert!(opts.print_stdout);
        assert!(!opts.notify);
        assert!(!opts.copy_primary);
    }

    #[test]
    fn cli_rejects_unknown_flag() {
        assert!(parse_args(["capture-menu".into(), "--bogus".into()]).is_err());
    }
}
