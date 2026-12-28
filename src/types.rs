//! Core domain types for the window manager.

use crate::x11::{Atom, KeySym, Window};

/// Monitor index into `WindowManager::mons`.
pub type MonId = usize;

/// Available window tiling / placement layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutKind {
    #[default]
    Tile,
    Floating,
    Monocle,
}

impl LayoutKind {
    /// Human-readable symbol displayed on the status bar.
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Tile => "tile",
            Self::Floating => "float",
            Self::Monocle => "monocle",
        }
    }

    /// Whether this layout actively arranges tiled windows (`false` for floating layout).
    pub const fn has_arrange(self) -> bool {
        !matches!(self, Self::Floating)
    }
}

/// Regions on the screen / bar that mouse buttons can target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClickTarget {
    TagBar,
    LtSymbol,
    StatusText,
    WinTitle,
    ClientWin,
    RootWin,
}

/// Desktop setting adjustment executed via `conf` with an OSD progress-bar notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdAction {
    VolumeUp(u8),
    VolumeDown(u8),
    VolumeMuteToggle,
    BrightnessUp(u8),
    BrightnessDown(u8),
}

/// Window manager actions triggered by keybinds, mouse buttons, or internal operations.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Spawn { cmd: Vec<String>, is_dmenu: bool },
    Osd(OsdAction),
    ToggleScratch(usize),
    FocusStack(i32),
    IncNmaster(i32),
    SetMfact(f64),
    Zoom,
    View(u32),
    ToggleView(u32),
    Tag(u32),
    ToggleTag(u32),
    KillClient,
    SetLayout(Option<LayoutKind>),
    ToggleBar,
    ToggleFloating,
    ToggleFullscr,
    Fullscreen,
    ToggleSticky,
    FocusMon(i32),
    TagMon(i32),
    MoveMouse,
    ResizeMouse,
    Quit,
    Restart,
}

/// Keyboard shortcut binding.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyBind {
    pub modifier: u32,
    pub keysym: KeySym,
    pub action: Action,
}

/// Mouse button binding.
#[derive(Debug, Clone, PartialEq)]
pub struct ButtonBind {
    pub click: ClickTarget,
    pub mask: u32,
    pub button: u32,
    pub action: Action,
}

/// Floating window geometry specification in a [`Rule`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum FloatGeom {
    /// Unspecified (preserve window's requested geometry).
    #[default]
    None,
    /// Fixed pixel coordinates relative to the target monitor's origin `(mx, my)`.
    Fixed { x: i32, y: i32, w: i32, h: i32 },
    /// Centered fraction of the target monitor's dimensions `(mw, mh)`.
    CenteredFraction { w_frac: f64, h_frac: f64 },
}

impl FloatGeom {
    /// Resolve monitor-relative `(x, y, w, h)` for a monitor of size `(mw, mh)`.
    pub fn resolve(self, mw: i32, mh: i32) -> Option<(i32, i32, i32, i32)> {
        match self {
            Self::None => None,
            Self::Fixed { x, y, w, h } => Some((x, y, w, h)),
            Self::CenteredFraction { w_frac, h_frac } => {
                let fx =
                    crate::util::float_to_nonneg_int((mw as f64 - mw as f64 * w_frac) / 2.0 + 0.5);
                let fy =
                    crate::util::float_to_nonneg_int((mh as f64 - mh as f64 * h_frac) / 2.0 + 0.5);
                let fw = (mw - fx * 2).max(1);
                let fh = (mh - fy * 2).max(1);
                Some((fx, fy, fw, fh))
            }
        }
    }
}

/// Client matching rule (substring matching on class / instance / title).
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub cls: Option<String>,
    pub instance_name: Option<String>,
    pub title: Option<String>,
    pub tags: u32,
    pub is_floating: bool,
    pub monitor: i32,
    pub float_geom: FloatGeom,
    pub float_border_px: i32,
}

/// Scratchpad definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scratchpad {
    pub name: String,
    pub cmd: Vec<String>,
}

