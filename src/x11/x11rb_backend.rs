//! Production pure-Rust X11 backend backed by `x11rb` (`RustConnection`), Xinerama,
//! and our pure-Rust [`Drw`] (`fontdb` + `swash`) drawing engine.

use std::collections::VecDeque;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xinerama;
use x11rb::protocol::xproto::{
    Allow, AtomEnum, BackPixmap, ButtonIndex, CONFIGURE_NOTIFY_EVENT, ChangeWindowAttributesAux,
    ClientMessageEvent, CloseDown, ConfigureNotifyEvent, ConfigureWindowAux, ConnectionExt,
    CreateWindowAux, EventMask, GrabMode, GrabStatus, InputFocus, ModMask, PropMode, SetMode,
    StackMode, WindowClass,
};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;
use x11rb::x11_utils::X11Error as ProtocolX11Error;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME as X11_CURRENT_TIME, NONE};

use crate::config::Config;
use crate::util;
use crate::x11::consts::*;
use crate::x11::drw::{ColorScheme, Drw};
use crate::x11::{
    Atom, ColorSchemeId, Cursor, CursorKind, ErrorHandlerMode, KeySym, NextEvent, Pixel, RawRect,
    Window, WindowAttributes, WmHints, WmNormalHints, X11Backend, X11Error, XEvent,
    event_matches_mask,
};

// Core X11 protocol request opcodes from <X11/Xproto.h>.
const X_CONFIGURE_WINDOW: u8 = 12;
const X_GRAB_BUTTON: u8 = 28;
const X_GRAB_KEY: u8 = 33;
const X_SET_INPUT_FOCUS: u8 = 42;
const X_COPY_AREA: u8 = 62;
const X_POLY_SEGMENT: u8 = 66;
const X_POLY_FILL_RECTANGLE: u8 = 70;
const X_PUT_IMAGE: u8 = 72;
const X_POLY_TEXT8: u8 = 74;

const P_SIZE: u32 = 1 << 3;

/// Convert an `x11rb` protocol [`Event`] into our typed [`XEvent`].
pub fn decode_x11rb_event(ev: Event) -> Option<XEvent> {
    let send_event = !ev.server_generated();
    let decoded = match ev {
        Event::Error(_) => return None,
        Event::ButtonPress(b) => XEvent::ButtonPress {
            win: u64::from(b.event),
            x: i32::from(b.event_x),
            y: i32::from(b.event_y),
            button: u32::from(b.detail),
            state: u32::from(u16::from(b.state)),
        },
        Event::ButtonRelease(b) => XEvent::ButtonRelease {
            win: u64::from(b.event),
            x: i32::from(b.event_x),
            y: i32::from(b.event_y),
            button: u32::from(b.detail),
            state: u32::from(u16::from(b.state)),
        },
        Event::ClientMessage(cm) => {
            let d = cm.data.as_data32();
            XEvent::ClientMessage {
                win: u64::from(cm.window),
                message_type: u64::from(cm.type_),
                format: i32::from(cm.format),
                data: [
                    u64::from(d[0]),
                    u64::from(d[1]),
                    u64::from(d[2]),
                    u64::from(d[3]),
                    u64::from(d[4]),
                ],
            }
        }
        Event::ConfigureRequest(cr) => XEvent::ConfigureRequest {
            win: u64::from(cr.window),
            value_mask: u32::from(u16::from(cr.value_mask)),
            x: i32::from(cr.x),
            y: i32::from(cr.y),
            w: i32::from(cr.width),
            h: i32::from(cr.height),
            bw: i32::from(cr.border_width),
            above: u64::from(cr.sibling),
            detail: match cr.stack_mode {
                StackMode::ABOVE => 0,
                StackMode::BELOW => 1,
                StackMode::TOP_IF => 2,
                StackMode::BOTTOM_IF => 3,
                StackMode::OPPOSITE => 4,
                _ => 0,
            },
        },
        Event::ConfigureNotify(cn) => XEvent::ConfigureNotify {
            win: u64::from(cn.window),
            x: i32::from(cn.x),
            y: i32::from(cn.y),
            w: i32::from(cn.width),
            h: i32::from(cn.height),
        },
        Event::DestroyNotify(dn) => XEvent::DestroyNotify {
            win: u64::from(dn.window),
        },
        Event::EnterNotify(en) => XEvent::EnterNotify {
            win: u64::from(en.event),
            mode: i32::from(u8::from(en.mode)),
            detail: i32::from(u8::from(en.detail)),
        },
        Event::Expose(ex) => XEvent::Expose {
            win: u64::from(ex.window),
            count: i32::from(ex.count),
        },
        Event::FocusIn(fi) => XEvent::FocusIn {
            win: u64::from(fi.event),
        },
        Event::KeyPress(kp) => XEvent::KeyPress {
            win: u64::from(kp.event),
            keycode: u32::from(kp.detail),
            state: u32::from(u16::from(kp.state)),
        },
        Event::MappingNotify(mn) => XEvent::MappingNotify {
            win: 0,
            request: i32::from(u8::from(mn.request)),
            first_keycode: i32::from(mn.first_keycode),
            count: i32::from(mn.count),
        },
        Event::MapRequest(mr) => XEvent::MapRequest {
            win: u64::from(mr.window),
        },
        Event::MotionNotify(m) => XEvent::MotionNotify {
            win: u64::from(m.event),
            x: i32::from(m.event_x),
            y: i32::from(m.event_y),
            x_root: i32::from(m.root_x),
            y_root: i32::from(m.root_y),
            time: u64::from(m.time),
        },
        Event::PropertyNotify(p) => XEvent::PropertyNotify {
            win: u64::from(p.window),
            atom: u64::from(p.atom),
            state: i32::from(u8::from(p.state)),
        },
        Event::ResizeRequest(r) => XEvent::ResizeRequest {
            win: u64::from(r.window),
            w: i32::from(r.width),
            h: i32::from(r.height),
        },
        Event::UnmapNotify(u) => XEvent::UnmapNotify {
            win: u64::from(u.window),
            send_event,
        },
        other => XEvent::Other {
            ev_type: u32::from(other.raw_response_type() & 0x7F),
            win: 0,
        },
    };
    Some(decoded)
}

