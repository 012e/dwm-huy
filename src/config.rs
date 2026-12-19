//! User configuration (appearance, fonts, colors, tags, rules, keybinds, buttons).
//!
//! Provides default `dwm-huy` configuration while allowing custom [`Config`] instances
//! to be constructed for testing.

pub use dwm_theme::{
    COL_BORDER, COL_CYAN, COL_GRAY1, COL_GRAY2, COL_GRAY3, COL_GRAY4, DMENU_FONT, FONTS,
    NORM_COLORS, SEL_COLORS,
};

use crate::autostart::AutostartConfig;
use crate::types::{
    Action, ButtonBind, ClickTarget, FloatGeom, KeyBind, LayoutKind, Rule, Scratchpad,
};
use crate::x11::KeySym;
use crate::x11::consts::*;

pub const BORDER_PX: i32 = 1;
pub const SNAP: i32 = 32;

pub const SYSTRAY_PINNING: usize = 0;
pub const SYSTRAY_ON_LEFT: bool = false;
pub const SYSTRAY_SPACING: i32 = 2;
pub const SYSTRAY_PINNING_FAIL_FIRST: bool = true;
pub const SHOW_SYSTRAY: bool = true;

pub const SHOW_BAR: bool = true;
pub const TOP_BAR: bool = true;

pub const FILE_MANAGER: &str = "thunar";
pub const KSNIP: &str = "ksnip";
pub const FLOATY_TMUX_SESSION: &str = "floaty";

pub const STICKY_ICON: &[(i32, i32)] = &[(0, 0), (4, 0), (4, 8), (2, 6), (0, 8), (0, 0)];
pub const STICKY_ICON_BB: (i32, i32) = (4, 8);

pub const TAGS: &[&str] = &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
pub const TAG_LAYOUTS: &[LayoutKind] = &[
    LayoutKind::Monocle,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
    LayoutKind::Tile,
];

pub const MFACT: f64 = 0.55;
pub const NMASTER: i32 = 1;
pub const RESIZE_HINTS: bool = true;
pub const LOCK_FULLSCREEN: bool = true;
pub const REFRESH_RATE: u64 = 120;

pub const MODKEY: u32 = MOD4_MASK;

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn tag_keys(modkey: u32, keysym: KeySym, tag_idx: usize) -> [KeyBind; 4] {
    let mask = 1u32 << (tag_idx as u32);
    [
        KeyBind {
            modifier: modkey,
            keysym,
            action: Action::View(mask),
        },
        KeyBind {
            modifier: modkey | CONTROL_MASK,
            keysym,
            action: Action::ToggleView(mask),
        },
        KeyBind {
            modifier: modkey | SHIFT_MASK,
            keysym,
            action: Action::Tag(mask),
        },
        KeyBind {
            modifier: modkey | CONTROL_MASK | SHIFT_MASK,
            keysym,
            action: Action::ToggleTag(mask),
        },
    ]
}

/// Complete runtime configuration for [`crate::wm::WindowManager`].
#[derive(Debug, Clone)]
pub struct Config {
    pub borderpx: i32,
    pub snap: i32,
    pub systray_pinning: usize,
    pub systray_on_left: bool,
    pub systray_spacing: i32,
    pub systray_pinning_fail_first: bool,
    pub show_systray: bool,
    pub showbar: bool,
    pub topbar: bool,
    pub fonts: Vec<String>,
    pub dmenufont: String,
    pub norm_colors: (String, String, String),
    pub sel_colors: (String, String, String),
    pub scratchpads: Vec<Scratchpad>,
    pub sticky_icon: Vec<(i32, i32)>,
    pub sticky_icon_bb: (i32, i32),
    pub tags: Vec<String>,
    pub taglayouts: Vec<LayoutKind>,
    pub rules: Vec<Rule>,
    pub mfact: f64,
    pub nmaster: i32,
    pub resizehints: bool,
    pub lockfullscreen: bool,
    pub refreshrate: u64,
    pub modkey: u32,
    pub keys: Vec<KeyBind>,
    pub buttons: Vec<ButtonBind>,
    pub autostart: AutostartConfig,
}

impl Config {
    /// Total number of tag bits (regular tags + scratchpad tags).
    #[inline]
    pub fn num_tags(&self) -> usize {
        self.tags.len() + self.scratchpads.len()
    }

    /// Bitmask covering all valid regular + scratchpad tags.
    #[inline]
    pub fn tag_mask(&self) -> u32 {
        let n = self.num_tags();
        if n >= 32 {
            u32::MAX
        } else {
            (1u32 << (n as u32)) - 1
        }
    }

