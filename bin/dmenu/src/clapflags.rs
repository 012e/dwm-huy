use std::ffi::OsString;
use std::path::PathBuf;

use clap::{error::ErrorKind, ArgAction, Parser};

use crate::core::config::{Clrs::*, Config, DefaultWidth, Schemes::*, WindowWidth};
use crate::core::result::{CompResult, Die};

#[derive(Parser, Debug)]
#[command(name = "dmenu", about = "dynamic menu", disable_version_flag = true)]
struct Cli {
    /// Prints version and build information. Specify twice for additional info.
    #[arg(short = 'V', long = "version", action = ArgAction::Count)]
    version: u8,

    /// Places menu at bottom of the screen
    #[arg(short = 'b', long = "bottom")]
    bottom: bool,

    /// Centers menu on screen (enabled by default)
    #[arg(short = 'c', long = "center")]
    center: bool,

    /// Places menu as a full-width top/bottom bar instead of centered
    #[arg(long = "no-center")]
    no_center: bool,

    /// Window width when centered (percentage like 40% or pixels like 400)
    #[arg(short = 'W', long = "width", value_name = "WIDTH")]
    width: Option<String>,

    /// Window border width in pixels
    #[arg(long = "bw", alias = "border-width", value_name = "PIXELS")]
    border_width: Option<String>,

    /// Window Border Color
    #[arg(long = "bc", value_name = "COLOR")]
    color_border: Option<String>,

    /// Input/List Separator Color
    #[arg(long = "sc", value_name = "COLOR")]
    color_separator: Option<String>,

    /// Grabs keyboard before reading stdin
    #[arg(short = 'f', long = "fast")]
    fast: bool,

    /// Case insensitive item matching
    #[arg(short = 'i', long = "insensitive")]
    insensitive: bool,

    /// Number of vertical listing lines
    #[arg(short = 'l', long = "lines", value_name = "LINES")]
    lines: Option<String>,

    /// X monitor to display on
    #[arg(short = 'm', long = "monitor", value_name = "MONITOR")]
    monitor: Option<String>,

    /// Display a prompt
    #[arg(short = 'p', long = "prompt", value_name = "PROMPT")]
    prompt: Option<String>,

    /// Add menu font (can be specified multiple times for fallback fonts)
    #[arg(
        long = "font",
        alias = "fn",
        value_name = "FONT",
        action = ArgAction::Append,
        long_help = "Add menu font. Can be specified multiple times to give fallback fonts. \
            For example, --font Terminus --font 'Font Awesome' would draw everything \
            with Terminus, and fall back to Font Awesome for symbols.\n\
            If a glyph is not found in any of the supplied fonts, it will be provided \
            by the default font (:mono).\n\
            If a glyph is not found in any fonts, it will render as the no-character box."
    )]
    font: Vec<String>,

    /// Normal Background Color
    #[arg(long = "nb", value_name = "COLOR")]
    color_normal_background: Option<String>,

    /// Normal Foreground Color
    #[arg(long = "nf", value_name = "COLOR")]
    color_normal_foreground: Option<String>,

    /// Selected Background Color
    #[arg(long = "sb", value_name = "COLOR")]
    color_selected_background: Option<String>,

    /// Selected Foreground Color
    #[arg(long = "sf", value_name = "COLOR")]
    color_selected_foreground: Option<String>,

    /// Embed into window ID
    #[arg(short = 'w', long = "window", value_name = "ID")]
    window: Option<String>,

    /// Minimum menu height
    #[arg(
        long = "render_minheight",
        value_name = "PIXELS",
        long_help = "Minimum menu draw height. Normally, the menu height is decided by the font size, \
            however this option overrides that. Useful for getting things aligned with elements always \
            on screen, such as i3 statusbar."
    )]
    render_minheight: Option<String>,

    /// Draw input over the top of items when input exceeds the width of input box
    #[arg(long = "render_overrun")]
    render_overrun: bool,

    /// Expand input box when input exceeds its width, moving items out of the way
    #[arg(long = "render_flex")]
    render_flex: bool,

    /// Right align menu items
    #[arg(long = "render_rightalign")]
    render_rightalign: bool,

    /// Default size of input box (min, items, max, custom=WIDTH)
    #[arg(
        long = "render_default_width",
        value_name = "DEFAULT_WIDTH",
        long_help = "Default size of input box. Options are:\n\
            min          - input box remains as small as possible\n\
            items        - same size as the largest menu item (default)\n\
                           yields the most static layout\n\
            max          - only one menu item at a time is displayed, right aligned\n\
            custom=WIDTH - fixed width, percentage of total menu width\n\
                           ranges from 0 (min) to 100 (max)"
    )]
    render_default_width: Option<String>,

    /// Do not read from stdin
    #[arg(long = "nostdin")]
    nostdin: bool,

    /// Path to frecency history file (defaults to $XDG_CACHE_HOME/dmenu/frecency)
    #[arg(short = 'H', long = "history", value_name = "FILE")]
    history: Option<String>,

    /// Disable reading and writing frecency history
    #[arg(long = "no-history")]
    no_history: bool,

    /// Disable numbat expression evaluation fallback when no items match
    #[arg(long = "no-numbat")]
    no_numbat: bool,

    /// Disable Fish shell autocomplete and history autosuggestions in --run mode
    #[arg(long = "no-fish")]
    no_fish: bool,

    /// Run resident background launcher mode (default on Windows when stdin is a TTY)
    #[arg(long = "daemon")]
    daemon: bool,

    /// Show menu once and exit instead of running the background Win-key daemon
    #[arg(long = "once")]
    once: bool,

    /// Disable global bare-Win key hook in Windows daemon mode
    #[arg(long = "no-winkey")]
    no_winkey: bool,

    /// Built-in launcher mode (discover cached $PATH executables and spawn selection directly)
    #[arg(long = "run")]
    run: bool,

    /// Tmux session name for spawning --run shell commands (default "run")
    #[arg(long = "tmux-session", value_name = "SESSION")]
    tmux_session: Option<String>,

    /// Spawn all --run commands detached directly instead of inside a tmux session
    #[arg(long = "no-tmux")]
    no_tmux: bool,
}

