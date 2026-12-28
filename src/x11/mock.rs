//! Deterministic in-memory mock implementation of [`X11Backend`] for exhaustive unit tests.

use std::collections::{HashMap, VecDeque};

use crate::x11::consts::*;
use crate::x11::{
    Atom, ColorSchemeId, CursorKind, ErrorHandlerMode, KeySym, Pixel, RawRect, Window,
    WindowAttributes, WmHints, WmNormalHints, X11Backend, XEvent,
};

/// Simulated X11 window state stored in [`MockBackend`].
#[derive(Debug, Clone, Default)]
pub struct MockWindow {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bw: i32,
    pub mapped: bool,
    pub override_redirect: bool,
    pub parent: Window,
    pub border_scheme: Option<ColorSchemeId>,
    pub bg_scheme: Option<ColorSchemeId>,
    pub class_name: String,
    pub instance_name: String,
    pub transient_for: Option<Window>,
    pub normal_hints: WmNormalHints,
    pub wm_hints: Option<WmHints>,
    pub protocols: Vec<Atom>,
    pub text_props: HashMap<Atom, String>,
    pub atom_props: HashMap<Atom, Vec<Atom>>,
    pub window_props: HashMap<Atom, Vec<Window>>,
    pub cardinal_props: HashMap<Atom, u64>,
    pub wm_state: Option<i32>,
    pub xembed_info: Option<Vec<u64>>,
    pub event_mask: u64,
    pub in_save_set: bool,
}

/// Recorded sent client message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentClientMessage {
    pub win: Window,
    pub msg_type: Atom,
    pub mask: u64,
    pub data: [u64; 5],
}

/// Recorded synthetic ConfigureNotify sent to a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentConfigureEvent {
    pub win: Window,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bw: i32,
}

/// Recorded drawing call for verifying status bar rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawOp {
    Rect {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        filled: bool,
        invert: bool,
        scheme: ColorSchemeId,
    },
    Polygon {
        x: i32,
        y: i32,
        sw: i32,
        sh: i32,
        filled: bool,
        scheme: ColorSchemeId,
    },
    Text {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        text: String,
        invert: bool,
        scheme: ColorSchemeId,
    },
    Map {
        win: Window,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
}

/// In-memory X11 server mock for deterministic unit testing of [`crate::wm::WindowManager`].
#[derive(Debug)]
pub struct MockBackend {
    pub screen: i32,
    pub root: Window,
    pub width: i32,
    pub height: i32,
    pub font_height: i32,
    pub char_width: u32,
    pub next_win_id: Window,
    pub next_atom_id: Atom,
    pub atoms: HashMap<String, Atom>,
    pub windows: HashMap<Window, MockWindow>,
    pub tree_order: Vec<Window>,
    pub selections: HashMap<Atom, Window>,
    pub allow_selection_owner: bool,
    pub xinerama_screens: Option<Vec<RawRect>>,
    pub pointer_pos: Option<(i32, i32)>,
    pub grab_pointer_ok: bool,
    pub pointer_grabbed: bool,
    pub server_grabbed: bool,
    pub input_focus: Window,
    pub keymap: HashMap<u32, KeySym>,
    pub numlock_keycode: u8,
    pub modifier_map: (usize, Vec<u8>),
    pub grabbed_keys: Vec<(u32, u32)>,
    pub grabbed_buttons: Vec<(Window, u32, u32, bool)>,
    pub events: VecDeque<XEvent>,
    pub mask_events: VecDeque<XEvent>,
    pub sent_messages: Vec<SentClientMessage>,
    pub sent_configures: Vec<SentConfigureEvent>,
    pub killed_clients: Vec<Window>,
    pub raised_windows: Vec<Window>,
    pub spawned_cmds: Vec<Vec<String>>,
    pub spawn_wait_cmds: Vec<Vec<String>>,
    pub osd_actions: Vec<crate::types::OsdAction>,
    pub draw_ops: Vec<DrawOp>,
    pub active_scheme: ColorSchemeId,
    pub error_handler_mode: ErrorHandlerMode,
    pub warps: Vec<(Window, i32, i32)>,
    pub close_down_destroy_all_count: usize,
    pub replay_pointer_count: usize,
    pub ungrab_keyboard_count: usize,
    pub drain_enter_count: usize,
    pub drw_size: (i32, i32),
}