    /// Bitmask for scratchpad index `i` (returns `0` if the bit index exceeds `u32`).
    #[inline]
    pub fn sp_tag(&self, i: usize) -> u32 {
        let shift = self.tags.len().saturating_add(i);
        u32::try_from(shift)
            .ok()
            .and_then(|s| 1u32.checked_shl(s))
            .unwrap_or(0)
    }

    /// Bitmask covering all scratchpad tags (returns `0` if shifted past `u32`).
    #[inline]
    pub fn sp_tag_mask(&self) -> u32 {
        if self.scratchpads.is_empty() {
            return 0;
        }
        let sp_bits = u32::try_from(self.scratchpads.len())
            .ok()
            .and_then(|n| 1u32.checked_shl(n))
            .map_or(u32::MAX, |v| v - 1);
        u32::try_from(self.tags.len())
            .ok()
            .and_then(|s| sp_bits.checked_shl(s))
            .unwrap_or(0)
    }

    /// Build `dmenu --run` argv for monitor `mon_num`.
    pub fn dmenu_cmd(&self, mon_num: i32) -> Vec<String> {
        vec![
            "dmenu".to_string(),
            "-m".to_string(),
            mon_num.to_string(),
            "--run".to_string(),
            "--tmux-session".to_string(),
            FLOATY_TMUX_SESSION.to_string(),
            "-fn".to_string(),
            self.dmenufont.clone(),
            "-nb".to_string(),
            self.norm_colors.1.clone(),
            "-nf".to_string(),
            self.sel_colors.0.clone(),
            "-sb".to_string(),
            self.sel_colors.1.clone(),
            "-sf".to_string(),
            self.sel_colors.0.clone(),
            "-p".to_string(),
            "bin:".to_string(),
        ]
    }
}