/// Per-tag layout/mfact/nmaster state (`pertag` patch).
#[derive(Debug, Clone, PartialEq)]
pub struct Pertag {
    pub cur_tag: usize,
    pub prev_tag: usize,
    pub nmasters: Vec<i32>,
    pub mfacts: Vec<f64>,
    pub sellts: Vec<bool>,
    pub ltidxs: Vec<(LayoutKind, LayoutKind)>,
}

impl Default for Pertag {
    fn default() -> Self {
        Self {
            cur_tag: 1,
            prev_tag: 1,
            nmasters: vec![1; 11],
            mfacts: vec![0.55; 11],
            sellts: vec![false; 11],
            ltidxs: vec![(LayoutKind::Tile, LayoutKind::Floating); 11],
        }
    }
}

impl Pertag {
    pub fn get_nmaster(&self, idx: usize, default: i32) -> i32 {
        self.nmasters.get(idx).copied().unwrap_or(default)
    }

    pub fn get_mfact(&self, idx: usize, default: f64) -> f64 {
        self.mfacts.get(idx).copied().unwrap_or(default)
    }

    pub fn get_sellt(&self, idx: usize) -> bool {
        self.sellts.get(idx).copied().unwrap_or(false)
    }

    pub fn get_lt_pair(&self, idx: usize) -> (LayoutKind, LayoutKind) {
        self.ltidxs
            .get(idx)
            .copied()
            .unwrap_or((LayoutKind::Tile, LayoutKind::Floating))
    }

    pub fn set_nmaster(&mut self, idx: usize, v: i32) {
        if let Some(slot) = self.nmasters.get_mut(idx) {
            *slot = v;
        }
    }

    pub fn set_mfact(&mut self, idx: usize, v: f64) {
        if let Some(slot) = self.mfacts.get_mut(idx) {
            *slot = v;
        }
    }

    pub fn set_sellt(&mut self, idx: usize, v: bool) {
        if let Some(slot) = self.sellts.get_mut(idx) {
            *slot = v;
        }
    }

    pub fn set_lt_at(&mut self, idx: usize, sellt: bool, lt: LayoutKind) {
        if let Some(pair) = self.ltidxs.get_mut(idx) {
            if sellt {
                pair.1 = lt;
            } else {
                pair.0 = lt;
            }
        }
    }
}

/// Embedded XEmbed system tray icon.
#[derive(Debug, Clone, PartialEq)]
pub struct SystrayIcon {
    pub win: Window,
    pub mon: MonId,
    pub x: i32,
    pub w: i32,
    pub h: i32,
    pub mapped: bool,
    pub basew: i32,
    pub baseh: i32,
    pub incw: i32,
    pub inch: i32,
    pub maxw: i32,
    pub maxh: i32,
    pub minw: i32,
    pub minh: i32,
    pub mina: f64,
    pub maxa: f64,
}

impl SystrayIcon {
    /// Construct a new mapped [`SystrayIcon`] with initial geometry `(w, h)` on `mon`.
    pub fn new(win: Window, mon: MonId, w: i32, h: i32) -> Self {
        Self {
            win,
            mon,
            x: 0,
            w,
            h,
            mapped: true,
            basew: 0,
            baseh: 0,
            incw: 0,
            inch: 0,
            maxw: 0,
            maxh: 0,
            minw: 0,
            minh: 0,
            mina: 0.0,
            maxa: 0.0,
        }
    }
}

/// Managed X11 client window.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub win: Window,
    pub name: String,
    pub mina: f64,
    pub maxa: f64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub oldx: i32,
    pub oldy: i32,
    pub oldw: i32,
    pub oldh: i32,
    pub basew: i32,
    pub baseh: i32,
    pub incw: i32,
    pub inch: i32,
    pub maxw: i32,
    pub maxh: i32,
    pub minw: i32,
    pub minh: i32,
    pub hintsvalid: bool,
    pub bw: i32,
    pub oldbw: i32,
    pub tags: u32,
    pub isfixed: bool,
    pub isfloating: bool,
    pub isurgent: bool,
    pub neverfocus: bool,
    pub oldstate: bool,
    pub isfullscreen: bool,
    pub issticky: bool,
    pub floatborderpx: i32,
    pub hasfloatbw: bool,
    pub mon: MonId,
}