impl MockBackend {
    /// Create a fresh mock X11 display with default `1920x1080` geometry and `18px` font height.
    pub fn new(width: i32, height: i32) -> Self {
        let root = 1;
        let mut windows = HashMap::new();
        windows.insert(
            root,
            MockWindow {
                w: width,
                h: height,
                mapped: true,
                ..Default::default()
            },
        );
        let mut keymap = HashMap::new();
        keymap.insert(44, XK_J);
        keymap.insert(45, XK_K);
        keymap.insert(28, XK_T);
        keymap.insert(58, XK_M);
        keymap.insert(41, XK_F);
        keymap.insert(36, XK_RETURN);
        keymap.insert(23, XK_TAB);
        keymap.insert(24, XK_Q);
        keymap.insert(43, XK_H);
        keymap.insert(46, XK_L);
        keymap.insert(31, XK_I);
        keymap.insert(65, XK_SPACE);
        keymap.insert(27, XK_R);
        keymap.insert(49, XK_GRAVE);
        keymap.insert(10, XK_1);
        keymap.insert(11, XK_2);
        keymap.insert(12, XK_3);
        keymap.insert(19, XK_0);
        keymap.insert(59, XK_COMMA);
        keymap.insert(60, XK_PERIOD);

        Self {
            screen: 0,
            root,
            width,
            height,
            font_height: 18,
            char_width: 9,
            next_win_id: 100,
            next_atom_id: 1000,
            atoms: HashMap::new(),
            windows,
            tree_order: Vec::new(),
            selections: HashMap::new(),
            allow_selection_owner: true,
            xinerama_screens: None,
            pointer_pos: Some((100, 100)),
            grab_pointer_ok: true,
            pointer_grabbed: false,
            server_grabbed: false,
            input_focus: root,
            keymap,
            numlock_keycode: 77,
            modifier_map: (1, vec![0, 0, 0, 0, 77, 0, 0, 0]),
            grabbed_keys: Vec::new(),
            grabbed_buttons: Vec::new(),
            events: VecDeque::new(),
            mask_events: VecDeque::new(),
            sent_messages: Vec::new(),
            sent_configures: Vec::new(),
            killed_clients: Vec::new(),
            raised_windows: Vec::new(),
            spawned_cmds: Vec::new(),
            spawn_wait_cmds: Vec::new(),
            osd_actions: Vec::new(),
            draw_ops: Vec::new(),
            active_scheme: ColorSchemeId::Norm,
            error_handler_mode: ErrorHandlerMode::Normal,
            warps: Vec::new(),
            close_down_destroy_all_count: 0,
            replay_pointer_count: 0,
            ungrab_keyboard_count: 0,
            drain_enter_count: 0,
            drw_size: (width, height),
        }
    }

    /// Add a simulated client window to the server before or during WM execution.
    pub fn add_window(&mut self, mut mw: MockWindow) -> Window {
        let id = self.next_win_id;
        self.next_win_id += 1;
        if mw.parent == 0 {
            mw.parent = self.root;
        }
        self.windows.insert(id, mw);
        self.tree_order.push(id);
        id
    }

    /// Find the mock keycode for a keysym.
    pub fn keycode_for(&self, ks: KeySym) -> u32 {
        self.keymap
            .iter()
            .find_map(|(&kc, &sym)| (sym == ks).then_some(kc))
            .expect("keysym registered in MockBackend keymap")
    }
}

impl X11Backend for MockBackend {
    fn screen(&self) -> i32 {
        self.screen
    }

    fn root(&self) -> Window {
        self.root
    }