fn is_ignored_x11_error(err: &ProtocolX11Error) -> bool {
    let req = err.major_opcode;
    let kind = err.error_kind;
    kind == ErrorKind::Window
        || (req == X_SET_INPUT_FOCUS && kind == ErrorKind::Match)
        || (req == X_POLY_TEXT8 && kind == ErrorKind::Drawable)
        || (req == X_POLY_FILL_RECTANGLE && kind == ErrorKind::Drawable)
        || (req == X_POLY_SEGMENT && kind == ErrorKind::Drawable)
        || (req == X_PUT_IMAGE && kind == ErrorKind::Drawable)
        || (req == X_CONFIGURE_WINDOW && kind == ErrorKind::Match)
        || (req == X_GRAB_BUTTON && kind == ErrorKind::Access)
        || (req == X_GRAB_KEY && kind == ErrorKind::Access)
        || (req == X_COPY_AREA && kind == ErrorKind::Drawable)
}

fn create_font_cursor(conn: &RustConnection, cursor_font: u32, shape: u32) -> Cursor {
    let Ok(cid) = conn.generate_id() else {
        return 0;
    };
    let _ = conn.create_glyph_cursor(
        cid,
        cursor_font,
        cursor_font,
        shape as u16,
        (shape + 1) as u16,
        0,
        0,
        0,
        0xFFFF,
        0xFFFF,
        0xFFFF,
    );
    u64::from(cid)
}

/// Pure-Rust live X11 backend owning the `x11rb` connection, drawing surface, schemes, and cursors.
pub struct X11rbBackend {
    conn: Arc<RustConnection>,
    screen_num: usize,
    root: Window,
    drw: Drw,
    scheme_norm: ColorScheme,
    scheme_sel: ColorScheme,
    active_scheme: ColorSchemeId,
    cur_normal: Cursor,
    cur_resize: Cursor,
    cur_move: Cursor,
    error_mode: ErrorHandlerMode,
    pending_events: VecDeque<XEvent>,
    wm_protocols_atom: u32,
    kbd_min_keycode: u32,
    kbd_keysyms_per_keycode: u32,
    kbd_keysyms: Vec<KeySym>,
    modmap_per_mod: usize,
    modmap_keycodes: Vec<u8>,
    modmap_cached: bool,
    wake_stream: Option<UnixStream>,
}

impl X11rbBackend {
    /// Open the X11 display, check for an existing WM (unless `check_other_wm` is false),
    /// initialize fonts, color schemes, and cursors.
    pub fn connect(
        display_name: Option<&str>,
        cfg: &Config,
        check_other_wm: bool,
    ) -> Result<Self, X11Error> {
        let dpy_arg = display_name.filter(|s| !s.is_empty());
        let (conn, screen_num) =
            RustConnection::connect(dpy_arg).map_err(|_| X11Error::CannotOpenDisplay)?;
        let conn = Arc::new(conn);

        let screen = &conn.setup().roots[screen_num];
        let root = u64::from(screen.root);
        let sw = i32::from(screen.width_in_pixels).max(1);
        let sh = i32::from(screen.height_in_pixels).max(1);

        if check_other_wm {
            let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT);
            if let Ok(cookie) = conn.change_window_attributes(screen.root, &aux)
                && cookie.check().is_err()
            {
                return Err(X11Error::AnotherWmRunning);
            }
        }

        let mut drw = Drw::create(Arc::clone(&conn), screen_num, root, sw, sh)?;

        // Pipeline cursor creation, WM_PROTOCOLS intern, and keyboard mapping fetch
        // before font loading so the X server processes them while we read font bytes.
        let (cur_normal, cur_resize, cur_move) = if let Ok(fid) = conn.generate_id() {
            let _ = conn.open_font(fid, b"cursor");
            let c_norm = create_font_cursor(&conn, fid, XC_LEFT_PTR);
            let c_res = create_font_cursor(&conn, fid, XC_SIZING);
            let c_mov = create_font_cursor(&conn, fid, XC_FLEUR);
            let _ = conn.close_font(fid);
            (c_norm, c_res, c_mov)
        } else {
            (0, 0, 0)
        };

        let wm_protocols_cookie = conn.intern_atom(false, b"WM_PROTOCOLS").ok();
        let min_kc = conn.setup().min_keycode;
        let max_kc = conn.setup().max_keycode;
        let kbd_cookie = if max_kc >= min_kc {
            conn.get_keyboard_mapping(min_kc, max_kc - min_kc + 1).ok()
        } else {
            None
        };
        let modmap_cookie = conn.get_modifier_mapping().ok();
        let _ = conn.prefetch_extension_information(xinerama::X11_EXTENSION_NAME);
        let _ = conn.flush();

        if drw.fontset_create(&cfg.fonts) == 0 {
            return Err(X11Error::NoFontsLoaded);
        }

        let scheme_norm =
            drw.scm_create(&cfg.norm_colors.0, &cfg.norm_colors.1, &cfg.norm_colors.2)?;
        let scheme_sel = drw.scm_create(&cfg.sel_colors.0, &cfg.sel_colors.1, &cfg.sel_colors.2)?;

        let wm_protocols_atom = wm_protocols_cookie
            .and_then(|c| c.reply().ok())
            .map_or(0, |r| r.atom);