impl Client {
    /// Construct a new `Client` with default zeroed fields for the given X11 window ID.
    pub fn new(win: Window) -> Self {
        Self {
            win,
            name: String::new(),
            mina: 0.0,
            maxa: 0.0,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            oldx: 0,
            oldy: 0,
            oldw: 0,
            oldh: 0,
            basew: 0,
            baseh: 0,
            incw: 0,
            inch: 0,
            maxw: 0,
            maxh: 0,
            minw: 0,
            minh: 0,
            hintsvalid: false,
            bw: 0,
            oldbw: 0,
            tags: 0,
            isfixed: false,
            isfloating: false,
            isurgent: false,
            neverfocus: false,
            oldstate: false,
            isfullscreen: false,
            issticky: false,
            floatborderpx: 0,
            hasfloatbw: false,
            mon: 0,
        }
    }

    /// Effective border width, respecting `floatborderpx` for floating non-fullscreen windows.
    #[inline]
    pub const fn effective_border_width(&self) -> i32 {
        if self.isfloating && self.hasfloatbw && !self.isfullscreen {
            self.floatborderpx
        } else {
            self.bw
        }
    }
}

/// Physical or Xinerama monitor state.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub id: MonId,
    pub num: i32,
    pub ltsymbol: String,
    pub mfact: f64,
    pub nmaster: i32,
    pub bar_y: i32,
    pub mx: i32,
    pub my: i32,
    pub mw: i32,
    pub mh: i32,
    pub wx: i32,
    pub wy: i32,
    pub ww: i32,
    pub wh: i32,
    pub seltags: bool,
    pub sellt: bool,
    pub tagset0: u32,
    pub tagset1: u32,
    pub showbar: bool,
    pub topbar: bool,
    pub clients: Vec<Window>,
    pub sel: Option<Window>,
    pub stack: Vec<Window>,
    pub barwin: Window,
    pub lt0: LayoutKind,
    pub lt1: LayoutKind,
    pub pertag: Pertag,
}

impl Monitor {
    /// Currently active tag bitmask.
    #[inline]
    pub const fn cur_tagset(&self) -> u32 {
        if self.seltags {
            self.tagset1
        } else {
            self.tagset0
        }
    }

    /// Update the currently active tag bitmask.
    #[inline]
    pub fn set_cur_tagset(&mut self, ts: u32) {
        if self.seltags {
            self.tagset1 = ts;
        } else {
            self.tagset0 = ts;
        }
    }

    /// Currently active layout kind.
    #[inline]
    pub const fn cur_layout(&self) -> LayoutKind {
        if self.sellt { self.lt1 } else { self.lt0 }
    }

    /// Update the currently active layout kind.
    #[inline]
    pub fn set_cur_layout(&mut self, lt: LayoutKind) {
        if self.sellt {
            self.lt1 = lt;
        } else {
            self.lt0 = lt;
        }
    }

    /// Apply layout pair + selector and sync `ltsymbol`.
    pub fn set_layouts(&mut self, sellt: bool, pair: (LayoutKind, LayoutKind)) {
        let cur = if sellt { pair.1 } else { pair.0 };
        self.sellt = sellt;
        self.lt0 = pair.0;
        self.lt1 = pair.1;
        self.ltsymbol = cur.symbol().to_string();
    }
}

/// ICCCM WM_* atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WmAtoms {
    pub protocols: Atom,
    pub delete: Atom,
    pub state: Atom,
    pub take_focus: Atom,
}

/// EWMH `_NET_*` atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetAtoms {
    pub supported: Atom,
    pub wm_name: Atom,
    pub wm_state: Atom,
    pub wm_check: Atom,
    pub system_tray: Atom,
    pub system_tray_op: Atom,
    pub system_tray_orientation: Atom,
    pub system_tray_orientation_horz: Atom,
    pub wm_fullscreen: Atom,
    pub active_window: Atom,
    pub wm_window_type: Atom,
    pub wm_window_type_dialog: Atom,
    pub client_list: Atom,
}

/// XEmbed / manager selection atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XAtoms {
    pub manager: Atom,
    pub xembed: Atom,
    pub xembed_info: Atom,
}
