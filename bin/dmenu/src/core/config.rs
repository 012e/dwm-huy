use std::path::PathBuf;

use crate::core::result::{CompResult, Die};

/// Resolved 24-bit RGB color (0x00RRGGBB).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Pack as `0x00RRGGBB`, matching standard 32-bit XRGB framebuffers on Linux & Windows.
    #[inline]
    pub const fn to_xrgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// Linearly blend `self` (`weight_self_pct`%) with `other` (`100 - weight_self_pct`%).
    #[inline]
    pub const fn blend(self, other: RgbColor, weight_self_pct: u16) -> RgbColor {
        let w1 = if weight_self_pct > 100 {
            100
        } else {
            weight_self_pct
        };
        let w2 = 100 - w1;
        Self {
            r: ((self.r as u16 * w1 + other.r as u16 * w2) / 100) as u8,
            g: ((self.g as u16 * w1 + other.g as u16 * w2) / 100) as u8,
            b: ((self.b as u16 * w1 + other.b as u16 * w2) / 100) as u8,
        }
    }

    /// Parse `#RGB` or `#RRGGBB` hex string (tolerating optional trailing NUL).
    pub fn parse_hex(raw: &str) -> Result<Self, String> {
        let s = raw.trim_end_matches('\0');
        let hex = s
            .strip_prefix('#')
            .ok_or_else(|| format!("Color must start with '#': {}", s))?;
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16)
                    .map_err(|_| format!("Invalid hex color: {}", s))?;
                let g = u8::from_str_radix(&hex[1..2], 16)
                    .map_err(|_| format!("Invalid hex color: {}", s))?;
                let b = u8::from_str_radix(&hex[2..3], 16)
                    .map_err(|_| format!("Invalid hex color: {}", s))?;
                Ok(Self::new(r * 17, g * 17, b * 17))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16)
                    .map_err(|_| format!("Invalid hex color: {}", s))?;
                let g = u8::from_str_radix(&hex[2..4], 16)
                    .map_err(|_| format!("Invalid hex color: {}", s))?;
                let b = u8::from_str_radix(&hex[4..6], 16)
                    .map_err(|_| format!("Invalid hex color: {}", s))?;
                Ok(Self::new(r, g, b))
            }
            _ => Err(format!("Color must be #RGB or #RRGGBB: {}", s)),
        }
    }
}

/// Foreground / background color pair for a scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorPair {
    pub fg: RgbColor,
    pub bg: RgbColor,
}