        let (kbd_min_keycode, kbd_keysyms_per_keycode, kbd_keysyms) = kbd_cookie
            .and_then(|c| c.reply().ok())
            .map_or((0, 0, Vec::new()), |reply| {
                (
                    u32::from(min_kc),
                    u32::from(reply.keysyms_per_keycode),
                    reply.keysyms.into_iter().map(u64::from).collect(),
                )
            });

        let (modmap_per_mod, modmap_keycodes, modmap_cached) = modmap_cookie
            .and_then(|c| c.reply().ok())
            .map_or((0, Vec::new(), false), |reply| {
                (
                    usize::from(reply.keycodes_per_modifier()),
                    reply.keycodes,
                    true,
                )
            });

        let backend = Self {
            conn,
            screen_num,
            root,
            drw,
            scheme_norm,
            scheme_sel,
            active_scheme: ColorSchemeId::Norm,
            cur_normal,
            cur_resize,
            cur_move,
            error_mode: ErrorHandlerMode::Normal,
            pending_events: VecDeque::new(),
            wm_protocols_atom,
            kbd_min_keycode,
            kbd_keysyms_per_keycode,
            kbd_keysyms,
            modmap_per_mod,
            modmap_keycodes,
            modmap_cached,
            wake_stream: None,
        };
        let _ = backend.conn.flush();
        Ok(backend)
    }

    /// Shared `x11rb` connection handle (for safe live integration tests).
    pub fn connection(&self) -> Arc<RustConnection> {
        Arc::clone(&self.conn)
    }

    /// Mutable access to the underlying [`Drw`] engine (for direct live X11 tests).
    pub fn drw_mut(&mut self) -> &mut Drw {
        &mut self.drw
    }

    /// Reference to an allocated [`ColorScheme`].
    pub fn scheme(&self, id: ColorSchemeId) -> &ColorScheme {
        match id {
            ColorSchemeId::Norm => &self.scheme_norm,
            ColorSchemeId::Sel => &self.scheme_sel,
        }
    }

    fn cursor_id(&self, kind: CursorKind) -> Cursor {
        match kind {
            CursorKind::Normal => self.cur_normal,
            CursorKind::Resize => self.cur_resize,
            CursorKind::Move => self.cur_move,
        }
    }

    fn handle_protocol_error(&self, err: &ProtocolX11Error) {
        match self.error_mode {
            ErrorHandlerMode::Dummy => {}
            ErrorHandlerMode::Start => {
                eprintln!("dwm: another window manager is already running");
            }
            ErrorHandlerMode::Normal => {
                if !is_ignored_x11_error(err) {
                    eprintln!(
                        "dwm: fatal error: request code={}, error code={}",
                        err.major_opcode, err.error_code
                    );
                }
            }
        }
    }

    fn poll_all_into_pending(&mut self) {
        while let Ok(Some(ev)) = self.conn.poll_for_event() {
            match ev {
                Event::Error(err) => self.handle_protocol_error(&err),
                other => {
                    if let Some(decoded) = decode_x11rb_event(other) {
                        self.pending_events.push_back(decoded);
                    }
                }
            }
        }
    }

    fn reload_keyboard_mapping(&mut self) {
        let min_kc = self.conn.setup().min_keycode;
        let max_kc = self.conn.setup().max_keycode;
        if max_kc < min_kc {
            self.kbd_min_keycode = 0;
            self.kbd_keysyms_per_keycode = 0;
            self.kbd_keysyms.clear();
            return;
        }
        let count = max_kc - min_kc + 1;
        if let Ok(cookie) = self.conn.get_keyboard_mapping(min_kc, count)
            && let Ok(reply) = cookie.reply()
        {
            self.kbd_min_keycode = u32::from(min_kc);
            self.kbd_keysyms_per_keycode = u32::from(reply.keysyms_per_keycode);
            self.kbd_keysyms = reply.keysyms.into_iter().map(u64::from).collect();
        }
    }

    /// Helper for tests: read raw bytes from an 8-bit text property, truncated to 255 bytes like `dwm.c`.
    pub fn get_text_prop_raw_bytes(&mut self, win: Window, atom: Atom) -> Option<Vec<u8>> {
        let reply = self
            .conn
            .get_property(false, win as u32, atom as u32, AtomEnum::ANY, 0, 256)
            .ok()?
            .reply()
            .ok()?;
        if reply.format != 8 || reply.value.is_empty() {
            return None;
        }
        let end = reply
            .value
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(reply.value.len())
            .min(255);
        Some(reply.value[..end].to_vec())
    }

    fn get_property_u32(&self, win: Window, prop: Atom, req: Atom, long_len: u32) -> Vec<u64> {
        let Ok(cookie) =
            self.conn
                .get_property(false, win as u32, prop as u32, req as u32, 0, long_len)
        else {
            return Vec::new();
        };
        let Ok(reply) = cookie.reply() else {
            return Vec::new();
        };
        if reply.format != 32 {
            return Vec::new();
        }
        reply
            .value32()
            .map(|iter| iter.map(u64::from).collect())
            .unwrap_or_default()
    }
}

impl X11Backend for X11rbBackend {
    fn screen(&self) -> i32 {
        self.screen_num as i32
    }

    fn root(&self) -> Window {
        self.root
    }

    fn display_width(&self) -> i32 {
        i32::from(self.conn.setup().roots[self.screen_num].width_in_pixels).max(1)
    }

    fn display_height(&self) -> i32 {
        i32::from(self.conn.setup().roots[self.screen_num].height_in_pixels).max(1)
    }

    fn sync(&mut self, discard: bool) {
        let _ = self
            .conn
            .get_input_focus()
            .ok()
            .and_then(|c| c.reply().ok());
        self.poll_all_into_pending();
        if discard {
            self.pending_events.clear();
        }
    }

