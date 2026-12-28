//! X11 backend abstraction, constants, event types, pure-Rust `x11rb` implementation, and mock backend.

pub mod drw;
pub mod mock;
pub mod x11rb_backend;

use std::os::unix::net::UnixStream;
use std::time::Duration;

use thiserror::Error;

pub type Window = u64;
pub type Atom = u64;
pub type Drawable = u64;
pub type Gc = u64;
pub type Cursor = u64;
pub type KeySym = u64;
pub type Pixel = u64;
pub type Time = u64;

/// X11 / EWMH / ICCCM / XEmbed protocol constants.
pub mod consts {
    use super::{Atom, KeySym, Time, Window};

    pub const NONE_WIN: Window = 0;
    pub const POINTER_ROOT: Window = 1;
    pub const CURRENT_TIME: Time = 0;
    pub const ANY_KEY: u32 = 0;
    pub const ANY_BUTTON: u32 = 0;
    pub const ANY_MODIFIER: u32 = 0x8000;

    pub const SHIFT_MASK: u32 = 0x1;
    pub const LOCK_MASK: u32 = 0x2;
    pub const CONTROL_MASK: u32 = 0x4;
    pub const MOD1_MASK: u32 = 0x8;
    pub const MOD2_MASK: u32 = 0x10;
    pub const MOD3_MASK: u32 = 0x20;
    pub const MOD4_MASK: u32 = 0x40;
    pub const MOD5_MASK: u32 = 0x80;

    pub const BUTTON1: u32 = 1;
    pub const BUTTON2: u32 = 2;
    pub const BUTTON3: u32 = 3;
    pub const BUTTON4: u32 = 4;
    pub const BUTTON5: u32 = 5;

    pub const BUTTON_PRESS_MASK: u64 = 0x4;
    pub const BUTTON_RELEASE_MASK: u64 = 0x8;
    pub const ENTER_WINDOW_MASK: u64 = 0x10;
    pub const LEAVE_WINDOW_MASK: u64 = 0x20;
    pub const POINTER_MOTION_MASK: u64 = 0x40;
    pub const EXPOSURE_MASK: u64 = 0x8000;
    pub const STRUCTURE_NOTIFY_MASK: u64 = 0x20000;
    pub const RESIZE_REDIRECT_MASK: u64 = 0x40000;
    pub const SUBSTRUCTURE_NOTIFY_MASK: u64 = 0x80000;
    pub const SUBSTRUCTURE_REDIRECT_MASK: u64 = 0x100000;
    pub const FOCUS_CHANGE_MASK: u64 = 0x200000;
    pub const PROPERTY_CHANGE_MASK: u64 = 0x400000;
    pub const NO_EVENT_MASK: u64 = 0x0;

    pub const BUTTON_MASK: u64 = BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK;
    pub const MOUSE_MASK: u64 = BUTTON_MASK | POINTER_MOTION_MASK;

    pub const CW_BACK_PIXMAP: u64 = 1 << 0;
    pub const CW_BACK_PIXEL: u64 = 1 << 1;
    pub const CW_OVERRIDE_REDIRECT: u64 = 1 << 9;
    pub const CW_EVENT_MASK: u64 = 1 << 11;
    pub const CW_CURSOR: u64 = 1 << 14;

    pub const CW_X: u32 = 0x1;
    pub const CW_Y: u32 = 0x2;
    pub const CW_WIDTH: u32 = 0x4;
    pub const CW_HEIGHT: u32 = 0x8;
    pub const CW_BORDER_WIDTH: u32 = 0x10;
    pub const CW_SIBLING: u32 = 0x20;
    pub const CW_STACK_MODE: u32 = 0x40;

    pub const ABOVE: u32 = 0;
    pub const BELOW: u32 = 1;

    pub const COMPLEX: u32 = 0;
    pub const NONCONVEX: u32 = 1;
    pub const CONVEX: u32 = 2;

    pub const NOTIFY_NORMAL: i32 = 0;
    pub const NOTIFY_INFERIOR: i32 = 2;
    pub const MAPPING_MODIFIER: i32 = 0;
    pub const MAPPING_KEYBOARD: i32 = 1;
    pub const PROPERTY_DELETE: i32 = 1;

    pub const WITHDRAWN_STATE: i32 = 0;
    pub const NORMAL_STATE: i32 = 1;
    pub const ICONIC_STATE: i32 = 3;
    pub const IS_VIEWABLE: i32 = 2;

