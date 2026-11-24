//! Production X11 backend backed by Xlib, Xft, Fontconfig, and Xinerama.

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong};
use std::os::unix::io::RawFd;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use x11::xinerama;
use x11::xlib::{self, Display, XClassHint, XErrorEvent, XEvent as RawXlibEvent};

use crate::config::Config;
use crate::util;
use crate::x11::consts::*;
use crate::x11::drw::{ColorScheme, Drw};
use crate::x11::{
    Atom, ColorSchemeId, Cursor, CursorKind, ErrorHandlerMode, KeySym, Pixel, RawRect,
    Window, WindowAttributes, WmHints, WmNormalHints, X11Backend, X11Error, XEvent,
};

// Core X11 protocol request opcodes from <X11/Xproto.h>.
const X_CONFIGURE_WINDOW: u8 = 12;
const X_GRAB_BUTTON: u8 = 28;
const X_GRAB_KEY: u8 = 33;
const X_SET_INPUT_FOCUS: u8 = 42;
const X_COPY_AREA: u8 = 62;
const X_POLY_SEGMENT: u8 = 66;
const X_POLY_FILL_RECTANGLE: u8 = 70;
const X_POLY_TEXT8: u8 = 74;

type XErrorHandlerFn = unsafe extern "C" fn(*mut Display, *mut XErrorEvent) -> c_int;

static PREV_XERROR_HANDLER: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(ptr::null_mut());

unsafe extern "C" fn cb_xerrorstart(_dpy: *mut Display, _ee: *mut XErrorEvent) -> c_int {
    eprintln!("dwm: another window manager is already running");
    std::process::exit(1);
}

unsafe extern "C" fn cb_xerrordummy(_dpy: *mut Display, _ee: *mut XErrorEvent) -> c_int {
    0
}

unsafe extern "C" fn cb_xerror(dpy: *mut Display, ee: *mut XErrorEvent) -> c_int {
    // SAFETY: Xlib guarantees `ee` is non-null.
    let err = unsafe { &*ee };
    let req = err.request_code;
    let code = err.error_code;
    if code == xlib::BadWindow
        || (req == X_SET_INPUT_FOCUS && code == xlib::BadMatch)
        || (req == X_POLY_TEXT8 && code == xlib::BadDrawable)
        || (req == X_POLY_FILL_RECTANGLE && code == xlib::BadDrawable)
        || (req == X_POLY_SEGMENT && code == xlib::BadDrawable)
        || (req == X_CONFIGURE_WINDOW && code == xlib::BadMatch)
        || (req == X_GRAB_BUTTON && code == xlib::BadAccess)
        || (req == X_GRAB_KEY && code == xlib::BadAccess)
        || (req == X_COPY_AREA && code == xlib::BadDrawable)
    {
        return 0;
    }
    eprintln!("dwm: fatal error: request code={req}, error code={code}");
    let prev = PREV_XERROR_HANDLER.load(Ordering::SeqCst);
    if !prev.is_null() {
        // SAFETY: `prev` was returned by `XSetErrorHandler`.
        let handler: XErrorHandlerFn = unsafe { std::mem::transmute(prev) };
        unsafe { handler(dpy, ee) }
    } else {
        0
    }
}

/// Convert a raw Xlib `XEvent` union into our typed [`XEvent`].
pub fn decode_xlib_event(ev: &RawXlibEvent) -> XEvent {
    let ev_type = ev.get_type();
    // SAFETY: Union variant is discriminated by `ev.get_type()`.
    unsafe {
        match ev_type {
            xlib::ButtonPress => {
                let b = ev.button;
                XEvent::ButtonPress {
                    win: b.window,
                    x: b.x,
                    y: b.y,
                    button: b.button,
                    state: b.state,
                }
            }
            xlib::ButtonRelease => {
                let b = ev.button;
                XEvent::ButtonRelease {
                    win: b.window,
                    x: b.x,
                    y: b.y,
                    button: b.button,
                    state: b.state,
                }
            }
            xlib::ClientMessage => {
                let cm = ev.client_message;
                let data = [
                    cm.data.get_long(0) as u64,
                    cm.data.get_long(1) as u64,
                    cm.data.get_long(2) as u64,
                    cm.data.get_long(3) as u64,
                    cm.data.get_long(4) as u64,
                ];
                XEvent::ClientMessage {
                    win: cm.window,
                    message_type: cm.message_type,
                    format: cm.format,
                    data,
                }
            }
            xlib::ConfigureRequest => {
                let cr = ev.configure_request;
                XEvent::ConfigureRequest {
                    win: cr.window,
                    value_mask: cr.value_mask as u32,
                    x: cr.x,
                    y: cr.y,
                    w: cr.width,
                    h: cr.height,
                    bw: cr.border_width,
                    above: cr.above,
                    detail: cr.detail,
                }
            }
            xlib::ConfigureNotify => {
                let cn = ev.configure;
                XEvent::ConfigureNotify {
                    win: cn.window,
                    x: cn.x,
                    y: cn.y,
                    w: cn.width,
                    h: cn.height,
                }
            }
            xlib::DestroyNotify => XEvent::DestroyNotify {
                win: ev.destroy_window.window,
            },
            xlib::EnterNotify => {
                let c = ev.crossing;
                XEvent::EnterNotify {
                    win: c.window,
                    mode: c.mode,
                    detail: c.detail,
                }
            }
            xlib::Expose => {
                let e = ev.expose;
                XEvent::Expose {
                    win: e.window,
                    count: e.count,
                }
            }
            xlib::FocusIn => XEvent::FocusIn {
                win: ev.focus_change.window,
            },
            xlib::KeyPress => {
                let k = ev.key;
                XEvent::KeyPress {
                    win: k.window,
                    keycode: k.keycode,
                    state: k.state,
                }
            }
            xlib::MappingNotify => {
                let m = ev.mapping;
                XEvent::MappingNotify {
                    win: m.event,
                    request: m.request,
                    first_keycode: m.first_keycode,
                    count: m.count,
                }
            }
            xlib::MapRequest => XEvent::MapRequest {
                win: ev.map_request.window,
            },
            xlib::MotionNotify => {
                let m = ev.motion;
                XEvent::MotionNotify {
                    win: m.window,
                    x: m.x,
                    y: m.y,
                    x_root: m.x_root,
                    y_root: m.y_root,
                    time: m.time,
                }
            }
            xlib::PropertyNotify => {
                let p = ev.property;
                XEvent::PropertyNotify {
                    win: p.window,
                    atom: p.atom,
                    state: p.state,
                }
            }
            xlib::ResizeRequest => {
                let r = ev.resize_request;
                XEvent::ResizeRequest {
                    win: r.window,
                    w: r.width,
                    h: r.height,
                }
            }
            xlib::UnmapNotify => {
                let u = ev.unmap;
                XEvent::UnmapNotify {
                    win: u.window,
                    send_event: u.send_event != 0,
                }
            }
            other => XEvent::Other {
                ev_type: other as u32,
                win: ev.any.window,
            },
        }
    }
}