    fn display_width(&self) -> i32 {
        self.width
    }

    fn display_height(&self) -> i32 {
        self.height
    }

    fn sync(&mut self, _discard: bool) {}

    fn intern_atom(&mut self, name: &str, only_if_exists: bool) -> Atom {
        if let Some(&a) = self.atoms.get(name) {
            return a;
        }
        if only_if_exists {
            return 0;
        }
        let id = self.next_atom_id;
        self.next_atom_id += 1;
        self.atoms.insert(name.to_string(), id);
        id
    }

    fn set_error_handler_mode(&mut self, mode: ErrorHandlerMode) {
        self.error_handler_mode = mode;
    }

    fn create_simple_window(
        &mut self,
        parent: Window,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        bw: u32,
        _border: Pixel,
        _bg: Pixel,
    ) -> Window {
        self.add_window(MockWindow {
            x,
            y,
            w: w.max(1) as i32,
            h: h.max(1) as i32,
            bw: bw as i32,
            parent,
            ..Default::default()
        })
    }

    fn create_bar_window(&mut self, x: i32, y: i32, w: u32, h: u32) -> Window {
        self.add_window(MockWindow {
            x,
            y,
            w: w.max(1) as i32,
            h: h.max(1) as i32,
            override_redirect: true,
            parent: self.root,
            ..Default::default()
        })
    }

    fn destroy_window(&mut self, win: Window) {
        self.windows.remove(&win);
        self.tree_order.retain(|&w| w != win);
    }

    fn map_window(&mut self, win: Window) {
        if let Some(w) = self.windows.get_mut(&win) {
            w.mapped = true;
        }
    }

    fn map_raised(&mut self, win: Window) {
        if let Some(w) = self.windows.get_mut(&win) {
            w.mapped = true;
        }
        self.raised_windows.push(win);
    }

    fn unmap_window(&mut self, win: Window) {
        if let Some(w) = self.windows.get_mut(&win) {
            w.mapped = false;
        }
    }

    fn move_window(&mut self, win: Window, x: i32, y: i32) {
        if let Some(w) = self.windows.get_mut(&win) {
            w.x = x;
            w.y = y;
        }
    }