fn normalized_args<I, T>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut out = Vec::new();
    if let Some(bin) = iter.next() {
        out.push(bin);
    }
    let mut after_double_dash = false;
    for arg in iter {
        if after_double_dash {
            out.push(arg);
            continue;
        }
        if let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    after_double_dash = true;
                    out.push(arg);
                }
                "-fn" => out.push("--fn".into()),
                "-nb" => out.push("--nb".into()),
                "-nf" => out.push("--nf".into()),
                "-sb" => out.push("--sb".into()),
                "-sf" => out.push("--sf".into()),
                "-bw" => out.push("--bw".into()),
                "-bc" => out.push("--bc".into()),
                "-sc" => out.push("--sc".into()),
                "-v" => out.push("-V".into()),
                _ => out.push(arg),
            }
        } else {
            out.push(arg);
        }
    }
    out
}

pub fn validate(config: &mut Config) -> CompResult<()> {
    validate_from(config, std::env::args_os())
}

pub fn validate_from<I, T>(config: &mut Config, args: I) -> CompResult<()>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let normalized = normalized_args(args);
    // Fast path: when invoked with no CLI flags (e.g. `dmenu_path | dmenu`),
    // skip constructing the clap parser.
    if normalized.len() <= 1 {
        return Ok(());
    }

    let cli = match Cli::try_parse_from(normalized) {
        Ok(cli) => cli,
        Err(err) => {
            let msg = err.to_string();
            let trimmed = msg.trim_end().to_owned();
            return match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => Die::stdout(trimmed),
                _ => Die::stderr(trimmed),
            };
        }
    };

    if cli.version > 2 {
        eprintln!("More than 2 version flags do nothing special");
    }
    if cli.version == 1 {
        return Die::stdout(format!("dmenu-rs {}", env!("CARGO_PKG_VERSION")));
    }
    if cli.version >= 2 {
        return Die::stdout(format!(
            "dmenu-rs {}\n{}",
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_DESCRIPTION"),
        ));
    }

    // bottom / center
    if cli.bottom {
        config.topbar = false;
        config.center = false;
    }
    if cli.no_center {
        config.center = false;
    }
    if cli.center {
        config.center = true;
    }

    // width
    if let Some(width) = &cli.width {
        config.window_width = parse_window_width(width)?;
    }

    // border_width
    if let Some(bw) = &cli.border_width {
        config.border_width = bw.parse::<u32>().map_err(|_| {
            Die::Stderr("--bw: Border width must be a non-negative integer".to_owned())
        })?;
        config.border_width_explicit = true;
    }

    // fast
    if cli.fast {
        config.fast = true;
    }

    // insensitive
    if cli.insensitive {
        config.case_sensitive = false;
    }

    // lines
    if let Some(lines) = &cli.lines {
        config.lines = lines
            .parse::<u32>()
            .map_err(|_| Die::Stderr("-l: Lines must be a non-negative integer".to_owned()))?;
    }

    // monitor
    if let Some(monitor) = &cli.monitor {
        config.mon = monitor
            .parse::<i32>()
            .map_err(|_| Die::Stderr("-m: Monitor must be a non-negative integer".to_owned()))?;
    }

    // prompt
    if let Some(prompt) = cli.prompt {
        config.prompt = prompt;
    }

    // font
    if !cli.font.is_empty() {
        let fallback = config.fontstrings.clone();
        let mut merged = Vec::new();
        for f in cli.font.into_iter().chain(fallback) {
            if !merged.contains(&f) {
                merged.push(f);
            }
        }
        config.fontstrings = merged;
    }

    // colors
    if let Some(color) = &cli.color_normal_background {
        config.set_color(SchemeNorm, ColBg, color, "--nb")?;
    }
    if let Some(color) = &cli.color_normal_foreground {
        config.set_color(SchemeNorm, ColFg, color, "--nf")?;
    }
    if let Some(color) = &cli.color_selected_background {
        config.set_color(SchemeSel, ColBg, color, "--sb")?;
        // Follow selected background for border color unless --bc is explicitly passed
        config.set_color(SchemeBorder, ColBg, color, "--sb")?;
    }
    if let Some(color) = &cli.color_border {
        config.set_color(SchemeBorder, ColBg, color, "--bc")?;
    }
    if let Some(color) = &cli.color_separator {
        config.set_color(SchemeBorder, ColFg, color, "--sc")?;
    }
    if let Some(color) = &cli.color_selected_foreground {
        config.set_color(SchemeSel, ColFg, color, "--sf")?;
    }

    // window
    if let Some(window) = &cli.window {
        config.embed = window.parse::<u64>().map_err(|_| {
            Die::Stderr("-w: Window ID must be a valid X window ID string".to_owned())
        })?;
    }

    // nostdin
    if cli.nostdin {
        config.nostdin = true;
    }

    // history
    if let Some(history) = cli.history {
        config.history_file = Some(PathBuf::from(history));
    }
    if cli.no_history {
        config.history_enabled = false;
    }

    // numbat
    if cli.no_numbat {
        config.numbat_enabled = false;
    }

    // fish autocomplete
    if cli.no_fish {
        config.fish_enabled = false;
    }

    // daemon / once / winkey
    if cli.daemon {
        config.daemon_mode = Some(true);
    }
    if cli.once {
        config.daemon_mode = Some(false);
    }
    if cli.no_winkey {
        config.grab_winkey = false;
    }
    if cli.run {
        config.run_mode = true;
    }
    if let Some(session) = &cli.tmux_session {
        let trimmed = session.trim();
        if trimmed.is_empty() {
            return Die::stderr("--tmux-session: Session name cannot be empty".to_owned());
        }
        config.tmux_session = Some(trimmed.to_owned());
    }
    if cli.no_tmux {
        config.tmux_session = None;
    }

    // render_minheight
    if let Some(minheight) = &cli.render_minheight {
        config.render_minheight = minheight.parse::<u32>().map_err(|_| {
            Die::Stderr("--render_minheight: Height must be an integer number of pixels".to_owned())
        })?;
    }

    // render_overrun
    if cli.render_overrun {
        config.render_overrun = true;
        config.render_flex = true;
    }

    // render_flex
    if cli.render_flex {
        config.render_flex = true;
    }

    // render_rightalign
    if cli.render_rightalign {
        config.render_rightalign = true;
    }

    // render_default_width
    if let Some(arg) = &cli.render_default_width {
        if !arg.contains('=') {
            config.render_default_width = match arg.as_str() {
                "min" => DefaultWidth::Min,
                "items" => DefaultWidth::Items,
                "max" => {
                    config.render_rightalign = true;
                    DefaultWidth::Max
                }
                _ => return Die::stderr("--render_default_width: invalid argument".to_owned()),
            };
        } else {
            let parts: Vec<&str> = arg.split('=').collect();
            if parts.len() != 2 || parts[0] != "custom" {
                return Die::stderr(
                    "Incorrect format for --render_default_width, see help for details".to_owned(),
                );
            }
            let width = parts[1].parse::<u8>().map_err(|_| {
                Die::Stderr(
                    "--render_default_width: custom width must be a positive integer".to_owned(),
                )
            })?;
            if width > 100 {
                return Die::stderr(
                    "--render_default_width: custom width must be a positive integer".to_owned(),
                );
            }
            config.render_default_width = DefaultWidth::Custom(width);
        }
    }

    Ok(())
}