struct DisplayOwner(*mut Display);

impl Drop for DisplayOwner {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Dropped last after all Xft/Xlib resources (schemes, cursors, Drw) are freed.
            unsafe {
                xlib::XCloseDisplay(self.0);
            }
        }
    }
}

/// Live Xlib + Xft + Xinerama backend owning the X11 display, drawing surface, schemes, and cursors.
pub struct XlibBackend {
    dpy: *mut Display,
    screen: c_int,
    root: Window,
    drw: Drw,
    scheme_norm: Option<ColorScheme>,
    scheme_sel: Option<ColorScheme>,
    active_scheme: ColorSchemeId,
    cur_normal: Cursor,
    cur_resize: Cursor,
    cur_move: Cursor,
    // Must be the LAST field so `XCloseDisplay` runs after `drw` is dropped.
    _display_owner: DisplayOwner,
}

impl XlibBackend {
    /// Open the X11 display, check for an existing WM (unless `check_other_wm` is false),
    /// initialize fonts, color schemes, and cursors.
    pub fn connect(
        display_name: Option<&str>,
        cfg: &Config,
        check_other_wm: bool,
    ) -> Result<Self, X11Error> {
        let cname = display_name.and_then(|s| if s.is_empty() { None } else { CString::new(s).ok() });
        let dpy = unsafe {
            xlib::XOpenDisplay(cname.as_ref().map_or(ptr::null(), |c| c.as_ptr()))
        };
        if dpy.is_null() {
            return Err(X11Error::CannotOpenDisplay);
        }

        // Prevent X11 socket FD leaks into child processes spawned from any thread.
        unsafe {
            let fd = xlib::XConnectionNumber(dpy);
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }

        let (screen, root, sw, sh) = unsafe {
            let screen = xlib::XDefaultScreen(dpy);
            let root = xlib::XRootWindow(dpy, screen);
            if check_other_wm {
                let prev = xlib::XSetErrorHandler(Some(cb_xerrorstart));
                PREV_XERROR_HANDLER.store(
                    prev.map_or(ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                    Ordering::SeqCst,
                );
                xlib::XSelectInput(dpy, root, SUBSTRUCTURE_REDIRECT_MASK as c_long);
                xlib::XSync(dpy, xlib::False);
                xlib::XSetErrorHandler(Some(cb_xerror));
                xlib::XSync(dpy, xlib::False);
            }
            let sw = xlib::XDisplayWidth(dpy, screen).max(1);
            let sh = xlib::XDisplayHeight(dpy, screen).max(1);
            (screen, root, sw, sh)
        };

        // SAFETY: `dpy` was opened above and `_display_owner` drops after `drw`.
        let mut drw = unsafe { Drw::create(dpy, screen, root, sw, sh) };
        if drw.fontset_create(&cfg.fonts) == 0 {
            drop(drw);
            unsafe {
                xlib::XCloseDisplay(dpy);
            }
            return Err(X11Error::NoFontsLoaded);
        }

        let scheme_norm = match drw.scm_create(
            &cfg.norm_colors.0,
            &cfg.norm_colors.1,
            &cfg.norm_colors.2,
        ) {
            Ok(s) => s,
            Err(e) => {
                drop(drw);
                unsafe {
                    xlib::XCloseDisplay(dpy);
                }
                return Err(e);
            }
        };

        let scheme_sel = match drw.scm_create(
            &cfg.sel_colors.0,
            &cfg.sel_colors.1,
            &cfg.sel_colors.2,
        ) {
            Ok(s) => s,
            Err(e) => {
                drw.scm_free(scheme_norm);
                drop(drw);
                unsafe {
                    xlib::XCloseDisplay(dpy);
                }
                return Err(e);
            }
        };

        let (cur_normal, cur_resize, cur_move) = unsafe {
            (
                xlib::XCreateFontCursor(dpy, XC_LEFT_PTR),
                xlib::XCreateFontCursor(dpy, XC_SIZING),
                xlib::XCreateFontCursor(dpy, XC_FLEUR),
            )
        };

        Ok(Self {
            dpy,
            screen,
            root,
            drw,
            scheme_norm: Some(scheme_norm),
            scheme_sel: Some(scheme_sel),
            active_scheme: ColorSchemeId::Norm,
            cur_normal,
            cur_resize,
            cur_move,
            _display_owner: DisplayOwner(dpy),
        })
    }

    /// Raw Xlib display pointer (for low-level integration tests).
    pub fn raw_display(&self) -> *mut Display {
        self.dpy
    }

    /// Mutable access to the underlying [`Drw`] engine (for direct live X11 tests).
    pub fn drw_mut(&mut self) -> &mut Drw {
        &mut self.drw
    }

    /// Reference to an allocated [`ColorScheme`].
    pub fn scheme(&self, id: ColorSchemeId) -> &ColorScheme {
        match id {
            ColorSchemeId::Norm => self.scheme_norm.as_ref().expect("norm scheme allocated"),
            ColorSchemeId::Sel => self.scheme_sel.as_ref().expect("sel scheme allocated"),
        }
    }

    fn cursor_id(&self, kind: CursorKind) -> Cursor {
        match kind {
            CursorKind::Normal => self.cur_normal,
            CursorKind::Resize => self.cur_resize,
            CursorKind::Move => self.cur_move,
        }
    }

    fn connection_fd(&self) -> RawFd {
        // SAFETY: `self.dpy` is valid.
        unsafe { xlib::XConnectionNumber(self.dpy) }
    }

    /// Check whether Xlib reports locale support.
    pub fn supports_locale() -> bool {
        // SAFETY: Thread-safe Xlib query.
        unsafe { xlib::XSupportsLocale() != 0 }
    }

    /// Helper for tests: read raw bytes from `XGetTextProperty` truncated to 255 bytes like `dwm.c`.
    pub fn get_text_prop_raw_bytes(&mut self, win: Window, atom: Atom) -> Option<Vec<u8>> {
        // SAFETY: `self.dpy` is valid; all Xlib allocations freed before return.
        unsafe {
            let mut name: xlib::XTextProperty = std::mem::zeroed();
            if xlib::XGetTextProperty(self.dpy, win, &mut name, atom) == 0
                || name.nitems == 0
                || name.value.is_null()
                || name.format != 8
            {
                if !name.value.is_null() {
                    xlib::XFree(name.value as *mut _);
                }
                return None;
            }

            let bytes: Option<Vec<u8>> = if name.encoding == XA_STRING {
                let s = CStr::from_ptr(name.value as *const c_char).to_bytes();
                Some(s[..s.len().min(255)].to_vec())
            } else {
                let mut list: *mut *mut c_char = ptr::null_mut();
                let mut n: c_int = 0;
                if xlib::XmbTextPropertyToTextList(self.dpy, &name, &mut list, &mut n)
                    >= xlib::Success as c_int
                {
                    let res = if n > 0 && !list.is_null() && !(*list).is_null() {
                        let s = CStr::from_ptr(*list).to_bytes();
                        Some(s[..s.len().min(255)].to_vec())
                    } else {
                        None
                    };
                    if !list.is_null() {
                        xlib::XFreeStringList(list);
                    }
                    res
                } else {
                    let utf8 = xlib::XInternAtom(self.dpy, c"UTF8_STRING".as_ptr(), xlib::True);
                    if utf8 != 0 && name.encoding == utf8 {
                        let s = CStr::from_ptr(name.value as *const c_char).to_bytes();
                        Some(s[..s.len().min(255)].to_vec())
                    } else {
                        None
                    }
                }
            };

            xlib::XFree(name.value as *mut _);
            bytes
        }
    }

    fn get_property_u32(&self, win: Window, prop: Atom, req: Atom, long_len: c_long) -> Vec<u64> {
        // SAFETY: `self.dpy` is valid; `p` freed with `XFree`.
        unsafe {
            let mut da: Atom = 0;
            let mut format: c_int = 0;
            let mut nitems: c_ulong = 0;
            let mut extra: c_ulong = 0;
            let mut p: *mut c_uchar = ptr::null_mut();
            if xlib::XGetWindowProperty(
                self.dpy,
                win,
                prop,
                0,
                long_len,
                xlib::False,
                req,
                &mut da,
                &mut format,
                &mut nitems,
                &mut extra,
                &mut p,
            ) != xlib::Success as c_int
                || p.is_null()
            {
                return Vec::new();
            }
            let out = if format == 32 {
                let slice = std::slice::from_raw_parts(p as *const c_ulong, nitems as usize);
                #[allow(clippy::unnecessary_cast)]
                slice.iter().map(|&v| v as u64).collect()
            } else {
                Vec::new()
            };
            xlib::XFree(p as *mut _);
            out
        }
    }
}

impl X11Backend for XlibBackend {
    fn screen(&self) -> i32 {
        self.screen
    }