    pub const XA_ATOM: Atom = 4;
    pub const XA_CARDINAL: Atom = 6;
    pub const XA_STRING: Atom = 31;
    pub const XA_WINDOW: Atom = 33;
    pub const XA_WM_HINTS: Atom = 35;
    pub const XA_WM_NAME: Atom = 39;
    pub const XA_WM_NORMAL_HINTS: Atom = 40;
    pub const XA_WM_TRANSIENT_FOR: Atom = 68;

    pub const XC_FLEUR: u32 = 52;
    pub const XC_LEFT_PTR: u32 = 68;
    pub const XC_SIZING: u32 = 120;

    pub const XK_SPACE: KeySym = 0x20;
    pub const XK_COMMA: KeySym = 0x2c;
    pub const XK_PERIOD: KeySym = 0x2e;
    pub const XK_0: KeySym = 0x30;
    pub const XK_1: KeySym = 0x31;
    pub const XK_2: KeySym = 0x32;
    pub const XK_3: KeySym = 0x33;
    pub const XK_4: KeySym = 0x34;
    pub const XK_5: KeySym = 0x35;
    pub const XK_6: KeySym = 0x36;
    pub const XK_7: KeySym = 0x37;
    pub const XK_8: KeySym = 0x38;
    pub const XK_9: KeySym = 0x39;
    pub const XK_BACKSLASH: KeySym = 0x5c;
    pub const XK_GRAVE: KeySym = 0x60;
    pub const XK_A: KeySym = 0x61;
    pub const XK_D: KeySym = 0x64;
    pub const XK_E: KeySym = 0x65;
    pub const XK_F: KeySym = 0x66;
    pub const XK_H: KeySym = 0x68;
    pub const XK_I: KeySym = 0x69;
    pub const XK_J: KeySym = 0x6a;
    pub const XK_K: KeySym = 0x6b;
    pub const XK_L: KeySym = 0x6c;
    pub const XK_M: KeySym = 0x6d;
    pub const XK_P: KeySym = 0x70;
    pub const XK_Q: KeySym = 0x71;
    pub const XK_R: KeySym = 0x72;
    pub const XK_S: KeySym = 0x73;
    pub const XK_T: KeySym = 0x74;
    pub const XK_V: KeySym = 0x76;
    pub const XK_TAB: KeySym = 0xff09;
    pub const XK_RETURN: KeySym = 0xff0d;
    pub const XK_ESCAPE: KeySym = 0xff1b;
    pub const XK_PRINT: KeySym = 0xff61;
    pub const XK_NUM_LOCK: KeySym = 0xff7f;

    pub const XF86XK_MON_BRIGHTNESS_UP: KeySym = 0x1008ff02;
    pub const XF86XK_MON_BRIGHTNESS_DOWN: KeySym = 0x1008ff03;
    pub const XF86XK_AUDIO_LOWER_VOLUME: KeySym = 0x1008ff11;
    pub const XF86XK_AUDIO_MUTE: KeySym = 0x1008ff12;
    pub const XF86XK_AUDIO_RAISE_VOLUME: KeySym = 0x1008ff13;

    pub const SYSTEM_TRAY_REQUEST_DOCK: u64 = 0;
    pub const SYSTEM_TRAY_ORIENTATION_HORZ: u64 = 0;
    pub const XEMBED_EMBEDDED_NOTIFY: u64 = 0;
    pub const XEMBED_WINDOW_ACTIVATE: u64 = 1;
    pub const XEMBED_WINDOW_DEACTIVATE: u64 = 2;
    pub const XEMBED_FOCUS_IN: u64 = 4;
    pub const XEMBED_MODALITY_ON: u64 = 10;
    pub const XEMBED_MODALITY_OFF: u64 = 11;
    pub const XEMBED_MAPPED: u64 = 1;
    pub const XEMBED_EMBEDDED_VERSION: u64 = 0;

    pub const P_MIN_SIZE: u32 = 1 << 4;
    pub const P_MAX_SIZE: u32 = 1 << 5;
    pub const P_RESIZE_INC: u32 = 1 << 6;
    pub const P_ASPECT: u32 = 1 << 7;
    pub const P_BASE_SIZE: u32 = 1 << 8;

    pub const INPUT_HINT: u64 = 1 << 0;
    pub const X_URGENCY_HINT: u64 = 1 << 8;
}