impl Default for Config {
    fn default() -> Self {
        let tags = svec(TAGS);
        let scratchpads = vec![
            Scratchpad {
                name: FILE_MANAGER.to_string(),
                cmd: svec(&[FILE_MANAGER]),
            },
            Scratchpad {
                name: "ghostty".to_string(),
                cmd: vec![
                    "ghostty".to_string(),
                    format!("--initial-command=tmux new -A -s {FLOATY_TMUX_SESSION}"),
                    "--x11-instance-name=floatyghostty".to_string(),
                ],
            },
            Scratchpad {
                name: KSNIP.to_string(),
                cmd: svec(&[KSNIP]),
            },
        ];

        let sp0 = 1u32 << (tags.len() as u32);
        let sp1 = (1u32 << (tags.len() as u32)) << 1;

        let rules = vec![
            Rule {
                cls: Some("Gimp".to_string()),
                instance_name: None,
                title: None,
                tags: 0,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::Fixed {
                    x: 50,
                    y: 50,
                    w: 500,
                    h: 500,
                },
                float_border_px: 5,
            },
            Rule {
                cls: Some("Pavucontrol".to_string()),
                instance_name: None,
                title: None,
                tags: 0,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::Fixed {
                    x: 50,
                    y: 50,
                    w: 500,
                    h: 300,
                },
                float_border_px: 3,
            },
            Rule {
                cls: Some("copyq".to_string()),
                instance_name: None,
                title: None,
                tags: 0,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::CenteredFraction {
                    w_frac: 0.5,
                    h_frac: 0.5,
                },
                float_border_px: 3,
            },
            Rule {
                cls: Some("ksnip".to_string()),
                instance_name: None,
                title: None,
                tags: 0,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::CenteredFraction {
                    w_frac: 0.5,
                    h_frac: 0.5,
                },
                float_border_px: 3,
            },
            Rule {
                cls: Some("Thunar".to_string()),
                instance_name: None,
                title: None,
                tags: 0,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::CenteredFraction {
                    w_frac: 0.8,
                    h_frac: 0.8,
                },
                float_border_px: 3,
            },
            Rule {
                cls: None,
                instance_name: Some(FILE_MANAGER.to_string()),
                title: None,
                tags: sp0,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::CenteredFraction {
                    w_frac: 0.8,
                    h_frac: 0.8,
                },
                float_border_px: 3,
            },
            Rule {
                cls: None,
                instance_name: Some("floatyghostty".to_string()),
                title: None,
                tags: sp1,
                is_floating: true,
                monitor: -1,
                float_geom: FloatGeom::CenteredFraction {
                    w_frac: 0.8,
                    h_frac: 0.8,
                },
                float_border_px: 3,
            },
            Rule {
                cls: Some("firefox".to_string()),
                instance_name: None,
                title: None,
                tags: 1 << 0,
                is_floating: false,
                monitor: -1,
                float_geom: FloatGeom::None,
                float_border_px: 3,
            },
            Rule {
                cls: Some("jetbrains-idea-ce".to_string()),
                instance_name: None,
                title: None,
                tags: 1 << 0,
                is_floating: false,
                monitor: -1,
                float_geom: FloatGeom::None,
                float_border_px: 3,
            },
            Rule {
                cls: Some("jetbrains-toolbox".to_string()),
                instance_name: None,
                title: None,
                tags: 2,
                is_floating: false,
                monitor: -1,
                float_geom: FloatGeom::None,
                float_border_px: 3,
            },
            Rule {
                cls: Some("jetbrains-rider".to_string()),
                instance_name: None,
                title: None,
                tags: 2,
                is_floating: false,
                monitor: -1,
                float_geom: FloatGeom::None,
                float_border_px: 3,
            },
            Rule {
                cls: Some("Google-chrome".to_string()),
                instance_name: None,
                title: None,
                tags: 1 << 0,
                is_floating: false,
                monitor: -1,
                float_geom: FloatGeom::None,
                float_border_px: 3,
            },
            Rule {
                cls: Some("thunderbird".to_string()),
                instance_name: None,
                title: None,
                tags: 1 << 9,
                is_floating: false,
                monitor: -1,
                float_geom: FloatGeom::None,
                float_border_px: 3,
            },
        ];

        let rofidrun = svec(&["rofi", "-matching", "fuzzy", "-show", "drun"]);
        let termcmd = svec(&["ghosttmux"]);
        let volumeup = svec(&["volume", "up"]);
        let volumedown = svec(&["volume", "down"]);
        let mutetoggle = svec(&["volume", "toggle"]);
        let brightnessup = svec(&["brightness", "up"]);
        let brightnessdown = svec(&["brightness", "down"]);
        let copyqcmd = svec(&["copyq", "toggle"]);
        let ocr = svec(&["ocr-select"]);
        let screenshot = svec(&["capture-menu"]);
        let emoji = svec(&["rofimoji", "--max-recent", "3"]);

        let spawn = |cmd: Vec<String>| Action::Spawn {
            cmd,
            is_dmenu: false,
        };

        let mut keys = vec![
            KeyBind {
                modifier: 0,
                keysym: XF86XK_AUDIO_MUTE,
                action: spawn(mutetoggle),
            },
            KeyBind {
                modifier: 0,
                keysym: XF86XK_AUDIO_LOWER_VOLUME,
                action: spawn(volumedown),
            },
            KeyBind {
                modifier: 0,
                keysym: XF86XK_AUDIO_RAISE_VOLUME,
                action: spawn(volumeup),
            },
            KeyBind {
                modifier: 0,
                keysym: XF86XK_MON_BRIGHTNESS_DOWN,
                action: spawn(brightnessdown),
            },
            KeyBind {
                modifier: 0,
                keysym: XF86XK_MON_BRIGHTNESS_UP,
                action: spawn(brightnessup),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_P,
                action: Action::Spawn {
                    cmd: Vec::new(),
                    is_dmenu: true,
                },
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_P,
                action: spawn(rofidrun),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_E,
                action: Action::ToggleScratch(0),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_BACKSLASH,
                action: Action::ToggleScratch(1),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_R,
                action: Action::ToggleScratch(1),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_S,
                action: Action::ToggleScratch(2),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_RETURN,
                action: spawn(termcmd.clone()),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_V,
                action: spawn(copyqcmd),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_PRINT,
                action: spawn(ocr),
            },
            KeyBind {
                modifier: MODKEY | CONTROL_MASK,
                keysym: XK_PERIOD,
                action: spawn(emoji),
            },
            KeyBind {
                modifier: 0,
                keysym: XK_PRINT,
                action: spawn(screenshot.clone()),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_J,
                action: Action::FocusStack(1),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_K,
                action: Action::FocusStack(-1),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_A,
                action: Action::FocusStack(1),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_D,
                action: Action::FocusStack(-1),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_I,
                action: Action::IncNmaster(-1),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_H,
                action: Action::SetMfact(-0.05),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_L,
                action: Action::SetMfact(0.05),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_RETURN,
                action: Action::Zoom,
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_TAB,
                action: Action::View(0),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_ESCAPE,
                action: Action::FocusStack(1),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_Q,
                action: Action::KillClient,
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_R,
                action: Action::Restart,
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_T,
                action: Action::SetLayout(Some(LayoutKind::Tile)),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_M,
                action: Action::SetLayout(Some(LayoutKind::Monocle)),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_S,
                action: spawn(screenshot),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_F,
                action: Action::ToggleBar,
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_SPACE,
                action: Action::ToggleFloating,
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_0,
                action: Action::View(u32::MAX),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_0,
                action: Action::Tag(u32::MAX),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_COMMA,
                action: Action::FocusMon(-1),
            },
            KeyBind {
                modifier: MODKEY,
                keysym: XK_PERIOD,
                action: Action::FocusMon(1),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_COMMA,
                action: Action::TagMon(-1),
            },
            KeyBind {
                modifier: MODKEY | SHIFT_MASK,
                keysym: XK_PERIOD,
                action: Action::TagMon(1),
            },
        ];

        for (ks, idx) in [
            (XK_GRAVE, 0),
            (XK_1, 1),
            (XK_2, 2),
            (XK_3, 3),
            (XK_4, 4),
            (XK_5, 5),
            (XK_6, 6),
            (XK_7, 7),
            (XK_8, 8),
            (XK_9, 9),
        ] {
            keys.extend(tag_keys(MODKEY, ks, idx));
        }

        let buttons = vec![
            ButtonBind {
                click: ClickTarget::TagBar,
                mask: MODKEY,
                button: BUTTON1,
                action: Action::Tag(0),
            },
            ButtonBind {
                click: ClickTarget::TagBar,
                mask: MODKEY,
                button: BUTTON3,
                action: Action::ToggleTag(0),
            },
            ButtonBind {
                click: ClickTarget::WinTitle,
                mask: 0,
                button: BUTTON2,
                action: Action::Zoom,
            },
            ButtonBind {
                click: ClickTarget::StatusText,
                mask: 0,
                button: BUTTON2,
                action: Action::Spawn {
                    cmd: termcmd,
                    is_dmenu: false,
                },
            },
            ButtonBind {
                click: ClickTarget::ClientWin,
                mask: MODKEY,
                button: BUTTON1,
                action: Action::MoveMouse,
            },
            ButtonBind {
                click: ClickTarget::ClientWin,
                mask: MODKEY,
                button: BUTTON2,
                action: Action::ToggleFloating,
            },
            ButtonBind {
                click: ClickTarget::ClientWin,
                mask: MODKEY,
                button: BUTTON3,
                action: Action::ResizeMouse,
            },
            ButtonBind {
                click: ClickTarget::TagBar,
                mask: 0,
                button: BUTTON1,
                action: Action::View(0),
            },
            ButtonBind {
                click: ClickTarget::TagBar,
                mask: 0,
                button: BUTTON3,
                action: Action::ToggleView(0),
            },
        ];

        Self {
            borderpx: BORDER_PX,
            snap: SNAP,
            systray_pinning: SYSTRAY_PINNING,
            systray_on_left: SYSTRAY_ON_LEFT,
            systray_spacing: SYSTRAY_SPACING,
            systray_pinning_fail_first: SYSTRAY_PINNING_FAIL_FIRST,
            show_systray: SHOW_SYSTRAY,
            showbar: SHOW_BAR,
            topbar: TOP_BAR,
            fonts: svec(FONTS),
            dmenufont: DMENU_FONT.to_string(),
            norm_colors: (
                NORM_COLORS.0.to_string(),
                NORM_COLORS.1.to_string(),
                NORM_COLORS.2.to_string(),
            ),
            sel_colors: (
                SEL_COLORS.0.to_string(),
                SEL_COLORS.1.to_string(),
                SEL_COLORS.2.to_string(),
            ),
            scratchpads,
            sticky_icon: STICKY_ICON.to_vec(),
            sticky_icon_bb: STICKY_ICON_BB,
            tags,
            taglayouts: TAG_LAYOUTS.to_vec(),
            rules,
            mfact: MFACT,
            nmaster: NMASTER,
            resizehints: RESIZE_HINTS,
            lockfullscreen: LOCK_FULLSCREEN,
            refreshrate: REFRESH_RATE,
            modkey: MODKEY,
            keys,
            buttons,
            autostart: AutostartConfig::default(),
        }
    }
}