    fn intern_atom(&mut self, name: &str, only_if_exists: bool) -> Atom {
        self.conn
            .intern_atom(only_if_exists, name.as_bytes())
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or(0, |r| u64::from(r.atom))
    }

    fn intern_atoms(&mut self, names: &[&str], only_if_exists: bool) -> Vec<Atom> {
        let cookies: Vec<_> = names
            .iter()
            .map(|name| self.conn.intern_atom(only_if_exists, name.as_bytes()).ok())
            .collect();
        cookies
            .into_iter()
            .map(|cookie| {
                cookie
                    .and_then(|c| c.reply().ok())
                    .map_or(0, |r| u64::from(r.atom))
            })
            .collect()
    }

    fn set_error_handler_mode(&mut self, mode: ErrorHandlerMode) {
        self.error_mode = mode;
    }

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
    ) -> Window {
        let Ok(wid) = self.conn.generate_id() else {
            return 0;
        };
        let aux = CreateWindowAux::new()
            .border_pixel(border as u32)
            .background_pixel(bg as u32);
        let _ = self.conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            wid,
            parent as u32,
            x as i16,
            y as i16,
            w.max(1) as u16,
            h.max(1) as u16,
            bw as u16,
            WindowClass::COPY_FROM_PARENT,
            COPY_FROM_PARENT,
            &aux,
        );
        u64::from(wid)
    }

    fn create_bar_window(&mut self, x: i32, y: i32, w: u32, h: u32) -> Window {
        let Ok(wid) = self.conn.generate_id() else {
            return 0;
        };
        let screen = &self.conn.setup().roots[self.screen_num];
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixmap(u32::from(BackPixmap::PARENT_RELATIVE))
            .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE);
        let _ = self.conn.create_window(
            screen.root_depth,
            wid,
            self.root as u32,
            x as i16,
            y as i16,
            w.max(1) as u16,
            h.max(1) as u16,
            0,
            WindowClass::COPY_FROM_PARENT,
            screen.root_visual,
            &aux,
        );
        u64::from(wid)
    }

    fn destroy_window(&mut self, win: Window) {
        let _ = self.conn.destroy_window(win as u32);
    }

    fn map_window(&mut self, win: Window) {
        let _ = self.conn.map_window(win as u32);
    }

    fn map_raised(&mut self, win: Window) {
        let _ = self.conn.configure_window(
            win as u32,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        );
        let _ = self.conn.map_window(win as u32);
    }

    fn unmap_window(&mut self, win: Window) {
        let _ = self.conn.unmap_window(win as u32);
    }

    fn move_window(&mut self, win: Window, x: i32, y: i32) {
        let _ = self
            .conn
            .configure_window(win as u32, &ConfigureWindowAux::new().x(x).y(y));
        let _ = self.conn.flush();
    }

    fn move_resize_window(&mut self, win: Window, x: i32, y: i32, w: u32, h: u32) {
        let _ = self.conn.configure_window(
            win as u32,
            &ConfigureWindowAux::new()
                .x(x)
                .y(y)
                .width(w.max(1))
                .height(h.max(1)),
        );
        let _ = self.conn.flush();
    }

    fn raise_window(&mut self, win: Window) {
        let _ = self.conn.configure_window(
            win as u32,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        );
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
        sibling: Window,
        stack_mode: u32,
    ) {
        let mut aux = ConfigureWindowAux::new();
        if (mask & CW_X) != 0 {
            aux = aux.x(x);
        }
        if (mask & CW_Y) != 0 {
            aux = aux.y(y);
        }
        if (mask & CW_WIDTH) != 0 {
            aux = aux.width(w.max(1) as u32);
        }
        if (mask & CW_HEIGHT) != 0 {
            aux = aux.height(h.max(1) as u32);
        }
        if (mask & CW_BORDER_WIDTH) != 0 {
            aux = aux.border_width(bw.max(0) as u32);
        }
        if (mask & CW_SIBLING) != 0 {
            aux = aux.sibling(sibling as u32);
        }
        if (mask & CW_STACK_MODE) != 0 {
            let sm = match stack_mode {
                0 => StackMode::ABOVE,
                1 => StackMode::BELOW,
                2 => StackMode::TOP_IF,
                3 => StackMode::BOTTOM_IF,
                4 => StackMode::OPPOSITE,
                _ => StackMode::ABOVE,
            };
            aux = aux.stack_mode(sm);
        }
        let _ = self.conn.configure_window(win as u32, &aux);
    }

    fn set_window_border_scheme(&mut self, win: Window, scheme: ColorSchemeId) {
        let pixel = self.scheme(scheme).border_pixel as u32;
        let _ = self.conn.change_window_attributes(
            win as u32,
            &ChangeWindowAttributesAux::new().border_pixel(pixel),
        );
    }

    fn change_window_root_attrs(&mut self, win: Window, event_mask: u64, cursor: CursorKind) {
        let cur = self.cursor_id(cursor) as u32;
        let _ = self.conn.change_window_attributes(
            win as u32,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::from(event_mask as u32))
                .cursor(cur),
        );
    }

    fn change_window_back_pixel_scheme(&mut self, win: Window, scheme: ColorSchemeId) {
        let pixel = self.scheme(scheme).bg_pixel as u32;
        let _ = self.conn.change_window_attributes(
            win as u32,
            &ChangeWindowAttributesAux::new().background_pixel(pixel),
        );
    }

    fn change_window_systray_attrs(
        &mut self,
        win: Window,
        event_mask: u64,
        override_redirect: bool,
        scheme: ColorSchemeId,
    ) {
        let pixel = self.scheme(scheme).bg_pixel as u32;
        let _ = self.conn.change_window_attributes(
            win as u32,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::from(event_mask as u32))
                .override_redirect(u32::from(override_redirect))
                .background_pixel(pixel),
        );
    }

    fn select_input(&mut self, win: Window, mask: u64) {
        let _ = self.conn.change_window_attributes(
            win as u32,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::from(mask as u32)),
        );
    }

    fn define_cursor(&mut self, win: Window, cursor: CursorKind) {
        let cur = self.cursor_id(cursor) as u32;
        let _ = self
            .conn
            .change_window_attributes(win as u32, &ChangeWindowAttributesAux::new().cursor(cur));
    }

    fn set_class_hint(&mut self, win: Window, res_name: &str, res_class: &str) {
        let mut data = Vec::with_capacity(res_name.len() + res_class.len() + 2);
        data.extend_from_slice(res_name.as_bytes());
        data.push(0);
        data.extend_from_slice(res_class.as_bytes());
        data.push(0);
        let _ = self.conn.change_property8(
            PropMode::REPLACE,
            win as u32,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            &data,
        );
    }

    fn reparent_window(&mut self, win: Window, parent: Window, x: i32, y: i32) {
        let _ = self
            .conn
            .reparent_window(win as u32, parent as u32, x as i16, y as i16);
    }

    fn add_to_save_set(&mut self, win: Window) {
        let _ = self.conn.change_save_set(SetMode::INSERT, win as u32);
    }

    fn grab_server(&mut self) {
        let _ = self.conn.grab_server();
    }

    fn ungrab_server(&mut self) {
        let _ = self.conn.ungrab_server();
    }

    fn set_close_down_destroy_all(&mut self) {
        let _ = self.conn.set_close_down_mode(CloseDown::DESTROY_ALL);
    }

    fn kill_client(&mut self, win: Window) {
        let _ = self.conn.kill_client(win as u32);
    }

    fn grab_pointer(&mut self, root: Window, mask: u64, cursor: CursorKind) -> bool {
        let cur = self.cursor_id(cursor) as u32;
        self.conn
            .grab_pointer(
                false,
                root as u32,
                EventMask::from(mask as u32),
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                NONE,
                cur,
                X11_CURRENT_TIME,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.status == GrabStatus::SUCCESS)
    }

    fn ungrab_pointer(&mut self) {
        let _ = self.conn.ungrab_pointer(X11_CURRENT_TIME);
    }

    fn warp_pointer(&mut self, dst: Window, x: i32, y: i32) {
        let _ = self
            .conn
            .warp_pointer(NONE, dst as u32, 0, 0, 0, 0, x as i16, y as i16);
    }

    fn allow_events_replay_pointer(&mut self) {
        let _ = self
            .conn
            .allow_events(Allow::REPLAY_POINTER, X11_CURRENT_TIME);
    }

    fn grab_button(
        &mut self,
        button: u32,
        modifiers: u32,
        win: Window,
        event_mask: u32,
        pointer_async: bool,
    ) {
        let _ = self.conn.grab_button(
            false,
            win as u32,
            EventMask::from(event_mask),
            if pointer_async {
                GrabMode::ASYNC
            } else {
                GrabMode::SYNC
            },
            GrabMode::SYNC,
            NONE,
            NONE,
            ButtonIndex::from(button as u8),
            ModMask::from(modifiers as u16),
        );
    }

    fn ungrab_button(&mut self, button: u32, modifiers: u32, win: Window) {
        let _ = self.conn.ungrab_button(
            ButtonIndex::from(button as u8),
            win as u32,
            ModMask::from(modifiers as u16),
        );
    }

    fn grab_key(&mut self, keycode: u32, modifiers: u32, win: Window) {
        let _ = self.conn.grab_key(
            true,
            win as u32,
            ModMask::from(modifiers as u16),
            keycode as u8,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        );
    }

    fn ungrab_key(&mut self, keycode: u32, modifiers: u32, win: Window) {
        let _ = self
            .conn
            .ungrab_key(keycode as u8, win as u32, ModMask::from(modifiers as u16));
    }

    fn ungrab_keyboard(&mut self) {
        let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        let _ = self.conn.flush();
    }

    fn get_keyboard_mapping(&mut self) -> (u32, u32, Vec<KeySym>) {
        if self.kbd_keysyms.is_empty() {
            self.reload_keyboard_mapping();
        }
        (
            self.kbd_min_keycode,
            self.kbd_keysyms_per_keycode,
            self.kbd_keysyms.clone(),
        )
    }

    fn get_modifier_mapping(&mut self) -> (usize, Vec<u8>) {
        if self.modmap_cached {
            return (self.modmap_per_mod, self.modmap_keycodes.clone());
        }
        let Ok(cookie) = self.conn.get_modifier_mapping() else {
            return (0, Vec::new());
        };
        let Ok(reply) = cookie.reply() else {
            return (0, Vec::new());
        };
        self.modmap_per_mod = usize::from(reply.keycodes_per_modifier());
        self.modmap_keycodes = reply.keycodes;
        self.modmap_cached = true;
        (self.modmap_per_mod, self.modmap_keycodes.clone())
    }

    fn keysym_to_keycode(&mut self, ks: KeySym) -> u8 {
        let skip = self.kbd_keysyms_per_keycode as usize;
        if skip == 0 || self.kbd_keysyms.is_empty() {
            return 0;
        }
        let num_kc = self.kbd_keysyms.len() / skip;
        for col in 0..skip {
            for i in 0..num_kc {
                if self.kbd_keysyms[i * skip + col] == ks {
                    return (self.kbd_min_keycode as usize + i) as u8;
                }
            }
        }
        0
    }

    fn keycode_to_keysym(&mut self, keycode: u32, idx: u32) -> KeySym {
        if keycode < self.kbd_min_keycode || idx >= self.kbd_keysyms_per_keycode {
            return 0;
        }
        let pos = (keycode - self.kbd_min_keycode) as usize * self.kbd_keysyms_per_keycode as usize
            + idx as usize;
        self.kbd_keysyms.get(pos).copied().unwrap_or(0)
    }

    fn refresh_keyboard_mapping(
        &mut self,
        _win: Window,
        _request: u32,
        _first_keycode: u32,
        _count: u32,
    ) {
        self.modmap_cached = false;
        self.reload_keyboard_mapping();
    }

    fn set_input_focus(&mut self, win: Window) {
        let _ = self
            .conn
            .set_input_focus(InputFocus::POINTER_ROOT, win as u32, X11_CURRENT_TIME);
    }

    fn query_pointer(&mut self, root: Window) -> Option<(i32, i32)> {
        let r = self.conn.query_pointer(root as u32).ok()?.reply().ok()?;
        Some((i32::from(r.root_x), i32::from(r.root_y)))
    }

    fn query_tree(&mut self, root: Window) -> Vec<Window> {
        self.conn
            .query_tree(root as u32)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.children.into_iter().map(u64::from).collect())
            .unwrap_or_default()
    }

    fn get_window_attributes(&mut self, win: Window) -> Option<WindowAttributes> {
        let attrs_cookie = self.conn.get_window_attributes(win as u32).ok()?;
        let geom_cookie = self.conn.get_geometry(win as u32).ok()?;
        // Always consume both replies so neither cookie leaks a BadWindow/BadDrawable error
        // into the asynchronous event stream when `win` is already destroyed.
        let attrs_res = attrs_cookie.reply();
        let geom_res = geom_cookie.reply();
        let attrs = attrs_res.ok()?;
        let geom = geom_res.ok()?;
        Some(WindowAttributes {
            x: i32::from(geom.x),
            y: i32::from(geom.y),
            width: i32::from(geom.width),
            height: i32::from(geom.height),
            border_width: i32::from(geom.border_width),
            override_redirect: attrs.override_redirect,
            map_state: i32::from(u8::from(attrs.map_state)),
        })
    }

    fn get_transient_for_hint(&mut self, win: Window) -> Option<Window> {
        let trans = self
            .get_property_u32(
                win,
                u64::from(u32::from(AtomEnum::WM_TRANSIENT_FOR)),
                u64::from(u32::from(AtomEnum::WINDOW)),
                1,
            )
            .first()
            .copied()?;
        if trans == 0 { None } else { Some(trans) }
    }

    fn get_class_hint(&mut self, win: Window) -> (String, String) {
        let Ok(cookie) = self.conn.get_property(
            false,
            win as u32,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            0,
            256,
        ) else {
            return (String::new(), String::new());
        };
        let Ok(reply) = cookie.reply() else {
            return (String::new(), String::new());
        };
        if reply.format != 8 || reply.value.is_empty() {
            return (String::new(), String::new());
        }
        let mut parts = reply.value.split(|&b| b == 0);
        let inst = parts
            .next()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        let cls = parts
            .next()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        (cls, inst)
    }

    fn get_wm_normal_hints(&mut self, win: Window) -> WmNormalHints {
        let vals = self.get_property_u32(
            win,
            u64::from(u32::from(AtomEnum::WM_NORMAL_HINTS)),
            u64::from(u32::from(AtomEnum::WM_SIZE_HINTS)),
            18,
        );
        if vals.len() < 15 {
            return WmNormalHints {
                flags: P_SIZE,
                ..Default::default()
            };
        }
        WmNormalHints {
            flags: vals[0] as u32,
            minw: vals[5] as i32,
            minh: vals[6] as i32,
            maxw: vals[7] as i32,
            maxh: vals[8] as i32,
            incw: vals[9] as i32,
            inch: vals[10] as i32,
            min_aspect_x: vals[11] as i32,
            min_aspect_y: vals[12] as i32,
            max_aspect_x: vals[13] as i32,
            max_aspect_y: vals[14] as i32,
            basew: vals.get(15).copied().unwrap_or(0) as i32,
            baseh: vals.get(16).copied().unwrap_or(0) as i32,
        }
    }

    fn get_wm_hints(&mut self, win: Window) -> Option<WmHints> {
        let vals = self.get_property_u32(
            win,
            u64::from(u32::from(AtomEnum::WM_HINTS)),
            u64::from(u32::from(AtomEnum::WM_HINTS)),
            9,
        );
        if vals.is_empty() {
            return None;
        }
        Some(WmHints {
            flags: vals[0],
            input: vals.get(1).copied().unwrap_or(0) != 0,
        })
    }

    fn set_wm_hints_urgency(&mut self, win: Window, urg: bool) {
        let Ok(cookie) = self.conn.get_property(
            false,
            win as u32,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            0,
            9,
        ) else {
            return;
        };
        let Ok(reply) = cookie.reply() else {
            return;
        };
        if reply.format != 32 {
            return;
        }
        let mut vals: Vec<u32> = reply
            .value32()
            .map(|iter| iter.collect())
            .unwrap_or_default();
        if vals.is_empty() {
            return;
        }
        if urg {
            vals[0] |= X_URGENCY_HINT as u32;
        } else {
            vals[0] &= !(X_URGENCY_HINT as u32);
        }
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win as u32,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            &vals,
        );
    }

    fn get_wm_protocols(&mut self, win: Window) -> Vec<Atom> {
        if self.wm_protocols_atom == 0 {
            return Vec::new();
        }
        self.get_property_u32(
            win,
            u64::from(self.wm_protocols_atom),
            u64::from(u32::from(AtomEnum::ATOM)),
            1024,
        )
    }

    fn get_atom_prop(&mut self, win: Window, prop: Atom, req: Atom) -> Atom {
        self.get_property_u32(win, prop, req, 1)
            .first()
            .copied()
            .unwrap_or(0)
    }

    fn get_xembed_info_flags(&mut self, win: Window, xembed_info_atom: Atom) -> Option<u64> {
        self.get_property_u32(win, xembed_info_atom, xembed_info_atom, 2)
            .get(1)
            .copied()
    }

    fn get_state(&mut self, win: Window, wm_state_atom: Atom) -> i32 {
        self.get_property_u32(win, wm_state_atom, wm_state_atom, 2)
            .first()
            .map_or(-1, |&v| v as i32)
    }

    fn get_text_prop(&mut self, win: Window, atom: Atom) -> Option<String> {
        self.get_text_prop_raw_bytes(win, atom)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn change_prop_atoms(&mut self, win: Window, prop: Atom, append: bool, atoms: &[Atom]) {
        let buf: Vec<u32> = atoms.iter().map(|&a| a as u32).collect();
        let mode = if append {
            PropMode::APPEND
        } else {
            PropMode::REPLACE
        };
        let _ = self
            .conn
            .change_property32(mode, win as u32, prop as u32, AtomEnum::ATOM, &buf);
    }

    fn change_prop_window(&mut self, win: Window, prop: Atom, append: bool, val: Window) {
        let mode = if append {
            PropMode::APPEND
        } else {
            PropMode::REPLACE
        };
        let _ = self.conn.change_property32(
            mode,
            win as u32,
            prop as u32,
            AtomEnum::WINDOW,
            &[val as u32],
        );
    }

    fn change_prop_cardinal(&mut self, win: Window, prop: Atom, val: u64) {
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win as u32,
            prop as u32,
            AtomEnum::CARDINAL,
            &[val as u32],
        );
    }

    fn change_prop_string(&mut self, win: Window, prop: Atom, type_atom: Atom, val: &str) {
        let _ = self.conn.change_property8(
            PropMode::REPLACE,
            win as u32,
            prop as u32,
            type_atom as u32,
            val.as_bytes(),
        );
    }

    fn change_prop_wm_state(&mut self, win: Window, wm_state_atom: Atom, state: u64) {
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win as u32,
            wm_state_atom as u32,
            wm_state_atom as u32,
            &[state as u32, 0],
        );
    }

    fn delete_property(&mut self, win: Window, prop: Atom) {
        let _ = self.conn.delete_property(win as u32, prop as u32);
    }

    fn send_configure_event(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32, bw: i32) {
        let ev = ConfigureNotifyEvent {
            response_type: CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: win as u32,
            window: win as u32,
            above_sibling: NONE,
            x: x as i16,
            y: y as i16,
            width: w as u16,
            height: h as u16,
            border_width: bw as u16,
            override_redirect: false,
        };
        let _ = self
            .conn
            .send_event(false, win as u32, EventMask::STRUCTURE_NOTIFY, ev);
    }

    fn send_client_message(&mut self, win: Window, msg_type: Atom, mask: u64, data: [u64; 5]) {
        let ev = ClientMessageEvent::new(
            32,
            win as u32,
            msg_type as u32,
            [
                data[0] as u32,
                data[1] as u32,
                data[2] as u32,
                data[3] as u32,
                data[4] as u32,
            ],
        );
        let _ = self
            .conn
            .send_event(false, win as u32, EventMask::from(mask as u32), ev);
    }

    fn set_selection_owner(&mut self, sel: Atom, win: Window) {
        let _ = self
            .conn
            .set_selection_owner(win as u32, sel as u32, X11_CURRENT_TIME);
    }

    fn get_selection_owner(&mut self, sel: Atom) -> Window {
        self.conn
            .get_selection_owner(sel as u32)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or(0, |r| u64::from(r.owner))
    }

    fn next_event(&mut self) -> Option<XEvent> {
        let _ = self.conn.flush();
        if let Some(ev) = self.pending_events.pop_front() {
            return Some(ev);
        }
        loop {
            match self.conn.wait_for_event() {
                Ok(Event::Error(err)) => self.handle_protocol_error(&err),
                Ok(ev) => {
                    if let Some(decoded) = decode_x11rb_event(ev) {
                        return Some(decoded);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn set_wake_stream(&mut self, stream: Option<UnixStream>) {
        self.wake_stream = stream;
    }

    fn next_event_timeout(&mut self, timeout: Option<Duration>) -> NextEvent {
        let _ = self.conn.flush();
        if let Some(ev) = self.pending_events.pop_front() {
            return NextEvent::Event(ev);
        }
        if timeout.is_none() && self.wake_stream.is_none() {
            return match self.next_event() {
                Some(ev) => NextEvent::Event(ev),
                None => NextEvent::Closed,
            };
        }

        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            match self.conn.poll_for_event() {
                Ok(Some(Event::Error(err))) => self.handle_protocol_error(&err),
                Ok(Some(ev)) => {
                    if let Some(decoded) = decode_x11rb_event(ev) {
                        return NextEvent::Event(decoded);
                    }
                }
                Err(_) => return NextEvent::Closed,
                Ok(None) => {
                    let ts = match deadline {
                        Some(dl) => {
                            let rem = dl.saturating_duration_since(Instant::now());
                            if rem.is_zero() {
                                return NextEvent::Timeout;
                            }
                            Some(Timespec {
                                tv_sec: rem.as_secs() as i64,
                                tv_nsec: i64::from(rem.subsec_nanos()),
                            })
                        }
                        None => None,
                    };

                    let poll_res = if let Some(wake) = self.wake_stream.as_ref() {
                        let mut pfds = [
                            PollFd::new(self.conn.stream(), PollFlags::IN),
                            PollFd::new(wake, PollFlags::IN),
                        ];
                        match poll(&mut pfds, ts.as_ref()) {
                            Ok(0) => Ok((false, false, false)),
                            Ok(_) => {
                                let x11_err = pfds[0]
                                    .revents()
                                    .intersects(PollFlags::ERR | PollFlags::NVAL);
                                let x11_in = pfds[0].revents().contains(PollFlags::IN);
                                let wake_in = pfds[1]
                                    .revents()
                                    .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR);
                                Ok((x11_err, x11_in, wake_in))
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        let mut pfds = [PollFd::new(self.conn.stream(), PollFlags::IN)];
                        match poll(&mut pfds, ts.as_ref()) {
                            Ok(0) => Ok((false, false, false)),
                            Ok(_) => {
                                let x11_err = pfds[0]
                                    .revents()
                                    .intersects(PollFlags::ERR | PollFlags::NVAL);
                                let x11_in = pfds[0].revents().contains(PollFlags::IN);
                                Ok((x11_err, x11_in, false))
                            }
                            Err(e) => Err(e),
                        }
                    };

                    match poll_res {
                        Ok((true, _, _)) => return NextEvent::Closed,
                        Ok((false, false, false)) => return NextEvent::Timeout,
                        Ok((false, x11_in, wake_in)) => {
                            if wake_in {
                                if let Some(wake) = self.wake_stream.as_mut() {
                                    let mut drain = [0u8; 64];
                                    while matches!(wake.read(&mut drain), Ok(n) if n > 0) {}
                                }
                                if !x11_in {
                                    return NextEvent::Wake;
                                }
                            }
                        }
                        Err(e) if e == rustix::io::Errno::INTR => continue,
                        Err(_) => return NextEvent::Closed,
                    }
                }
            }
        }
    }

    fn mask_event(&mut self, mask: u64) -> Option<XEvent> {
        let _ = self.conn.flush();
        if let Some(idx) = self
            .pending_events
            .iter()
            .position(|ev| event_matches_mask(ev, mask))
        {
            return self.pending_events.remove(idx);
        }
        loop {
            match self.conn.wait_for_event() {
                Ok(Event::Error(err)) => self.handle_protocol_error(&err),
                Ok(ev) => {
                    if let Some(decoded) = decode_x11rb_event(ev) {
                        if event_matches_mask(&decoded, mask) {
                            return Some(decoded);
                        }
                        self.pending_events.push_back(decoded);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn drain_enter_notify(&mut self) {
        self.poll_all_into_pending();
        self.pending_events
            .retain(|ev| !matches!(ev, XEvent::EnterNotify { .. }));
    }

    fn xinerama_query_screens(&mut self) -> Option<Vec<RawRect>> {
        let ext = self
            .conn
            .extension_information(xinerama::X11_EXTENSION_NAME)
            .ok()??;
        let _ = ext;
        let active_cookie = xinerama::is_active(&*self.conn).ok()?;
        let screens_cookie = xinerama::query_screens(&*self.conn).ok()?;
        let active = active_cookie.reply().ok()?;
        let screens_res = screens_cookie.reply();
        if active.state == 0 {
            return None;
        }
        let screens = screens_res.ok()?;
        if screens.screen_info.is_empty() {
            return None;
        }
        Some(
            screens
                .screen_info
                .into_iter()
                .map(|s| RawRect {
                    x: i32::from(s.x_org),
                    y: i32::from(s.y_org),
                    w: i32::from(s.width),
                    h: i32::from(s.height),
                })
                .collect(),
        )
    }

    fn primary_font_height(&self) -> i32 {
        self.drw.primary_font_height()
    }

    fn scheme_bg_pixel(&self, scheme: ColorSchemeId) -> Pixel {
        self.scheme(scheme).bg_pixel
    }

    fn drw_resize(&mut self, w: i32, h: i32) {
        self.drw.resize(w, h);
    }

    fn drw_set_scheme(&mut self, scheme: ColorSchemeId) {
        self.active_scheme = scheme;
    }

    fn drw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, filled: bool, invert: bool) {
        let scm = match self.active_scheme {
            ColorSchemeId::Norm => self.scheme_norm,
            ColorSchemeId::Sel => self.scheme_sel,
        };
        self.drw.rect(&scm, x, y, w, h, filled, invert);
    }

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
    ) {
        let scm = match self.active_scheme {
            ColorSchemeId::Norm => self.scheme_norm,
            ColorSchemeId::Sel => self.scheme_sel,
        };
        self.drw
            .polygon(&scm, x, y, ow, oh, sw, sh, points, shape, filled);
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
        let scm = match self.active_scheme {
            ColorSchemeId::Norm => self.scheme_norm,
            ColorSchemeId::Sel => self.scheme_sel,
        };
        self.drw.text(Some(&scm), x, y, w, h, lpad, text, invert)
    }

    fn drw_text_width(&mut self, text: &str) -> u32 {
        self.drw.fontset_get_width(text)
    }

    fn drw_map(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32) {
        self.drw.map(win, x, y, w, h);
    }

    fn fill_systray_bg(&mut self, tray_win: Window, w: u32, h: u32, scheme: ColorSchemeId) {
        let pixel = self.scheme(scheme).bg_pixel;
        self.drw.fill_window_bg(tray_win, w, h, pixel);
    }

    fn spawn(&mut self, argv: &[String]) {
        util::spawn_detached(argv);
    }

    fn spawn_wait(&mut self, argv: &[String]) -> i32 {
        util::spawn_wait(argv)
    }

    fn run_osd(&mut self, action: crate::types::OsdAction) {
        crate::osd::trigger(action);
    }
}

impl Drop for X11rbBackend {
    fn drop(&mut self) {
        if self.cur_normal != 0 {
            let _ = self.conn.free_cursor(self.cur_normal as u32);
        }
        if self.cur_resize != 0 {
            let _ = self.conn.free_cursor(self.cur_resize as u32);
        }
        if self.cur_move != 0 {
            let _ = self.conn.free_cursor(self.cur_move as u32);
        }
        let _ = self.conn.flush();
    }
}