/// Errors produced during X11 / drawing initialization.
#[derive(Debug, Error)]
pub enum X11Error {
    #[error("dwm: cannot open display")]
    CannotOpenDisplay,
    #[error("dwm: another window manager is already running")]
    AnotherWmRunning,
    #[error("dwm: failed to initialize drawing context")]
    DrwInitFailed,
    #[error("no fonts could be loaded.")]
    NoFontsLoaded,
    #[error("error, cannot allocate color '{0}'")]
    ColorAllocFailed(String),
}

/// Raw rectangle returned by Xinerama screen queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RawRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// X11 window attributes queried during `manage` / `scan` / `map_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowAttributes {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub border_width: i32,
    pub override_redirect: bool,
    pub map_state: i32,
}

/// Parsed `WM_NORMAL_HINTS` (`XSizeHints`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WmNormalHints {
    pub flags: u32,
    pub basew: i32,
    pub baseh: i32,
    pub incw: i32,
    pub inch: i32,
    pub maxw: i32,
    pub maxh: i32,
    pub minw: i32,
    pub minh: i32,
    pub min_aspect_x: i32,
    pub min_aspect_y: i32,
    pub max_aspect_x: i32,
    pub max_aspect_y: i32,
}

/// Parsed `WM_HINTS` flags + input field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WmHints {
    pub flags: u64,
    pub input: bool,
}

/// Active X11 error handler policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorHandlerMode {
    Start,
    Normal,
    Dummy,
}

/// Logical color scheme selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSchemeId {
    Norm,
    Sel,
}

/// Logical cursor selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Normal,
    Resize,
    Move,
}

/// Typed X11 events consumed by [`crate::wm::WindowManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XEvent {
    ButtonPress {
        win: Window,
        x: i32,
        y: i32,
        button: u32,
        state: u32,
    },
    ButtonRelease {
        win: Window,
        x: i32,
        y: i32,
        button: u32,
        state: u32,
    },
    ClientMessage {
        win: Window,
        message_type: Atom,
        format: i32,
        data: [u64; 5],
    },
    ConfigureRequest {
        win: Window,
        value_mask: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bw: i32,
        above: Window,
        detail: i32,
    },
    ConfigureNotify {
        win: Window,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    DestroyNotify {
        win: Window,
    },
    EnterNotify {
        win: Window,
        mode: i32,
        detail: i32,
    },
    Expose {
        win: Window,
        count: i32,
    },
    FocusIn {
        win: Window,
    },
    KeyPress {
        win: Window,
        keycode: u32,
        state: u32,
    },
    MappingNotify {
        win: Window,
        request: i32,
        first_keycode: i32,
        count: i32,
    },
    MapRequest {
        win: Window,
    },
    MotionNotify {
        win: Window,
        x: i32,
        y: i32,
        x_root: i32,
        y_root: i32,
        time: Time,
    },
    PropertyNotify {
        win: Window,
        atom: Atom,
        state: i32,
    },
    ResizeRequest {
        win: Window,
        w: i32,
        h: i32,
    },
    UnmapNotify {
        win: Window,
        send_event: bool,
    },
    Other {
        ev_type: u32,
        win: Window,
    },
}

/// Return whether `ev` matches any bit set in X11 event `mask`.
pub fn event_matches_mask(ev: &XEvent, mask: u64) -> bool {
    use consts::*;
    match ev {
        XEvent::ButtonPress { .. } => (mask & BUTTON_PRESS_MASK) != 0,
        XEvent::ButtonRelease { .. } => (mask & BUTTON_RELEASE_MASK) != 0,
        XEvent::MotionNotify { .. } => (mask & POINTER_MOTION_MASK) != 0,
        XEvent::Expose { .. } => (mask & EXPOSURE_MASK) != 0,
        XEvent::ConfigureRequest { .. } | XEvent::MapRequest { .. } => {
            (mask & SUBSTRUCTURE_REDIRECT_MASK) != 0
        }
        XEvent::ResizeRequest { .. } => (mask & RESIZE_REDIRECT_MASK) != 0,
        XEvent::EnterNotify { .. } => (mask & ENTER_WINDOW_MASK) != 0,
        XEvent::PropertyNotify { .. } => (mask & PROPERTY_CHANGE_MASK) != 0,
        XEvent::FocusIn { .. } => (mask & FOCUS_CHANGE_MASK) != 0,
        XEvent::ConfigureNotify { .. }
        | XEvent::DestroyNotify { .. }
        | XEvent::UnmapNotify { .. } => {
            (mask & (STRUCTURE_NOTIFY_MASK | SUBSTRUCTURE_NOTIFY_MASK)) != 0
        }
        _ => false,
    }
}