    fn move_resize_window(&mut self, win: Window, x: i32, y: i32, w: u32, h: u32) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.x = x;
            mw.y = y;
            mw.w = w.max(1) as i32;
            mw.h = h.max(1) as i32;
        }
    }

    fn raise_window(&mut self, win: Window) {
        self.raised_windows.push(win);
    }

    fn configure_window(
        &mut self,
        win: Window,
        mask: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bw: i32,
        _sibling: Window,
        _stack_mode: u32,
    ) {
        if let Some(mw) = self.windows.get_mut(&win) {
            if (mask & CW_X) != 0 {
                mw.x = x;
            }
            if (mask & CW_Y) != 0 {
                mw.y = y;
            }
            if (mask & CW_WIDTH) != 0 {
                mw.w = w.max(1);
            }
            if (mask & CW_HEIGHT) != 0 {
                mw.h = h.max(1);
            }
            if (mask & CW_BORDER_WIDTH) != 0 {
                mw.bw = bw.max(0);
            }
        }
    }

    fn set_window_border_scheme(&mut self, win: Window, scheme: ColorSchemeId) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.border_scheme = Some(scheme);
        }
    }

    fn change_window_root_attrs(&mut self, win: Window, event_mask: u64, _cursor: CursorKind) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.event_mask = event_mask;
        }
    }

    fn change_window_back_pixel_scheme(&mut self, win: Window, scheme: ColorSchemeId) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.bg_scheme = Some(scheme);
        }
    }

    fn change_window_systray_attrs(
        &mut self,
        win: Window,
        event_mask: u64,
        override_redirect: bool,
        scheme: ColorSchemeId,
    ) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.event_mask = event_mask;
            mw.override_redirect = override_redirect;
            mw.bg_scheme = Some(scheme);
        }
    }

    fn select_input(&mut self, win: Window, mask: u64) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.event_mask = mask;
        }
    }

    fn define_cursor(&mut self, _win: Window, _cursor: CursorKind) {}

    fn set_class_hint(&mut self, win: Window, res_name: &str, res_class: &str) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.instance_name = res_name.to_string();
            mw.class_name = res_class.to_string();
        }
    }

    fn reparent_window(&mut self, win: Window, parent: Window, x: i32, y: i32) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.parent = parent;
            mw.x = x;
            mw.y = y;
        }
    }

    fn add_to_save_set(&mut self, win: Window) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.in_save_set = true;
        }
    }

    fn grab_server(&mut self) {
        self.server_grabbed = true;
    }

    fn ungrab_server(&mut self) {
        self.server_grabbed = false;
    }

    fn set_close_down_destroy_all(&mut self) {
        self.close_down_destroy_all_count += 1;
    }

    fn kill_client(&mut self, win: Window) {
        self.killed_clients.push(win);
    }

    fn grab_pointer(&mut self, _root: Window, _mask: u64, _cursor: CursorKind) -> bool {
        if self.grab_pointer_ok {
            self.pointer_grabbed = true;
            true
        } else {
            false
        }
    }

    fn ungrab_pointer(&mut self) {
        self.pointer_grabbed = false;
    }

    fn warp_pointer(&mut self, dst: Window, x: i32, y: i32) {
        self.warps.push((dst, x, y));
    }

    fn allow_events_replay_pointer(&mut self) {
        self.replay_pointer_count += 1;
    }

    fn grab_button(
        &mut self,
        button: u32,
        modifiers: u32,
        win: Window,
        _event_mask: u32,
        pointer_async: bool,
    ) {
        self.grabbed_buttons
            .push((win, button, modifiers, pointer_async));
    }

    fn ungrab_button(&mut self, _button: u32, _modifiers: u32, win: Window) {
        self.grabbed_buttons.retain(|&(w, _, _, _)| w != win);
    }

    fn grab_key(&mut self, keycode: u32, modifiers: u32, _win: Window) {
        self.grabbed_keys.push((keycode, modifiers));
    }

    fn ungrab_key(&mut self, _keycode: u32, _modifiers: u32, _win: Window) {
        self.grabbed_keys.clear();
    }

    fn ungrab_keyboard(&mut self) {
        self.ungrab_keyboard_count += 1;
    }

    fn get_keyboard_mapping(&mut self) -> (u32, u32, Vec<KeySym>) {
        if self.keymap.is_empty() {
            return (0, 0, Vec::new());
        }
        let start = *self.keymap.keys().min().unwrap();
        let end = *self.keymap.keys().max().unwrap();
        let mut syms = vec![0u64; (end - start + 1) as usize];
        for (&kc, &ks) in &self.keymap {
            syms[(kc - start) as usize] = ks;
        }
        (start, 1, syms)
    }

    fn get_modifier_mapping(&mut self) -> (usize, Vec<u8>) {
        self.modifier_map.clone()
    }

    fn keysym_to_keycode(&mut self, ks: KeySym) -> u8 {
        if ks == XK_NUM_LOCK {
            self.numlock_keycode
        } else {
            self.keymap
                .iter()
                .find_map(|(&kc, &sym)| (sym == ks).then_some(kc as u8))
                .unwrap_or(0)
        }
    }

    fn keycode_to_keysym(&mut self, keycode: u32, _idx: u32) -> KeySym {
        self.keymap.get(&keycode).copied().unwrap_or(0)
    }

    fn refresh_keyboard_mapping(
        &mut self,
        _win: Window,
        _request: u32,
        _first_keycode: u32,
        _count: u32,
    ) {
    }

    fn set_input_focus(&mut self, win: Window) {
        self.input_focus = win;
    }

    fn query_pointer(&mut self, _root: Window) -> Option<(i32, i32)> {
        self.pointer_pos
    }

    fn query_tree(&mut self, _root: Window) -> Vec<Window> {
        self.tree_order.clone()
    }

    fn get_window_attributes(&mut self, win: Window) -> Option<WindowAttributes> {
        self.windows.get(&win).map(|w| WindowAttributes {
            x: w.x,
            y: w.y,
            width: w.w,
            height: w.h,
            border_width: w.bw,
            override_redirect: w.override_redirect,
            map_state: if w.mapped { IS_VIEWABLE } else { 0 },
        })
    }

    fn get_transient_for_hint(&mut self, win: Window) -> Option<Window> {
        self.windows
            .get(&win)
            .and_then(|w| w.transient_for)
            .filter(|&t| t != NONE_WIN)
    }

    fn get_class_hint(&mut self, win: Window) -> (String, String) {
        self.windows
            .get(&win)
            .map(|w| (w.class_name.clone(), w.instance_name.clone()))
            .unwrap_or_default()
    }

    fn get_wm_normal_hints(&mut self, win: Window) -> WmNormalHints {
        self.windows
            .get(&win)
            .map(|w| w.normal_hints)
            .unwrap_or_default()
    }

    fn get_wm_hints(&mut self, win: Window) -> Option<WmHints> {
        self.windows.get(&win).and_then(|w| w.wm_hints)
    }

    fn set_wm_hints_urgency(&mut self, win: Window, urg: bool) {
        if let Some(mw) = self.windows.get_mut(&win)
            && let Some(wmh) = mw.wm_hints.as_mut()
        {
            if urg {
                wmh.flags |= X_URGENCY_HINT;
            } else {
                wmh.flags &= !X_URGENCY_HINT;
            }
        }
    }

    fn get_wm_protocols(&mut self, win: Window) -> Vec<Atom> {
        self.windows
            .get(&win)
            .map(|w| w.protocols.clone())
            .unwrap_or_default()
    }

    fn get_atom_prop(&mut self, win: Window, prop: Atom, _req: Atom) -> Atom {
        self.windows
            .get(&win)
            .and_then(|w| w.atom_props.get(&prop))
            .and_then(|v| v.first().copied())
            .unwrap_or(0)
    }

    fn get_xembed_info_flags(&mut self, win: Window, _xembed_info_atom: Atom) -> Option<u64> {
        self.windows
            .get(&win)
            .and_then(|w| w.xembed_info.as_ref())
            .and_then(|v| v.get(1).copied())
    }

    fn get_state(&mut self, win: Window, _wm_state_atom: Atom) -> i32 {
        self.windows
            .get(&win)
            .and_then(|w| w.wm_state)
            .unwrap_or(-1)
    }

    fn get_text_prop(&mut self, win: Window, atom: Atom) -> Option<String> {
        self.windows
            .get(&win)
            .and_then(|w| w.text_props.get(&atom))
            .cloned()
    }

    fn change_prop_atoms(&mut self, win: Window, prop: Atom, append: bool, atoms: &[Atom]) {
        if let Some(mw) = self.windows.get_mut(&win) {
            let entry = mw.atom_props.entry(prop).or_default();
            if !append {
                entry.clear();
            }
            entry.extend_from_slice(atoms);
        }
    }

    fn change_prop_window(&mut self, win: Window, prop: Atom, append: bool, val: Window) {
        if let Some(mw) = self.windows.get_mut(&win) {
            let entry = mw.window_props.entry(prop).or_default();
            if !append {
                entry.clear();
            }
            entry.push(val);
        }
    }

    fn change_prop_cardinal(&mut self, win: Window, prop: Atom, val: u64) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.cardinal_props.insert(prop, val);
        }
    }

    fn change_prop_string(&mut self, win: Window, prop: Atom, _type_atom: Atom, val: &str) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.text_props.insert(prop, val.to_string());
        }
    }

    fn change_prop_wm_state(&mut self, win: Window, _wm_state_atom: Atom, state: u64) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.wm_state = Some(state as i32);
        }
    }

    fn delete_property(&mut self, win: Window, prop: Atom) {
        if let Some(mw) = self.windows.get_mut(&win) {
            mw.atom_props.remove(&prop);
            mw.window_props.remove(&prop);
            mw.cardinal_props.remove(&prop);
            mw.text_props.remove(&prop);
        }
    }

    fn send_configure_event(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32, bw: i32) {
        self.sent_configures.push(SentConfigureEvent {
            win,
            x,
            y,
            w,
            h,
            bw,
        });
    }

    fn send_client_message(&mut self, win: Window, msg_type: Atom, mask: u64, data: [u64; 5]) {
        self.sent_messages.push(SentClientMessage {
            win,
            msg_type,
            mask,
            data,
        });
    }

    fn set_selection_owner(&mut self, sel: Atom, win: Window) {
        if self.allow_selection_owner {
            self.selections.insert(sel, win);
        }
    }

    fn get_selection_owner(&mut self, sel: Atom) -> Window {
        self.selections.get(&sel).copied().unwrap_or(NONE_WIN)
    }

    fn next_event(&mut self) -> Option<XEvent> {
        self.events.pop_front()
    }

    fn mask_event(&mut self, mask: u64) -> Option<XEvent> {
        let idx = self
            .mask_events
            .iter()
            .position(|ev| crate::x11::event_matches_mask(ev, mask))?;
        self.mask_events.remove(idx)
    }

    fn drain_enter_notify(&mut self) {
        self.drain_enter_count += 1;
    }

    fn xinerama_query_screens(&mut self) -> Option<Vec<RawRect>> {
        self.xinerama_screens.clone()
    }

    fn primary_font_height(&self) -> i32 {
        self.font_height
    }

    fn scheme_bg_pixel(&self, scheme: ColorSchemeId) -> Pixel {
        match scheme {
            ColorSchemeId::Norm => 0xFF222222,
            ColorSchemeId::Sel => 0xFF005577,
        }
    }

    fn drw_resize(&mut self, w: i32, h: i32) {
        self.drw_size = (w.max(1), h.max(1));
    }

    fn drw_set_scheme(&mut self, scheme: ColorSchemeId) {
        self.active_scheme = scheme;
    }

    fn drw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, filled: bool, invert: bool) {
        self.draw_ops.push(DrawOp::Rect {
            x,
            y,
            w,
            h,
            filled,
            invert,
            scheme: self.active_scheme,
        });
    }

    fn drw_polygon(
        &mut self,
        x: i32,
        y: i32,
        _ow: i32,
        _oh: i32,
        sw: i32,
        sh: i32,
        _points: &[(i32, i32)],
        _shape: u32,
        filled: bool,
    ) {
        self.draw_ops.push(DrawOp::Polygon {
            x,
            y,
            sw,
            sh,
            filled,
            scheme: self.active_scheme,
        });
    }

    fn drw_text(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        text: &str,
        invert: bool,
    ) -> i32 {
        self.draw_ops.push(DrawOp::Text {
            x,
            y,
            w,
            h,
            lpad,
            text: text.to_string(),
            invert,
            scheme: self.active_scheme,
        });
        x + w as i32
    }

    fn drw_text_width(&mut self, text: &str) -> u32 {
        (text.chars().count() as u32) * self.char_width
    }

    fn drw_map(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32) {
        self.draw_ops.push(DrawOp::Map { win, x, y, w, h });
    }

    fn fill_systray_bg(&mut self, _tray_win: Window, _w: u32, _h: u32, _scheme: ColorSchemeId) {}

    fn spawn(&mut self, argv: &[String]) {
        self.spawned_cmds.push(argv.to_vec());
    }

    fn spawn_wait(&mut self, argv: &[String]) -> i32 {
        self.spawn_wait_cmds.push(argv.to_vec());
        0
    }

    fn run_osd(&mut self, action: crate::types::OsdAction) {
        self.osd_actions.push(action);
    }
}
