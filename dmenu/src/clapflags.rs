use clap::{App, ArgMatches};
use itertools::Itertools;
use regex::RegexBuilder;
use std::path::PathBuf;
use yaml_rust::yaml::Yaml;

use crate::config::{Clrs::*, Config, DefaultWidth, Schemes::*, WindowWidth};
use crate::result::*;

fn normalized_args() -> Vec<std::ffi::OsString> {
    let mut args = std::env::args_os();
    let mut out = Vec::new();
    if let Some(bin) = args.next() {
        out.push(bin);
    }
    let mut after_double_dash = false;
    for arg in args {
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

lazy_static::lazy_static! {
    static ref YAML: Yaml = {
        let rendered = include_str!("cli_base.yml").replace("$VERSION", env!("CARGO_PKG_VERSION"));
        clap::YamlLoader::load_from_str(&rendered)
            .expect("failed to load YAML file")
            .pop()
            .unwrap()
        };
    pub static ref CLAP_FLAGS: ArgMatches<'static> = App::from_yaml(&YAML).get_matches_from(normalized_args());
}

pub fn validate(config: &mut Config) -> CompResult<()> {
    if CLAP_FLAGS.occurrences_of("version") > 2 {
        eprintln!("More than 2 version flags do nothing special");
    }
    if CLAP_FLAGS.occurrences_of("version") == 1 {
        return Die::stdout(format!("dmenu-rs {}", env!("CARGO_PKG_VERSION")));
    }
    if CLAP_FLAGS.occurrences_of("version") >= 2 {
        let plugins = option_env!("PLUGINS").unwrap_or("");
        if plugins.len() == 0 {
            return Die::stdout(format!(
                "dmenu-rs {}\n\
					Compiled with rustc {}\n\
					Compiled without plugins",
                env!("CARGO_PKG_VERSION"),
                rustc_version_runtime::version(),
            ));
        } else {
            return Die::stdout(format!(
                "dmenu-rs {}\n\
					Compiled with rustc {}\n\
					Compiled with plugins:\n\
					{}",
                env!("CARGO_PKG_VERSION"),
                rustc_version_runtime::version(),
                plugins.split(" ").map(|p| format!("- {}", p)).join("\n"),
            ));
        }
    }

    let color_regex = RegexBuilder::new("^#([A-Fa-f0-9]{6}|[A-Fa-f0-9]{3})\0$")
        .case_insensitive(true)
        .build()
        .map_err(|_| Die::Stderr("Could not build regex".to_owned()))?;

    // bottom / center
    if CLAP_FLAGS.occurrences_of("bottom") >= 1 {
        config.topbar = false;
        config.center = false;
    }
    if CLAP_FLAGS.occurrences_of("no_center") >= 1 {
        config.center = false;
    }
    if CLAP_FLAGS.occurrences_of("center") >= 1 {
        config.center = true;
    }

    // width
    if let Some(width) = CLAP_FLAGS.value_of("width") {
        config.window_width = parse_window_width(width)?;
    }

    // border_width
    if let Some(bw) = CLAP_FLAGS.value_of("border_width") {
        config.border_width = bw
            .parse::<u32>()
            .map_err(|_| Die::Stderr("--bw: Border width must be a non-negative integer".to_owned()))?;
        config.border_width_explicit = true;
    }

    // fast
    if CLAP_FLAGS.occurrences_of("fast") == 1 {
        config.fast = true;
    }

    // insensitive
    if CLAP_FLAGS.occurrences_of("insensitive") == 1 {
        config.case_sensitive = false;
    }

    // lines
    if let Some(lines) = CLAP_FLAGS.value_of("lines") {
        config.lines = lines
            .parse::<u32>()
            .map_err(|_| Die::Stderr("-l: Lines must be a non-negaitve integer".to_owned()))?;
    }

    // monitor
    if let Some(monitor) = CLAP_FLAGS.value_of("monitor") {
        config.mon = monitor
            .parse::<i32>()
            .map_err(|_| Die::Stderr("-m: Monitor must be a non-negaitve integer".to_owned()))?;
    }

    // prompt
    if let Some(prompt) = CLAP_FLAGS.value_of("prompt") {
        config.prompt = prompt.to_string();
    }

    // font
    if let Some(fonts) = CLAP_FLAGS.values_of("font") {
        let default = config.fontstrings.pop().unwrap();
        config.fontstrings = fonts.map(|f| f.to_string()).collect();
        config.fontstrings.push(default);
    }

    // color_normal_background
    if let Some(color) = CLAP_FLAGS.value_of("color_normal_background") {
        let mut color = color.to_string();
        color.push('\0');
        color_regex.find_iter(&color).nth(0).ok_or(Die::Stderr(
            "--nb: Color must be in hex format (#123456 or #123)".to_owned(),
        ))?;
        config.colors[SchemeNorm as usize][ColBg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
    }

    // color_normal_foreground
    if let Some(color) = CLAP_FLAGS.value_of("color_normal_foreground") {
        let mut color = color.to_string();
        color.push('\0');
        color_regex.find_iter(&color).nth(0).ok_or(Die::Stderr(
            "--nf: Color must be in hex format (#123456 or #123)".to_owned(),
        ))?;
        config.colors[SchemeNorm as usize][ColFg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
    }

    // color_selected_background
    if let Some(color) = CLAP_FLAGS.value_of("color_selected_background") {
        let mut color = color.to_string();
        color.push('\0');
        color_regex.find_iter(&color).nth(0).ok_or(Die::Stderr(
            "--sb: Color must be in hex format (#123456 or #123)".to_owned(),
        ))?;
        config.colors[SchemeSel as usize][ColBg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
        // Follow selected background for border color unless --bc is explicitly passed
        config.colors[SchemeBorder as usize][ColBg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
    }

    // color_border
    if let Some(color) = CLAP_FLAGS.value_of("color_border") {
        let mut color = color.to_string();
        color.push('\0');
        color_regex.find_iter(&color).nth(0).ok_or(Die::Stderr(
            "--bc: Color must be in hex format (#123456 or #123)".to_owned(),
        ))?;
        config.colors[SchemeBorder as usize][ColBg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
    }

    // color_separator
    if let Some(color) = CLAP_FLAGS.value_of("color_separator") {
        let mut color = color.to_string();
        color.push('\0');
        color_regex.find_iter(&color).nth(0).ok_or(Die::Stderr(
            "--sc: Color must be in hex format (#123456 or #123)".to_owned(),
        ))?;
        config.colors[SchemeBorder as usize][ColFg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
    }

    // color_selected_foreground
    if let Some(color) = CLAP_FLAGS.value_of("color_selected_foreground") {
        let mut color = color.to_string();
        color.push('\0');
        color_regex.find_iter(&color).nth(0).ok_or(Die::Stderr(
            "--sf: Color must be in hex format (#123456 or #123)".to_owned(),
        ))?;
        config.colors[SchemeSel as usize][ColFg as usize][..color.len()]
            .copy_from_slice(color.as_bytes());
    }

    // window
    if let Some(window) = CLAP_FLAGS.value_of("window") {
        config.embed = window.parse::<u64>().map_err(|_| {
            Die::Stderr("-w: Window ID must be a valid X window ID string".to_owned())
        })?;
    }

    // nostdin
    if CLAP_FLAGS.occurrences_of("nostdin") == 1 {
        config.nostdin = true;
    }

    // history
    if let Some(history) = CLAP_FLAGS.value_of("history") {
        config.history_file = Some(PathBuf::from(history));
    }

    // no_history
    if CLAP_FLAGS.occurrences_of("no_history") >= 1 {
        config.history_enabled = false;
    }

    // no_numbat
    if CLAP_FLAGS.occurrences_of("no_numbat") >= 1 {
        config.numbat_enabled = false;
    }

    // render_minheight
    if let Some(minheight) = CLAP_FLAGS.value_of("render_minheight") {
        config.render_minheight = minheight.parse::<u32>().map_err(|_| {
            Die::Stderr(
                "--render_minheight: Height must be an integet number of \
				  pixels"
                    .to_owned(),
            )
        })?;
    }

    // render_overrun
    if CLAP_FLAGS.occurrences_of("render_overrun") == 1 {
        config.render_overrun = true;
        config.render_flex = true;
    }

    // render_flex
    if CLAP_FLAGS.occurrences_of("render_flex") == 1 {
        config.render_flex = true;
    }

    // render_rightalign
    if CLAP_FLAGS.occurrences_of("render_rightalign") == 1 {
        config.render_rightalign = true;
    }

    // render_default_width
    if let Some(arg) = CLAP_FLAGS.value_of("render_default_width") {
        if !arg.contains("=") {
            config.render_default_width = match arg {
                "min" => DefaultWidth::Min,
                "items" => DefaultWidth::Items,
                "max" => {
                    config.render_rightalign = true;
                    DefaultWidth::Max
                }
                _ => return Die::stderr("--render_default_width: invalid arguement".to_owned()),
            }
        } else {
            let vec: Vec<&str> = arg.split("=").collect();
            if vec.len() != 2 || (vec.len() > 0 && vec[0] != "custom") {
                return Die::stderr(
                    "Incorrect format for --render_default_width, \
				    see help for details"
                        .to_owned(),
                );
            }
            let width = vec[1].parse::<u8>();
            if width.is_err() || *width.as_ref().unwrap() > 100 {
                return Die::stderr(
                    "--render_default_width: custom width \
				      must be a positive integer"
                        .to_owned(),
                );
            }
            config.render_default_width = DefaultWidth::Custom(width.unwrap());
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
            return Die::stderr(
                "--width: Percentage width must be between 1% and 100%".to_owned(),
            );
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
        assert_eq!(parse_window_width("100%").unwrap(), WindowWidth::Percent(100));
        assert_eq!(parse_window_width("400").unwrap(), WindowWidth::Pixels(400));
        assert!(parse_window_width("0%").is_err());
        assert!(parse_window_width("101%").is_err());
        assert!(parse_window_width("0").is_err());
        assert!(parse_window_width("abc").is_err());
    }
}