pub fn parse_window_width(raw: &str) -> CompResult<WindowWidth> {
    let trimmed = raw.trim();
    if let Some(pct) = trimmed.strip_suffix('%') {
        let v = pct.parse::<u8>().map_err(|_| {
            Die::Stderr("--width: Percentage width must be an integer between 1 and 100".to_owned())
        })?;
        if v == 0 || v > 100 {
            return Die::stderr("--width: Percentage width must be between 1% and 100%".to_owned());
        }
        Ok(WindowWidth::Percent(v))
    } else {
        let v = trimmed.parse::<u32>().map_err(|_| {
            Die::Stderr(
                "--width: Width must be a positive pixel integer or percentage (e.g. 20%)"
                    .to_owned(),
            )
        })?;
        if v == 0 {
            return Die::stderr("--width: Pixel width must be positive".to_owned());
        }
        Ok(WindowWidth::Pixels(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_window_width_accepts_percent_and_pixels() {
        assert_eq!(parse_window_width("20%").unwrap(), WindowWidth::Percent(20));
        assert_eq!(
            parse_window_width("100%").unwrap(),
            WindowWidth::Percent(100)
        );
        assert_eq!(parse_window_width("400").unwrap(), WindowWidth::Pixels(400));
        assert!(parse_window_width("0%").is_err());
        assert!(parse_window_width("101%").is_err());
        assert!(parse_window_width("0").is_err());
        assert!(parse_window_width("abc").is_err());
    }

    #[test]
    fn validate_from_empty_args_keeps_defaults() {
        let mut cfg = Config::default();
        validate_from(&mut cfg, ["dmenu"]).unwrap();
        assert!(cfg.center);
        assert!(cfg.topbar);
        assert!(cfg.case_sensitive);
    }

    #[test]
    fn validate_from_parses_single_dash_dmenu_flags_and_colors() {
        let mut cfg = Config::default();
        validate_from(
            &mut cfg,
            [
                "dmenu", "-b", "-i", "-l", "12", "-p", "run:", "-fn", "Inter", "-fn", "Mono",
                "-nb", "#112233", "-nf", "#445566", "-sb", "#778899", "-sf", "#aabbcc", "-bw", "3",
                "-bc", "#010203", "-sc", "#040506", "-W", "40%",
            ],
        )
        .unwrap();
        assert!(!cfg.topbar);
        assert!(!cfg.center);
        assert!(!cfg.case_sensitive);
        assert_eq!(cfg.lines, 12);
        assert_eq!(cfg.prompt, "run:");
        assert_eq!(cfg.fontstrings[0], "Inter");
        assert_eq!(cfg.fontstrings[1], "Mono");
        assert_eq!(cfg.border_width, 3);
        assert!(cfg.border_width_explicit);
        assert_eq!(cfg.window_width, WindowWidth::Percent(40));
    }

    #[test]
    fn validate_from_handles_version_and_run_flags() {
        let mut cfg = Config::default();
        let err = validate_from(&mut cfg, ["dmenu", "-v"]).unwrap_err();
        match err {
            Die::Stdout(msg) => assert!(msg.starts_with("dmenu-rs ")),
            Die::Stderr(msg) => panic!("expected stdout version, got stderr: {msg}"),
        }

        let mut cfg2 = Config::default();
        validate_from(
            &mut cfg2,
            [
                "dmenu",
                "--run",
                "--no-history",
                "--no-numbat",
                "--no-fish",
                "--tmux-session",
                "work",
                "--render_default_width",
                "custom=50",
            ],
        )
        .unwrap();
        assert!(cfg2.run_mode);
        assert!(!cfg2.history_enabled);
        assert!(!cfg2.numbat_enabled);
        assert!(!cfg2.fish_enabled);
        assert_eq!(cfg2.tmux_session.as_deref(), Some("work"));
        assert_eq!(cfg2.render_default_width, DefaultWidth::Custom(50));
    }

    #[test]
    fn validate_from_rejects_invalid_values() {
        let mut cfg = Config::default();
        assert!(matches!(
            validate_from(&mut cfg, ["dmenu", "-l", "notanumber"]),
            Err(Die::Stderr(_))
        ));
        assert!(matches!(
            validate_from(&mut cfg, ["dmenu", "--tmux-session", "   "]),
            Err(Die::Stderr(_))
        ));
        assert!(matches!(
            validate_from(&mut cfg, ["dmenu", "--render_default_width", "custom=101"]),
            Err(Die::Stderr(_))
        ));
    }
}