/// Outcome of waiting for an X11 event with an optional timeout or wake signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextEvent {
    Event(XEvent),
    Timeout,
    Wake,
    Closed,
}

/// Abstract X11 + Drawing + Process backend so [`crate::wm::WindowManager`] is fully unit-testable
/// without an X server while delegating directly to `x11rb` + `Drw` in production.
pub trait X11Backend {
    // Display & Screen
    fn screen(&self) -> i32;
    fn root(&self) -> Window;
    fn display_width(&self) -> i32;
    fn display_height(&self) -> i32;
    fn sync(&mut self, discard: bool);
    fn intern_atom(&mut self, name: &str, only_if_exists: bool) -> Atom;
    fn intern_atoms(&mut self, names: &[&str], only_if_exists: bool) -> Vec<Atom> {
        names
            .iter()
            .map(|name| self.intern_atom(name, only_if_exists))
            .collect()
    }
    fn set_error_handler_mode(&mut self, mode: ErrorHandlerMode);

    // Windows
    #[allow(clippy::too_many_arguments)]
    fn create_simple_window(
        &mut self,
        parent: Window,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        bw: u32,
        border: Pixel,
        bg: Pixel,
    ) -> Window;
    fn create_bar_window(&mut self, x: i32, y: i32, w: u32, h: u32) -> Window;
    fn destroy_window(&mut self, win: Window);
    fn map_window(&mut self, win: Window);
    fn map_raised(&mut self, win: Window);
    fn unmap_window(&mut self, win: Window);
    fn move_window(&mut self, win: Window, x: i32, y: i32);
    fn move_resize_window(&mut self, win: Window, x: i32, y: i32, w: u32, h: u32);
    fn raise_window(&mut self, win: Window);
    #[allow(clippy::too_many_arguments)]
    fn configure_window(
        &mut self,
        win: Window,
        mask: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bw: i32,
        sibling: Window,
        stack_mode: u32,
    );
    fn set_window_border_scheme(&mut self, win: Window, scheme: ColorSchemeId);
    fn change_window_root_attrs(&mut self, win: Window, event_mask: u64, cursor: CursorKind);
    fn change_window_back_pixel_scheme(&mut self, win: Window, scheme: ColorSchemeId);
    fn change_window_systray_attrs(
        &mut self,
        win: Window,
        event_mask: u64,
        override_redirect: bool,
        scheme: ColorSchemeId,
    );
    fn select_input(&mut self, win: Window, mask: u64);
    fn define_cursor(&mut self, win: Window, cursor: CursorKind);
    fn set_class_hint(&mut self, win: Window, res_name: &str, res_class: &str);
    fn reparent_window(&mut self, win: Window, parent: Window, x: i32, y: i32);
    fn add_to_save_set(&mut self, win: Window);

    // Server / Client Kill
    fn grab_server(&mut self);
    fn ungrab_server(&mut self);
    fn set_close_down_destroy_all(&mut self);
    fn kill_client(&mut self, win: Window);

    // Pointer & Grabs
    fn grab_pointer(&mut self, root: Window, mask: u64, cursor: CursorKind) -> bool;
    fn ungrab_pointer(&mut self);
    fn warp_pointer(&mut self, dst: Window, x: i32, y: i32);
    fn allow_events_replay_pointer(&mut self);
    fn grab_button(
        &mut self,
        button: u32,
        modifiers: u32,
        win: Window,
        event_mask: u32,
        pointer_async: bool,
    );
    fn ungrab_button(&mut self, button: u32, modifiers: u32, win: Window);
    fn grab_key(&mut self, keycode: u32, modifiers: u32, win: Window);
    fn ungrab_key(&mut self, keycode: u32, modifiers: u32, win: Window);
    fn ungrab_keyboard(&mut self);