impl ColorPair {
    pub const fn new(fg: RgbColor, bg: RgbColor) -> Self {
        Self { fg, bg }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
#[repr(usize)]
pub enum Schemes {
    SchemeNorm = 0,
    SchemeSel = 1,
    SchemeOut = 2,
    SchemeBorder = 3,
}

pub const SCHEME_COUNT: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clrs {
    ColFg,
    ColBg,
}

pub use Clrs::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowWidth {
    Percent(u8),
    Pixels(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultWidth {
    Min,
    Items,
    Max,
    Custom(u8),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub lines: u32,
    pub topbar: bool,
    pub center: bool,
    pub window_width: WindowWidth,
    pub border_width: u32,
    pub border_width_explicit: bool,
    pub separator_height: u32,
    pub item_spacing: u32,
    pub prompt: String,
    pub fontstrings: Vec<String>,
    pub fast: bool,
    pub embed: u64,
    pub case_sensitive: bool,
    pub mon: i32,
    pub schemes: [ColorPair; SCHEME_COUNT],
    pub render_minheight: u32,
    pub render_overrun: bool,
    pub render_flex: bool,
    pub render_rightalign: bool,
    pub render_default_width: DefaultWidth,
    pub nostdin: bool,
    pub history_file: Option<PathBuf>,
    pub history_enabled: bool,
    pub numbat_enabled: bool,
    pub fish_enabled: bool,
    /// `Some(true)` forces resident daemon mode, `Some(false)` forces one-shot mode,
    /// `None` uses the platform default (resident Win-key daemon on Windows when stdin is a TTY,
    /// one-shot on Linux).
    pub daemon_mode: Option<bool>,
    /// Whether to install the global bare-Win key hook in Windows daemon mode.
    pub grab_winkey: bool,
    /// Built-in launcher mode on Unix: discover cached `$PATH` executables and spawn the
    /// selected command directly without `dmenu_run` / `dmenu_path` shell scripts.
    pub run_mode: bool,
    /// Optional tmux session name for spawning `--run` shell commands on Unix (default: `"run"`).
    /// Plain standalone executables are always spawned detached directly; shell commands/pipelines
    /// run in this tmux session when set (falling back to detached if `None` or `tmux` fails).
    pub tmux_session: Option<String>,
}

impl Config {
    pub fn scheme(&self, s: Schemes) -> ColorPair {
        self.schemes[s as usize]
    }

    pub fn set_color(
        &mut self,
        scheme: Schemes,
        slot: Clrs,
        hex: &str,
        flag: &str,
    ) -> CompResult<()> {
        let color = RgbColor::parse_hex(hex).map_err(|_| {
            Die::Stderr(format!(
                "{}: Color must be in hex format (#123456 or #123)",
                flag
            ))
        })?;
        match slot {
            ColFg => self.schemes[scheme as usize].fg = color,
            ColBg => self.schemes[scheme as usize].bg = color,
        }
        Ok(())
    }
}

pub struct ConfigDefault;

impl ConfigDefault {
    pub fn lines() -> u32 {
        10
    }
    pub fn topbar() -> bool {
        true
    }
    pub fn center() -> bool {
        true
    }
    pub fn window_width() -> WindowWidth {
        WindowWidth::Percent(40)
    }
    pub fn border_width() -> u32 {
        3
    }
    pub fn separator_height() -> u32 {
        2
    }
    pub fn item_spacing() -> u32 {
        2
    }
    pub fn prompt() -> String {
        String::new()
    }
    pub fn fontstrings() -> Vec<String> {
        #[cfg(target_os = "windows")]
        {
            vec![
                "Iosevka Nerd Font:size=20".to_owned(),
                "Segoe UI:size=18".to_owned(),
                "Consolas:size=18".to_owned(),
            ]
        }
        #[cfg(not(target_os = "windows"))]
        {
            vec!["Iosevka Nerd Font:size=20".to_owned()]
        }
    }
    pub fn fast() -> bool {
        false
    }
    pub fn embed() -> u64 {
        0
    }
    pub fn case_sensitive() -> bool {
        true
    }
    pub fn mon() -> i32 {
        -1
    }
    pub fn schemes() -> [ColorPair; SCHEME_COUNT] {
        [
            // SchemeNorm: fg #eeeeee, bg #222222
            ColorPair::new(
                RgbColor::new(0xee, 0xee, 0xee),
                RgbColor::new(0x22, 0x22, 0x22),
            ),
            // SchemeSel: fg #eeeeee, bg #005577
            ColorPair::new(
                RgbColor::new(0xee, 0xee, 0xee),
                RgbColor::new(0x00, 0x55, 0x77),
            ),
            // SchemeOut: fg #000000, bg #00ffff
            ColorPair::new(
                RgbColor::new(0x00, 0x00, 0x00),
                RgbColor::new(0x00, 0xff, 0xff),
            ),
            // SchemeBorder: fg = separator (#225577), bg = outer border (#005577)
            ColorPair::new(
                RgbColor::new(0x22, 0x55, 0x77),
                RgbColor::new(0x00, 0x55, 0x77),
            ),
        ]
    }
    pub fn nostdin() -> bool {
        false
    }
    pub fn render_minheight() -> u32 {
        4
    }
    pub fn render_overrun() -> bool {
        false
    }
    pub fn render_flex() -> bool {
        false
    }
    pub fn render_rightalign() -> bool {
        false
    }
    pub fn render_default_width() -> DefaultWidth {
        DefaultWidth::Items
    }
    pub fn history_file() -> Option<PathBuf> {
        None
    }
    pub fn history_enabled() -> bool {
        true
    }
    pub fn numbat_enabled() -> bool {
        true
    }
    pub fn fish_enabled() -> bool {
        cfg!(unix)
    }
    pub fn grab_winkey() -> bool {
        true
    }
    pub fn run_mode() -> bool {
        false
    }
    pub fn tmux_session() -> Option<String> {
        if cfg!(unix) {
            Some("run".to_owned())
        } else {
            None
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lines: ConfigDefault::lines(),
            topbar: ConfigDefault::topbar(),
            center: ConfigDefault::center(),
            window_width: ConfigDefault::window_width(),
            border_width: ConfigDefault::border_width(),
            border_width_explicit: false,
            separator_height: ConfigDefault::separator_height(),
            item_spacing: ConfigDefault::item_spacing(),
            prompt: ConfigDefault::prompt(),
            fontstrings: ConfigDefault::fontstrings(),
            fast: ConfigDefault::fast(),
            embed: ConfigDefault::embed(),
            case_sensitive: ConfigDefault::case_sensitive(),
            mon: ConfigDefault::mon(),
            schemes: ConfigDefault::schemes(),
            render_minheight: ConfigDefault::render_minheight(),
            render_overrun: ConfigDefault::render_overrun(),
            render_flex: ConfigDefault::render_flex(),
            render_rightalign: ConfigDefault::render_rightalign(),
            render_default_width: ConfigDefault::render_default_width(),
            nostdin: ConfigDefault::nostdin(),
            history_file: ConfigDefault::history_file(),
            history_enabled: ConfigDefault::history_enabled(),
            numbat_enabled: ConfigDefault::numbat_enabled(),
            fish_enabled: ConfigDefault::fish_enabled(),
            daemon_mode: None,
            grab_winkey: ConfigDefault::grab_winkey(),
            run_mode: ConfigDefault::run_mode(),
            tmux_session: ConfigDefault::tmux_session(),
        }
    }
}

/// Cross-platform cache directory for dmenu (`$XDG_CACHE_HOME/dmenu`, `%LOCALAPPDATA%\dmenu`,
/// `$HOME/.cache/dmenu`, or `%USERPROFILE%\.cache\dmenu`).
pub fn default_cache_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("dmenu"));
        }
    }
    #[cfg(target_os = "windows")]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        if !local_app_data.is_empty() {
            return Some(PathBuf::from(local_app_data).join("dmenu"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".cache").join("dmenu"));
        }
    }
    #[cfg(target_os = "windows")]
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.is_empty() {
            return Some(PathBuf::from(profile).join(".cache").join("dmenu"));
        }
    }
    None
}

/// Atomically replace `dst` with `tmp`, working around Windows `fs::rename` refusing to overwrite.
pub fn replace_file(tmp: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    match std::fs::rename(tmp, dst) {
        Ok(()) => Ok(()),
        #[cfg(target_os = "windows")]
        Err(_) => {
            let _ = std::fs::remove_file(dst);
            std::fs::rename(tmp, dst)
        }
        #[cfg(not(target_os = "windows"))]
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_full_hex_colors() {
        assert_eq!(
            RgbColor::parse_hex("#222222").unwrap(),
            RgbColor::new(0x22, 0x22, 0x22)
        );
        assert_eq!(
            RgbColor::parse_hex("#05f").unwrap(),
            RgbColor::new(0x00, 0x55, 0xff)
        );
        assert_eq!(
            RgbColor::parse_hex("#005577\0").unwrap(),
            RgbColor::new(0x00, 0x55, 0x77)
        );
        assert!(RgbColor::parse_hex("005577").is_err());
        assert!(RgbColor::parse_hex("#12345").is_err());
    }
}