    fn root(&self) -> Window {
        self.root
    }

    fn display_width(&self) -> i32 {
        unsafe { xlib::XDisplayWidth(self.dpy, self.screen).max(1) }
    }

    fn display_height(&self) -> i32 {
        unsafe { xlib::XDisplayHeight(self.dpy, self.screen).max(1) }
    }

    fn sync(&mut self, discard: bool) {
        unsafe {
            xlib::XSync(self.dpy, if discard { xlib::True } else { xlib::False });
        }
    }

    fn intern_atom(&mut self, name: &str, only_if_exists: bool) -> Atom {
        let Ok(cname) = CString::new(name) else {
            return 0;
        };
        unsafe {
            xlib::XInternAtom(
                self.dpy,
                cname.as_ptr(),
                if only_if_exists { xlib::True } else { xlib::False },
            )
        }
    }

    fn set_error_handler_mode(&mut self, mode: ErrorHandlerMode) {
        unsafe {
            match mode {
                ErrorHandlerMode::Start => {
                    let prev = xlib::XSetErrorHandler(Some(cb_xerrorstart));
                    PREV_XERROR_HANDLER.store(
                        prev.map_or(ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                        Ordering::SeqCst,
                    );
                }
                ErrorHandlerMode::Normal => {
                    xlib::XSetErrorHandler(Some(cb_xerror));
                }
                ErrorHandlerMode::Dummy => {
                    xlib::XSetErrorHandler(Some(cb_xerrordummy));
                }
            }
        }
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
        unsafe {
            xlib::XCreateSimpleWindow(
                self.dpy,
                parent,
                x,
                y,
                w.max(1),
                h.max(1),
                bw,
                border as c_ulong,
                bg as c_ulong,
            )
        }
    }

    fn create_bar_window(&mut self, x: i32, y: i32, w: u32, h: u32) -> Window {
        unsafe {
            let mut wa: xlib::XSetWindowAttributes = std::mem::zeroed();
            wa.override_redirect = xlib::True;
            wa.background_pixmap = xlib::ParentRelative as c_ulong;
            wa.event_mask = (BUTTON_PRESS_MASK | EXPOSURE_MASK) as c_long;
            let mask = (CW_OVERRIDE_REDIRECT | CW_BACK_PIXMAP | CW_EVENT_MASK) as c_ulong;
            xlib::XCreateWindow(
                self.dpy,
                self.root,
                x,
                y,
                w.max(1),
                h.max(1),
                0,
                xlib::XDefaultDepth(self.dpy, self.screen),
                xlib::CopyFromParent as c_uint,
                xlib::XDefaultVisual(self.dpy, self.screen),
                mask,
                &mut wa,
            )
        }
    }

    fn destroy_window(&mut self, win: Window) {
        unsafe {
            xlib::XDestroyWindow(self.dpy, win);
        }
    }

    fn map_window(&mut self, win: Window) {
        unsafe {
            xlib::XMapWindow(self.dpy, win);
        }
    }

    fn map_raised(&mut self, win: Window) {
        unsafe {
            xlib::XMapRaised(self.dpy, win);
        }
    }

    fn unmap_window(&mut self, win: Window) {
        unsafe {
            xlib::XUnmapWindow(self.dpy, win);
        }
    }

    fn move_window(&mut self, win: Window, x: i32, y: i32) {
        unsafe {
            xlib::XMoveWindow(self.dpy, win, x, y);
        }
    }

    fn move_resize_window(&mut self, win: Window, x: i32, y: i32, w: u32, h: u32) {
        unsafe {
            xlib::XMoveResizeWindow(self.dpy, win, x, y, w.max(1), h.max(1));
        }
    }

    fn raise_window(&mut self, win: Window) {
        unsafe {
            xlib::XRaiseWindow(self.dpy, win);
        }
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
        unsafe {
            let mut wc = xlib::XWindowChanges {
                x,
                y,
                width: if (mask & CW_WIDTH) != 0 { w.max(1) } else { w },
                height: if (mask & CW_HEIGHT) != 0 { h.max(1) } else { h },
                border_width: if (mask & CW_BORDER_WIDTH) != 0 {
                    bw.max(0)
                } else {
                    bw
                },
                sibling,
                stack_mode: stack_mode as c_int,
            };
            xlib::XConfigureWindow(self.dpy, win, mask, &mut wc);
        }
    }

    fn set_window_border_scheme(&mut self, win: Window, scheme: ColorSchemeId) {
        let pixel = self.scheme(scheme).border_pixel;
        unsafe {
            xlib::XSetWindowBorder(self.dpy, win, pixel as c_ulong);
        }
    }

    fn change_window_root_attrs(&mut self, win: Window, event_mask: u64, cursor: CursorKind) {
        let cur = self.cursor_id(cursor);
        unsafe {
            let mut wa: xlib::XSetWindowAttributes = std::mem::zeroed();
            wa.event_mask = event_mask as c_long;
            wa.cursor = cur;
            xlib::XChangeWindowAttributes(
                self.dpy,
                win,
                (CW_EVENT_MASK | CW_CURSOR) as c_ulong,
                &mut wa,
            );
        }
    }

    fn change_window_back_pixel_scheme(&mut self, win: Window, scheme: ColorSchemeId) {
        let pixel = self.scheme(scheme).bg_pixel;
        unsafe {
            let mut wa: xlib::XSetWindowAttributes = std::mem::zeroed();
            wa.background_pixel = pixel as c_ulong;
            xlib::XChangeWindowAttributes(self.dpy, win, CW_BACK_PIXEL as c_ulong, &mut wa);
        }
    }

    fn change_window_systray_attrs(
        &mut self,
        win: Window,
        event_mask: u64,
        override_redirect: bool,
        scheme: ColorSchemeId,
    ) {
        let pixel = self.scheme(scheme).bg_pixel;
        unsafe {
            let mut wa: xlib::XSetWindowAttributes = std::mem::zeroed();
            wa.event_mask = event_mask as c_long;
            wa.override_redirect = if override_redirect {
                xlib::True
            } else {
                xlib::False
            };
            wa.background_pixel = pixel as c_ulong;
            let mask = (CW_EVENT_MASK | CW_OVERRIDE_REDIRECT | CW_BACK_PIXEL) as c_ulong;
            xlib::XChangeWindowAttributes(self.dpy, win, mask, &mut wa);
        }
    }

    fn select_input(&mut self, win: Window, mask: u64) {
        unsafe {
            xlib::XSelectInput(self.dpy, win, mask as c_long);
        }
    }

    fn define_cursor(&mut self, win: Window, cursor: CursorKind) {
        let cur = self.cursor_id(cursor);
        unsafe {
            xlib::XDefineCursor(self.dpy, win, cur);
        }
    }

    fn set_class_hint(&mut self, win: Window, res_name: &str, res_class: &str) {
        let (Ok(cn), Ok(cc)) = (CString::new(res_name), CString::new(res_class)) else {
            return;
        };
        unsafe {
            let mut ch = XClassHint {
                res_name: cn.as_ptr() as *mut c_char,
                res_class: cc.as_ptr() as *mut c_char,
            };
            xlib::XSetClassHint(self.dpy, win, &mut ch);
        }
    }

    fn reparent_window(&mut self, win: Window, parent: Window, x: i32, y: i32) {
        unsafe {
            xlib::XReparentWindow(self.dpy, win, parent, x, y);
        }
    }

    fn add_to_save_set(&mut self, win: Window) {
        unsafe {
            xlib::XAddToSaveSet(self.dpy, win);
        }
    }

    fn grab_server(&mut self) {
        unsafe {
            xlib::XGrabServer(self.dpy);
        }
    }

    fn ungrab_server(&mut self) {
        unsafe {
            xlib::XUngrabServer(self.dpy);
        }
    }

    fn set_close_down_destroy_all(&mut self) {
        unsafe {
            xlib::XSetCloseDownMode(self.dpy, xlib::DestroyAll);
        }
    }

    fn kill_client(&mut self, win: Window) {
        unsafe {
            xlib::XKillClient(self.dpy, win);
        }
    }

    fn grab_pointer(&mut self, root: Window, mask: u64, cursor: CursorKind) -> bool {
        let cur = self.cursor_id(cursor);
        unsafe {
            xlib::XGrabPointer(
                self.dpy,
                root,
                xlib::False,
                mask as c_uint,
                xlib::GrabModeAsync,
                xlib::GrabModeAsync,
                0,
                cur,
                CURRENT_TIME as c_ulong,
            ) == xlib::GrabSuccess
        }
    }

    fn ungrab_pointer(&mut self) {
        unsafe {
            xlib::XUngrabPointer(self.dpy, CURRENT_TIME as c_ulong);
        }
    }

    fn warp_pointer(&mut self, dst: Window, x: i32, y: i32) {
        unsafe {
            xlib::XWarpPointer(self.dpy, 0, dst, 0, 0, 0, 0, x, y);
        }
    }

    fn allow_events_replay_pointer(&mut self) {
        unsafe {
            xlib::XAllowEvents(self.dpy, xlib::ReplayPointer, CURRENT_TIME as c_ulong);
        }
    }

    fn grab_button(
        &mut self,
        button: u32,
        modifiers: u32,
        win: Window,
        event_mask: u32,
        pointer_async: bool,
    ) {
        unsafe {
            xlib::XGrabButton(
                self.dpy,
                button,
                modifiers,
                win,
                xlib::False,
                event_mask,
                if pointer_async {
                    xlib::GrabModeAsync
                } else {
                    xlib::GrabModeSync
                },
                xlib::GrabModeSync,
                0,
                0,
            );
        }
    }

    fn ungrab_button(&mut self, button: u32, modifiers: u32, win: Window) {
        unsafe {
            xlib::XUngrabButton(self.dpy, button, modifiers, win);
        }
    }

    fn grab_key(&mut self, keycode: u32, modifiers: u32, win: Window) {
        unsafe {
            xlib::XGrabKey(
                self.dpy,
                keycode as c_int,
                modifiers,
                win,
                xlib::True,
                xlib::GrabModeAsync,
                xlib::GrabModeAsync,
            );
        }
    }

    fn ungrab_key(&mut self, keycode: u32, modifiers: u32, win: Window) {
        unsafe {
            xlib::XUngrabKey(self.dpy, keycode as c_int, modifiers, win);
        }
    }

    fn get_keyboard_mapping(&mut self) -> (u32, u32, Vec<KeySym>) {
        unsafe {
            let mut start: c_int = 0;
            let mut end: c_int = 0;
            let mut skip: c_int = 0;
            xlib::XDisplayKeycodes(self.dpy, &mut start, &mut end);
            if end < start {
                return (0, 0, Vec::new());
            }
            let syms = xlib::XGetKeyboardMapping(
                self.dpy,
                start as u8,
                end - start + 1,
                &mut skip,
            );
            if syms.is_null() || skip <= 0 {
                if !syms.is_null() {
                    xlib::XFree(syms as *mut _);
                }
                return (0, 0, Vec::new());
            }
            let count = (end - start + 1) as usize * skip as usize;
            let slice = std::slice::from_raw_parts(syms, count);
            let out: Vec<KeySym> = slice.iter().map(|&k| k as KeySym).collect();
            xlib::XFree(syms as *mut _);
            (start as u32, skip as u32, out)
        }
    }

    fn get_modifier_mapping(&mut self) -> (usize, Vec<u8>) {
        unsafe {
            let mm = xlib::XGetModifierMapping(self.dpy);
            if mm.is_null() || (*mm).max_keypermod <= 0 {
                if !mm.is_null() {
                    xlib::XFreeModifiermap(mm);
                }
                return (0, Vec::new());
            }
            let mkpm = (*mm).max_keypermod as usize;
            let slice = std::slice::from_raw_parts((*mm).modifiermap, 8 * mkpm);
            let out = slice.to_vec();
            xlib::XFreeModifiermap(mm);
            (mkpm, out)
        }
    }

    fn keysym_to_keycode(&mut self, ks: KeySym) -> u8 {
        unsafe { xlib::XKeysymToKeycode(self.dpy, ks as c_ulong) }
    }

    fn keycode_to_keysym(&mut self, keycode: u32, idx: u32) -> KeySym {
        unsafe { xlib::XKeycodeToKeysym(self.dpy, keycode as u8, idx as c_int) as KeySym }
    }

    fn refresh_keyboard_mapping(&mut self, win: Window, request: u32, first_keycode: u32, count: u32) {
        unsafe {
            let mut ev: xlib::XMappingEvent = std::mem::zeroed();
            ev.type_ = xlib::MappingNotify;
            ev.display = self.dpy;
            ev.event = win;
            ev.request = request as c_int;
            ev.first_keycode = first_keycode as c_int;
            ev.count = count as c_int;
            xlib::XRefreshKeyboardMapping(&mut ev);
        }
    }

    fn set_input_focus(&mut self, win: Window) {
        unsafe {
            xlib::XSetInputFocus(self.dpy, win, xlib::RevertToPointerRoot, CURRENT_TIME as c_ulong);
        }
    }

    fn query_pointer(&mut self, root: Window) -> Option<(i32, i32)> {
        unsafe {
            let mut d1: Window = 0;
            let mut d2: Window = 0;
            let mut rx: c_int = 0;
            let mut ry: c_int = 0;
            let mut wx: c_int = 0;
            let mut wy: c_int = 0;
            let mut mask: c_uint = 0;
            if xlib::XQueryPointer(
                self.dpy, root, &mut d1, &mut d2, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask,
            ) == 0
            {
                None
            } else {
                Some((rx, ry))
            }
        }
    }

    fn query_tree(&mut self, root: Window) -> Vec<Window> {
        unsafe {
            let mut d1: Window = 0;
            let mut d2: Window = 0;
            let mut wins: *mut Window = ptr::null_mut();
            let mut num: c_uint = 0;
            if xlib::XQueryTree(self.dpy, root, &mut d1, &mut d2, &mut wins, &mut num) == 0 {
                return Vec::new();
            }
            let out = if !wins.is_null() && num > 0 {
                std::slice::from_raw_parts(wins, num as usize).to_vec()
            } else {
                Vec::new()
            };
            if !wins.is_null() {
                xlib::XFree(wins as *mut _);
            }
            out
        }
    }

    fn get_window_attributes(&mut self, win: Window) -> Option<WindowAttributes> {
        unsafe {
            let mut wa: xlib::XWindowAttributes = std::mem::zeroed();
            if xlib::XGetWindowAttributes(self.dpy, win, &mut wa) == 0 {
                return None;
            }
            Some(WindowAttributes {
                x: wa.x,
                y: wa.y,
                width: wa.width,
                height: wa.height,
                border_width: wa.border_width,
                override_redirect: wa.override_redirect != 0,
                map_state: wa.map_state,
            })
        }
    }

    fn get_transient_for_hint(&mut self, win: Window) -> Option<Window> {
        unsafe {
            let mut trans: Window = 0;
            if xlib::XGetTransientForHint(self.dpy, win, &mut trans) == 0 || trans == 0 {
                None
            } else {
                Some(trans)
            }
        }
    }

    fn get_class_hint(&mut self, win: Window) -> (String, String) {
        unsafe {
            let mut ch = XClassHint {
                res_name: ptr::null_mut(),
                res_class: ptr::null_mut(),
            };
            xlib::XGetClassHint(self.dpy, win, &mut ch);
            let cls = if !ch.res_class.is_null() {
                let s = CStr::from_ptr(ch.res_class).to_string_lossy().into_owned();
                xlib::XFree(ch.res_class as *mut _);
                s
            } else {
                String::new()
            };
            let inst = if !ch.res_name.is_null() {
                let s = CStr::from_ptr(ch.res_name).to_string_lossy().into_owned();
                xlib::XFree(ch.res_name as *mut _);
                s
            } else {
                String::new()
            };
            (cls, inst)
        }
    }

    fn get_wm_normal_hints(&mut self, win: Window) -> WmNormalHints {
        unsafe {
            let mut msize: c_long = 0;
            let mut sh: xlib::XSizeHints = std::mem::zeroed();
            if xlib::XGetWMNormalHints(self.dpy, win, &mut sh, &mut msize) == 0 {
                sh.flags = xlib::PSize;
            }
            WmNormalHints {
                flags: sh.flags as u32,
                basew: sh.base_width,
                baseh: sh.base_height,
                incw: sh.width_inc,
                inch: sh.height_inc,
                maxw: sh.max_width,
                maxh: sh.max_height,
                minw: sh.min_width,
                minh: sh.min_height,
                min_aspect_x: sh.min_aspect.x,
                min_aspect_y: sh.min_aspect.y,
                max_aspect_x: sh.max_aspect.x,
                max_aspect_y: sh.max_aspect.y,
            }
        }
    }

    fn get_wm_hints(&mut self, win: Window) -> Option<WmHints> {
        unsafe {
            let wmh = xlib::XGetWMHints(self.dpy, win);
            if wmh.is_null() {
                return None;
            }
            let out = WmHints {
                flags: (*wmh).flags as u64,
                input: (*wmh).input != 0,
            };
            xlib::XFree(wmh as *mut _);
            Some(out)
        }
    }

    fn set_wm_hints_urgency(&mut self, win: Window, urg: bool) {
        unsafe {
            let wmh = xlib::XGetWMHints(self.dpy, win);
            if wmh.is_null() {
                return;
            }
            if urg {
                (*wmh).flags |= X_URGENCY_HINT as c_long;
            } else {
                (*wmh).flags &= !(X_URGENCY_HINT as c_long);
            }
            xlib::XSetWMHints(self.dpy, win, wmh);
            xlib::XFree(wmh as *mut _);
        }
    }

    fn get_wm_protocols(&mut self, win: Window) -> Vec<Atom> {
        unsafe {
            let mut protocols: *mut Atom = ptr::null_mut();
            let mut n: c_int = 0;
            if xlib::XGetWMProtocols(self.dpy, win, &mut protocols, &mut n) == 0
                || protocols.is_null()
                || n <= 0
            {
                if !protocols.is_null() {
                    xlib::XFree(protocols as *mut _);
                }
                return Vec::new();
            }
            let out = std::slice::from_raw_parts(protocols, n as usize).to_vec();
            xlib::XFree(protocols as *mut _);
            out
        }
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
        let buf: Vec<c_ulong> = atoms.iter().map(|&a| a as c_ulong).collect();
        let ptr = if buf.is_empty() {
            ptr::null()
        } else {
            buf.as_ptr() as *const c_uchar
        };
        unsafe {
            xlib::XChangeProperty(
                self.dpy,
                win,
                prop,
                XA_ATOM,
                32,
                if append {
                    xlib::PropModeAppend
                } else {
                    xlib::PropModeReplace
                },
                ptr,
                buf.len() as c_int,
            );
        }
    }

    fn change_prop_window(&mut self, win: Window, prop: Atom, append: bool, val: Window) {
        let v = val as c_ulong;
        unsafe {
            xlib::XChangeProperty(
                self.dpy,
                win,
                prop,
                XA_WINDOW,
                32,
                if append {
                    xlib::PropModeAppend
                } else {
                    xlib::PropModeReplace
                },
                &v as *const c_ulong as *const c_uchar,
                1,
            );
        }
    }

    fn change_prop_cardinal(&mut self, win: Window, prop: Atom, val: u64) {
        let v = val as c_ulong;
        unsafe {
            xlib::XChangeProperty(
                self.dpy,
                win,
                prop,
                XA_CARDINAL,
                32,
                xlib::PropModeReplace,
                &v as *const c_ulong as *const c_uchar,
                1,
            );
        }
    }

    fn change_prop_string(&mut self, win: Window, prop: Atom, type_atom: Atom, val: &str) {
        let bytes = val.as_bytes();
        unsafe {
            xlib::XChangeProperty(
                self.dpy,
                win,
                prop,
                type_atom,
                8,
                xlib::PropModeReplace,
                bytes.as_ptr(),
                bytes.len() as c_int,
            );
        }
    }

    fn change_prop_wm_state(&mut self, win: Window, wm_state_atom: Atom, state: u64) {
        let vals: [c_ulong; 2] = [state as c_ulong, 0];
        unsafe {
            xlib::XChangeProperty(
                self.dpy,
                win,
                wm_state_atom,
                wm_state_atom,
                32,
                xlib::PropModeReplace,
                vals.as_ptr() as *const c_uchar,
                2,
            );
        }
    }

    fn delete_property(&mut self, win: Window, prop: Atom) {
        unsafe {
            xlib::XDeleteProperty(self.dpy, win, prop);
        }
    }

    fn send_configure_event(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32, bw: i32) {
        unsafe {
            let mut ev: RawXlibEvent = std::mem::zeroed();
            ev.configure = xlib::XConfigureEvent {
                type_: xlib::ConfigureNotify,
                serial: 0,
                send_event: xlib::False,
                display: self.dpy,
                event: win,
                window: win,
                x,
                y,
                width: w,
                height: h,
                border_width: bw,
                above: 0,
                override_redirect: xlib::False,
            };
            xlib::XSendEvent(
                self.dpy,
                win,
                xlib::False,
                STRUCTURE_NOTIFY_MASK as c_long,
                &mut ev,
            );
        }
    }

    fn send_client_message(&mut self, win: Window, msg_type: Atom, mask: u64, data: [u64; 5]) {
        unsafe {
            let mut ev: RawXlibEvent = std::mem::zeroed();
            ev.client_message.type_ = xlib::ClientMessage;
            ev.client_message.window = win;
            ev.client_message.message_type = msg_type;
            ev.client_message.format = 32;
            for (i, &v) in data.iter().enumerate() {
                ev.client_message.data.set_long(i, v as c_long);
            }
            xlib::XSendEvent(self.dpy, win, xlib::False, mask as c_long, &mut ev);
        }
    }

    fn set_selection_owner(&mut self, sel: Atom, win: Window) {
        unsafe {
            xlib::XSetSelectionOwner(self.dpy, sel, win, CURRENT_TIME as c_ulong);
        }
    }

    fn get_selection_owner(&mut self, sel: Atom) -> Window {
        unsafe { xlib::XGetSelectionOwner(self.dpy, sel) }
    }

    fn next_event(&mut self) -> Option<XEvent> {
        unsafe {
            let mut ev: RawXlibEvent = std::mem::zeroed();
            if xlib::XNextEvent(self.dpy, &mut ev) == 0 {
                Some(decode_xlib_event(&ev))
            } else {
                None
            }
        }
    }

    fn mask_event(&mut self, mask: u64) -> Option<XEvent> {
        unsafe {
            let mut ev: RawXlibEvent = std::mem::zeroed();
            xlib::XMaskEvent(self.dpy, mask as c_long, &mut ev);
            Some(decode_xlib_event(&ev))
        }
    }

    fn drain_enter_notify(&mut self) {
        unsafe {
            let mut ev: RawXlibEvent = std::mem::zeroed();
            while xlib::XCheckMaskEvent(self.dpy, ENTER_WINDOW_MASK as c_long, &mut ev) != 0 {}
        }
    }

    fn xinerama_query_screens(&mut self) -> Option<Vec<RawRect>> {
        unsafe {
            if xinerama::XineramaIsActive(self.dpy) == 0 {
                return None;
            }
            let mut nn: c_int = 0;
            let info = xinerama::XineramaQueryScreens(self.dpy, &mut nn);
            if info.is_null() || nn <= 0 {
                if !info.is_null() {
                    xlib::XFree(info as *mut _);
                }
                return None;
            }
            let slice = std::slice::from_raw_parts(info, nn as usize);
            let out: Vec<RawRect> = slice
                .iter()
                .map(|s| RawRect {
                    x: s.x_org as i32,
                    y: s.y_org as i32,
                    w: s.width as i32,
                    h: s.height as i32,
                })
                .collect();
            xlib::XFree(info as *mut _);
            Some(out)
        }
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
            ColorSchemeId::Norm => self.scheme_norm.as_ref().unwrap(),
            ColorSchemeId::Sel => self.scheme_sel.as_ref().unwrap(),
        };
        self.drw.rect(scm, x, y, w, h, filled, invert);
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
            ColorSchemeId::Norm => self.scheme_norm.as_ref().unwrap(),
            ColorSchemeId::Sel => self.scheme_sel.as_ref().unwrap(),
        };
        self.drw
            .polygon(scm, x, y, ow, oh, sw, sh, points, shape, filled);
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
            ColorSchemeId::Norm => self.scheme_norm.as_ref(),
            ColorSchemeId::Sel => self.scheme_sel.as_ref(),
        };
        self.drw.text(scm, x, y, w, h, lpad, text, invert)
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
        util::spawn_detached(Some(self.connection_fd()), argv);
    }

    fn spawn_wait(&mut self, argv: &[String]) -> i32 {
        util::spawn_wait(Some(self.connection_fd()), argv)
    }
}

impl Drop for XlibBackend {
    fn drop(&mut self) {
        if let Some(s) = self.scheme_norm.take() {
            self.drw.scm_free(s);
        }
        if let Some(s) = self.scheme_sel.take() {
            self.drw.scm_free(s);
        }
        // SAFETY: Free cursors while display is still open (`_display_owner` drops last).
        unsafe {
            xlib::XFreeCursor(self.dpy, self.cur_normal);
            xlib::XFreeCursor(self.dpy, self.cur_resize);
            xlib::XFreeCursor(self.dpy, self.cur_move);
        }
    }
}