    // Keyboard & Focus
    fn get_keyboard_mapping(&mut self) -> (u32, u32, Vec<KeySym>);
    fn get_modifier_mapping(&mut self) -> (usize, Vec<u8>);
    fn keysym_to_keycode(&mut self, ks: KeySym) -> u8;
    fn keycode_to_keysym(&mut self, keycode: u32, idx: u32) -> KeySym;
    fn refresh_keyboard_mapping(
        &mut self,
        win: Window,
        request: u32,
        first_keycode: u32,
        count: u32,
    );
    fn set_input_focus(&mut self, win: Window);

    // Queries & Properties
    fn query_pointer(&mut self, root: Window) -> Option<(i32, i32)>;
    fn query_tree(&mut self, root: Window) -> Vec<Window>;
    fn get_window_attributes(&mut self, win: Window) -> Option<WindowAttributes>;
    fn get_transient_for_hint(&mut self, win: Window) -> Option<Window>;
    fn get_class_hint(&mut self, win: Window) -> (String, String);
    fn get_wm_normal_hints(&mut self, win: Window) -> WmNormalHints;
    fn get_wm_hints(&mut self, win: Window) -> Option<WmHints>;
    fn set_wm_hints_urgency(&mut self, win: Window, urg: bool);
    fn get_wm_protocols(&mut self, win: Window) -> Vec<Atom>;
    fn get_atom_prop(&mut self, win: Window, prop: Atom, req: Atom) -> Atom;
    fn get_xembed_info_flags(&mut self, win: Window, xembed_info_atom: Atom) -> Option<u64>;
    fn get_state(&mut self, win: Window, wm_state_atom: Atom) -> i32;
    fn get_text_prop(&mut self, win: Window, atom: Atom) -> Option<String>;

    fn change_prop_atoms(&mut self, win: Window, prop: Atom, append: bool, atoms: &[Atom]);
    fn change_prop_window(&mut self, win: Window, prop: Atom, append: bool, val: Window);
    fn change_prop_cardinal(&mut self, win: Window, prop: Atom, val: u64);
    fn change_prop_string(&mut self, win: Window, prop: Atom, type_atom: Atom, val: &str);
    fn change_prop_wm_state(&mut self, win: Window, wm_state_atom: Atom, state: u64);
    fn delete_property(&mut self, win: Window, prop: Atom);

    // Events & Selections
    fn send_configure_event(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32, bw: i32);
    fn send_client_message(&mut self, win: Window, msg_type: Atom, mask: u64, data: [u64; 5]);
    fn set_selection_owner(&mut self, sel: Atom, win: Window);
    fn get_selection_owner(&mut self, sel: Atom) -> Window;
    fn next_event(&mut self) -> Option<XEvent>;
    fn next_event_timeout(&mut self, _timeout: Option<Duration>) -> NextEvent {
        match self.next_event() {
            Some(ev) => NextEvent::Event(ev),
            None => NextEvent::Closed,
        }
    }
    /// Register a non-blocking wake stream polled alongside the X11 connection fd.
    fn set_wake_stream(&mut self, _stream: Option<UnixStream>) {}
    fn mask_event(&mut self, mask: u64) -> Option<XEvent>;
    fn drain_enter_notify(&mut self);
    fn xinerama_query_screens(&mut self) -> Option<Vec<RawRect>>;

    // Drawing & Schemes
    fn primary_font_height(&self) -> i32;
    fn scheme_bg_pixel(&self, scheme: ColorSchemeId) -> Pixel;
    fn drw_resize(&mut self, w: i32, h: i32);
    fn drw_set_scheme(&mut self, scheme: ColorSchemeId);
    fn drw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, filled: bool, invert: bool);
    #[allow(clippy::too_many_arguments)]
    fn drw_polygon(
        &mut self,
        x: i32,
        y: i32,
        ow: i32,
        oh: i32,
        sw: i32,
        sh: i32,
        points: &[(i32, i32)],
        shape: u32,
        filled: bool,
    );
    #[allow(clippy::too_many_arguments)]
    fn drw_text(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        text: &str,
        invert: bool,
    ) -> i32;
    fn drw_text_width(&mut self, text: &str) -> u32;
    fn drw_map(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32);
    fn fill_systray_bg(&mut self, tray_win: Window, w: u32, h: u32, scheme: ColorSchemeId);

    // Process spawning
    fn spawn(&mut self, argv: &[String]);
    fn spawn_wait(&mut self, argv: &[String]) -> i32;
    fn run_osd(&mut self, action: crate::types::OsdAction);
}
