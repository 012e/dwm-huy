//! Native Linux/Unix X11 platform backend.
//!
//! Preserves full classic `dmenu` + `dwm` compatibility:
//! - `override_redirect` popup window + `XGrabKeyboard`
//! - Xinerama multi-monitor detection (focused window -> pointer -> `-m` override)
//! - `-w <window>` XEmbed reparenting and `-f` fast keyboard grab
//! - XIM (`XOpenIM`/`XmbLookupString`) Unicode input
//! - `PRIMARY` / `CLIPBOARD` paste via `XConvertSelection` and persistent copy via
//!   `xclip` / `xsel` / `wl-copy`
//! - Non-blocking `poll(2)` wakeup for async Numbat exchange-rate fetches
//! - Blits the pure-Rust `Canvas` directly via `XPutImage` (zero Xft / fontconfig C linking)

#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::io::{IsTerminal, Write};
use std::mem::MaybeUninit;
use std::os::unix::io::RawFd;
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use libc::{c_char, c_int, c_long, c_uint, c_ulong, setlocale, LC_CTYPE};
use x11::xinerama::{XineramaQueryScreens, XineramaScreenInfo};
use x11::xlib::*;

use crate::core::config::{Config, RgbColor, Schemes::*};
use crate::core::input::{Key, KeyEvent, Modifiers, PasteSource};
use crate::core::layout::MonitorRect;
use crate::core::menu::{MenuAction, MenuState};
use crate::core::result::{CompResult, Die};
use crate::platform::read_stdin_items;
use crate::render::font::FontEngine;
use crate::render::scene::render_menu;
use crate::render::Canvas;

const XN_INPUT_STYLE: *const c_char = b"inputStyle\0".as_ptr() as *const c_char;
const XN_CLIENT_WINDOW: *const c_char = b"clientWindow\0".as_ptr() as *const c_char;
const XN_FOCUS_WINDOW: *const c_char = b"focusWindow\0".as_ptr() as *const c_char;

struct WakePipe {
    read_fd: RawFd,
    write_fd: RawFd,
}

impl WakePipe {
    fn new() -> Option<Self> {
        let mut fds = [0 as c_int; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        for &fd in &fds {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                let fd_flags = libc::fcntl(fd, libc::F_GETFD);
                if fd_flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
                }
            }
        }
        Some(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        unsafe {
            while libc::read(self.read_fd, buf.as_mut_ptr() as *mut c_void, buf.len()) > 0 {}
        }
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

struct X11Context {
    dpy: *mut Display,
    root: Window,
    visual: *mut Visual,
    depth: u32,
    colormap: Colormap,
    gc: GC,
    win: Window,
    pixmap: Pixmap,
    xim: XIM,
    xic: XIC,
    utf8_atom: Atom,
    clipboard_atom: Atom,
    win_w: u32,
    win_h: u32,
}

impl Drop for X11Context {
    fn drop(&mut self) {
        unsafe {
            if !self.xic.is_null() {
                XDestroyIC(self.xic);
            }
            if !self.xim.is_null() {
                XCloseIM(self.xim);
            }
            XUngrabKey(self.dpy, AnyKey, AnyModifier, self.root);
            if self.pixmap != 0 {
                XFreePixmap(self.dpy, self.pixmap);
            }
            if self.win != 0 {
                XDestroyWindow(self.dpy, self.win);
            }
            if !self.gc.is_null() {
                XFreeGC(self.dpy, self.gc);
            }
            XSync(self.dpy, False);
            XCloseDisplay(self.dpy);
        }
    }
}

impl X11Context {
    fn open() -> CompResult<Self> {
        unsafe {
            if setlocale(LC_CTYPE, ptr::null()).is_null() || XSupportsLocale() == 0 {
                return Die::stderr("warning: no locale support".to_owned());
            }
            let dpy = XOpenDisplay(ptr::null());
            if dpy.is_null() {
                return Die::stderr("cannot open display".to_owned());
            }
            let screen = XDefaultScreen(dpy);
            let root = XRootWindow(dpy, screen);
            let visual = XDefaultVisual(dpy, screen);
            let depth = XDefaultDepth(dpy, screen) as u32;
            let colormap = XDefaultColormap(dpy, screen);
            let gc = XCreateGC(dpy, root, 0, ptr::null_mut());
            let utf8_atom = XInternAtom(dpy, b"UTF8_STRING\0".as_ptr() as *const c_char, False);
            let clipboard_atom = XInternAtom(dpy, b"CLIPBOARD\0".as_ptr() as *const c_char, False);

            Ok(Self {
                dpy,
                root,
                visual,
                depth,
                colormap,
                gc,
                win: 0,
                pixmap: 0,
                xim: ptr::null_mut(),
                xic: ptr::null_mut(),
                utf8_atom,
                clipboard_atom,
                win_w: 0,
                win_h: 0,
            })
        }
    }

    fn alloc_pixel(&self, c: RgbColor) -> c_ulong {
        unsafe {
            let mut xcol = XColor {
                pixel: 0,
                red: (c.r as u16) * 257,
                green: (c.g as u16) * 257,
                blue: (c.b as u16) * 257,
                flags: (DoRed | DoGreen | DoBlue) as c_char,
                pad: 0,
            };
            if XAllocColor(self.dpy, self.colormap, &mut xcol) != 0 {
                xcol.pixel
            } else {
                c.to_xrgb() as c_ulong
            }
        }
    }

    fn grab_keyboard(&self, embed: Window) -> CompResult<()> {
        if embed != 0 {
            return Ok(());
        }
        let ts = Duration::from_millis(1);
        for _ in 0..1000 {
            let status = unsafe {
                XGrabKeyboard(
                    self.dpy,
                    self.root,
                    True,
                    GrabModeAsync,
                    GrabModeAsync,
                    CurrentTime,
                )
            };
            if status == GrabSuccess {
                return Ok(());
            }
            sleep(ts);
        }
        Die::stderr("cannot grab keyboard".to_owned())
    }

    fn grab_focus(&self) -> CompResult<()> {
        let ts = Duration::from_millis(1);
        let mut focuswin = MaybeUninit::<Window>::uninit();
        let mut revertwin = MaybeUninit::<c_int>::uninit();
        for _ in 0..100 {
            unsafe {
                XGetInputFocus(self.dpy, focuswin.as_mut_ptr(), revertwin.as_mut_ptr());
                if focuswin.assume_init() == self.win {
                    return Ok(());
                }
                XSetInputFocus(self.dpy, self.win, RevertToParent, CurrentTime);
            }
            sleep(ts);
        }
        Die::stderr("cannot grab focus".to_owned())
    }

    fn detect_monitor(&self, parentwin: Window, requested_mon: i32) -> CompResult<MonitorRect> {
        unsafe {
            let mut n: c_int = 0;
            let info: *mut XineramaScreenInfo =
                if cfg!(feature = "Xinerama") && parentwin == self.root {
                    XineramaQueryScreens(self.dpy, &mut n)
                } else {
                    ptr::null_mut()
                };

            if cfg!(feature = "Xinerama") && !info.is_null() && n > 0 {
                let mut i = 0;
                let mut area = 0;
                let mut w: Window = 0;
                let mut di: c_int = 0;
                let mut dw: Window = 0;
                let mut dws: *mut Window = ptr::null_mut();

                XGetInputFocus(self.dpy, &mut w, &mut di);
                if requested_mon >= 0 && requested_mon < n {
                    i = requested_mon;
                } else if w != self.root && w != PointerRoot as Window && w != 0 {
                    let mut pw;
                    loop {
                        pw = w;
                        let mut du: c_uint = 0;
                        if XQueryTree(self.dpy, pw, &mut dw, &mut w, &mut dws, &mut du) != 0
                            && !dws.is_null()
                        {
                            XFree(dws as *mut c_void);
                        }
                        if w == self.root || w == pw {
                            break;
                        }
                    }
                    let mut wa = MaybeUninit::<XWindowAttributes>::uninit();
                    if XGetWindowAttributes(self.dpy, pw, wa.as_mut_ptr()) != 0 {
                        let wa = wa.assume_init();
                        for j in 0..n {
                            let s = *info.offset(j as isize);
                            let rect = MonitorRect::new(
                                s.x_org as i32,
                                s.y_org as i32,
                                s.width as i32,
                                s.height as i32,
                            );
                            let a = rect.intersect_area(wa.x, wa.y, wa.width, wa.height);
                            if a > area {
                                area = a;
                                i = j;
                            }
                        }
                    }
                }

                let mut du: c_uint = 0;
                let mut px: c_int = 0;
                let mut py: c_int = 0;
                if requested_mon < 0
                    && area == 0
                    && XQueryPointer(
                        self.dpy,
                        self.root,
                        &mut dw,
                        &mut dw,
                        &mut px,
                        &mut py,
                        &mut di,
                        &mut di,
                        &mut du,
                    ) != 0
                {
                    for j in 0..n {
                        let s = *info.offset(j as isize);
                        let rect = MonitorRect::new(
                            s.x_org as i32,
                            s.y_org as i32,
                            s.width as i32,
                            s.height as i32,
                        );
                        if rect.intersect_area(px, py, 1, 1) != 0 {
                            i = j;
                            break;
                        }
                    }
                }

                let chosen = *info.offset(i as isize);
                XFree(info as *mut c_void);
                return Ok(MonitorRect::new(
                    chosen.x_org as i32,
                    chosen.y_org as i32,
                    chosen.width as i32,
                    chosen.height as i32,
                ));
            }

            let mut wa = MaybeUninit::<XWindowAttributes>::uninit();
            if XGetWindowAttributes(self.dpy, parentwin, wa.as_mut_ptr()) == 0 {
                return Die::stderr(format!(
                    "could not get embedding window attributes: 0x{:x}",
                    parentwin
                ));
            }
            let wa = wa.assume_init();
            Ok(MonitorRect::new(0, 0, wa.width, wa.height))
        }
    }

    fn create_window(
        &mut self,
        parentwin: Window,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        bw: u32,
        bg: RgbColor,
        border: RgbColor,
        embed: Window,
    ) -> CompResult<()> {
        unsafe {
            let mut swa: XSetWindowAttributes = std::mem::zeroed();
            swa.override_redirect = True;
            swa.background_pixel = self.alloc_pixel(bg);
            swa.border_pixel = self.alloc_pixel(border);
            swa.event_mask = ExposureMask | KeyPressMask | VisibilityChangeMask;

            self.win = XCreateWindow(
                self.dpy,
                parentwin,
                x,
                y,
                w,
                h,
                bw,
                CopyFromParent,
                InputOutput as c_uint,
                CopyFromParent as *mut Visual,
                CWOverrideRedirect | CWBackPixel | CWBorderPixel | CWEventMask,
                &mut swa,
            );
            self.win_w = w;
            self.win_h = h;
            self.pixmap = XCreatePixmap(self.dpy, self.root, w.max(1), h.max(1), self.depth);

            let mut ch = XClassHint {
                res_name: b"dmenu\0".as_ptr() as *mut c_char,
                res_class: b"dmenu\0".as_ptr() as *mut c_char,
            };
            XSetClassHint(self.dpy, self.win, &mut ch);

            self.xim = XOpenIM(self.dpy, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            if self.xim.is_null() {
                return Die::stderr("XOpenIM failed: could not open input device".to_owned());
            }
            self.xic = XCreateIC(
                self.xim,
                XN_INPUT_STYLE,
                XIMPreeditNothing | XIMStatusNothing,
                XN_CLIENT_WINDOW,
                self.win,
                XN_FOCUS_WINDOW,
                self.win,
                ptr::null_mut::<c_void>(),
            );

            XMapRaised(self.dpy, self.win);

            if embed != 0 {
                XSelectInput(
                    self.dpy,
                    parentwin,
                    FocusChangeMask | SubstructureNotifyMask,
                );
                let mut dw: Window = 0;
                let mut w_ret: Window = 0;
                let mut dws: *mut Window = ptr::null_mut();
                let mut du: c_uint = 0;
                if XQueryTree(self.dpy, parentwin, &mut dw, &mut w_ret, &mut dws, &mut du) != 0
                    && !dws.is_null()
                {
                    for i in 0..du {
                        let child = *dws.offset(i as isize);
                        if child == self.win {
                            break;
                        }
                        XSelectInput(self.dpy, child, FocusChangeMask);
                    }
                    XFree(dws as *mut c_void);
                }
                self.grab_focus()?;
            }
            Ok(())
        }
    }

    /// Blit software `Canvas` to the backing `Pixmap` and copy it to the window.
    fn present(&self, canvas: &Canvas) {
        let w = canvas.width().min(self.win_w);
        let h = canvas.height().min(self.win_h);
        if w == 0 || h == 0 {
            return;
        }
        unsafe {
            // Allocate raw buffer for XImage; XDestroyImage frees `data`.
            let byte_len = (w as usize) * (h as usize) * 4;
            let raw = libc::malloc(byte_len) as *mut u32;
            if raw.is_null() {
                return;
            }

            let src = canvas.pixels();
            let src_stride = canvas.width() as usize;
            let vis = &*self.visual;
            let standard_xrgb = vis.red_mask == 0x00FF_0000
                && vis.green_mask == 0x0000_FF00
                && vis.blue_mask == 0x0000_00FF;

            if standard_xrgb && w == canvas.width() {
                ptr::copy_nonoverlapping(src.as_ptr(), raw, (w as usize) * (h as usize));
            } else {
                let r_shift = vis.red_mask.trailing_zeros();
                let g_shift = vis.green_mask.trailing_zeros();
                let b_shift = vis.blue_mask.trailing_zeros();
                for row in 0..h as usize {
                    let src_row = &src[row * src_stride..row * src_stride + w as usize];
                    let dst_row = std::slice::from_raw_parts_mut(
                        raw.add(row * w as usize),
                        w as usize,
                    );
                    if standard_xrgb {
                        dst_row.copy_from_slice(src_row);
                    } else {
                        for (d, &px) in dst_row.iter_mut().zip(src_row.iter()) {
                            let r = (px >> 16) & 0xFF;
                            let g = (px >> 8) & 0xFF;
                            let b = px & 0xFF;
                            *d = ((r << r_shift) & vis.red_mask as u32)
                                | ((g << g_shift) & vis.green_mask as u32)
                                | ((b << b_shift) & vis.blue_mask as u32);
                        }
                    }
                }
            }

            let img = XCreateImage(
                self.dpy,
                self.visual,
                self.depth,
                ZPixmap,
                0,
                raw as *mut c_char,
                w,
                h,
                32,
                (w * 4) as c_int,
            );
            if img.is_null() {
                libc::free(raw as *mut c_void);
                return;
            }
            XPutImage(self.dpy, self.pixmap, self.gc, img, 0, 0, 0, 0, w, h);
            XDestroyImage(img);
            self.flush_expose();
        }
    }

    fn flush_expose(&self) {
        unsafe {
            XCopyArea(
                self.dpy,
                self.pixmap,
                self.win,
                self.gc,
                0,
                0,
                self.win_w,
                self.win_h,
                0,
                0,
            );
            XSync(self.dpy, False);
        }
    }

    fn request_paste(&self, src: PasteSource) {
        unsafe {
            let sel = match src {
                PasteSource::Primary => XA_PRIMARY,
                PasteSource::Clipboard => self.clipboard_atom,
            };
            XConvertSelection(
                self.dpy,
                sel,
                self.utf8_atom,
                self.utf8_atom,
                self.win,
                CurrentTime,
            );
        }
    }

    fn read_paste_property(&self) -> Option<String> {
        unsafe {
            let mut actual_type: Atom = 0;
            let mut actual_format: c_int = 0;
            let mut nitems: c_ulong = 0;
            let mut bytes_after: c_ulong = 0;
            let mut prop: *mut u8 = ptr::null_mut();

            let ok = XGetWindowProperty(
                self.dpy,
                self.win,
                self.utf8_atom,
                0,
                (32 * 1024) as c_long,
                False,
                self.utf8_atom,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut prop,
            );
            if ok == 0 && !prop.is_null() {
                let raw = String::from_utf8_lossy(std::slice::from_raw_parts(
                    prop,
                    nitems as usize,
                ))
                .into_owned();
                XFree(prop as *mut c_void);
                Some(raw)
            } else {
                None
            }
        }
    }

    fn translate_key_event(&self, mut ev: XKeyEvent) -> Option<KeyEvent> {
        use x11::keysym::*;
        unsafe {
            let mut buf = [0u8; 64];
            let mut ksym: KeySym = 0;
            let mut status: Status = 0;
            let len = XmbLookupString(
                self.xic,
                &mut ev,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
                &mut ksym,
                &mut status,
            );

            let mods = Modifiers {
                ctrl: (ev.state & ControlMask) != 0,
                alt: (ev.state & Mod1Mask) != 0,
                shift: (ev.state & ShiftMask) != 0,
            };

            let text_str = if len > 0 {
                String::from_utf8_lossy(&buf[..len as usize]).into_owned()
            } else {
                String::new()
            };

            match status {
                XLookupChars => {
                    if !text_str.is_empty() {
                        return Some(KeyEvent::new(Key::Text(text_str), mods));
                    }
                    return None;
                }
                XLookupKeySym | XLookupBoth => {}
                _ => return None,
            }

            let key = match ksym as u32 {
                XK_Escape => Key::Escape,
                XK_Return | XK_KP_Enter => Key::Return,
                XK_Tab | XK_ISO_Left_Tab => Key::Tab,
                XK_Home => Key::Home,
                XK_End => Key::End,
                XK_Next => Key::PageDown,
                XK_Prior => Key::PageUp,
                XK_Left => Key::Left,
                XK_Right => Key::Right,
                XK_Up => Key::Up,
                XK_Down => Key::Down,
                XK_BackSpace => Key::Backspace,
                XK_Delete => Key::Delete,
                k => {
                    // For Ctrl/Alt chords, inspect ASCII keysym directly (XmbLookupString returns control bytes).
                    if (mods.ctrl || mods.alt) && (0x20..=0x7e).contains(&k) {
                        Key::Char(k as u8 as char)
                    } else if !text_str.is_empty() {
                        if text_str.chars().count() == 1 {
                            Key::Char(text_str.chars().next().unwrap())
                        } else {
                            Key::Text(text_str)
                        }
                    } else {
                        return None;
                    }
                }
            };

            Some(KeyEvent::new(key, mods))
        }
    }
}

/// Copy `text` to the Linux clipboard via an external clipboard utility that persists
/// ownership after `dmenu` exits. Stdout/stderr are redirected to null so backgrounded
/// clipboard helpers (like `xclip`) never keep `dmenu_run`'s stdout pipe open.
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let candidates: &[(&str, &[&str])] = &[
        ("xclip", &["-in", "-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("wl-copy", &[]),
    ];

    let mut last_err = None;
    for (prog, args) in candidates {
        match try_copy_with(prog, args, text) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(format!("{}: {}", prog, err)),
        }
    }

    Err(last_err
        .unwrap_or_else(|| "no clipboard utility found (tried xclip, xsel, wl-copy)".to_owned()))
}

fn try_copy_with(prog: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(text.as_bytes()) {
            let _ = child.wait();
            return Err(e.to_string());
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("exited with status {}", status))
    }
}

pub fn run(config: Config) -> CompResult<()> {
    let mut x11 = X11Context::open()?;
    let parentwin = x11.root.max(config.embed);

    let mut fonts = FontEngine::new(&config.fontstrings)?;
    let font_h = fonts.max_font_height();
    let mut state = MenuState::new(config, font_h);

    let wake_pipe = WakePipe::new();
    if let Some(ref pipe) = wake_pipe {
        let wfd = pipe.write_fd;
        state.set_wake_callback(Arc::new(move || {
            let byte: u8 = 1;
            unsafe {
                let _ = libc::write(wfd, &byte as *const u8 as *const c_void, 1);
            }
        }));
    }

    let measure_widths = state.config.lines == 0;
    let items = if state.config.nostdin {
        x11.grab_keyboard(state.config.embed)?;
        Vec::new()
    } else if state.config.fast && !std::io::stdin().is_terminal() {
        x11.grab_keyboard(state.config.embed)?;
        read_stdin_items(&mut fonts, state.lrpad, measure_widths)?
    } else {
        let items = read_stdin_items(&mut fonts, state.lrpad, measure_widths)?;
        x11.grab_keyboard(state.config.embed)?;
        items
    };
    state.set_items(items);

    #[cfg(target_os = "openbsd")]
    {
        let promises = match (state.config.history_enabled, state.config.numbat_enabled) {
            (true, true) => "stdio rpath wpath cpath proc exec inet dns",
            (true, false) => "stdio rpath wpath cpath",
            (false, true) => "stdio rpath wpath cpath proc exec inet dns",
            (false, false) => "stdio rpath",
        };
        pledge::pledge(promises, None)
            .map_err(|_| Die::Stderr("Could not pledge".to_owned()))?;
    }

    let mon = x11.detect_monitor(parentwin, state.config.mon)?;
    let (win_x, win_y, win_w, win_h, win_bw) =
        state.configure_geometry(mon, font_h, state.config.embed != 0);

    let norm_bg = state.config.scheme(SchemeNorm).bg;
    let border_bg = state.config.scheme(SchemeBorder).bg;
    x11.create_window(
        parentwin,
        win_x,
        win_y,
        win_w.max(1) as u32,
        win_h.max(1) as u32,
        win_bw,
        norm_bg,
        border_bg,
        state.config.embed,
    )?;

    let mut canvas = Canvas::new(win_w.max(1) as u32, win_h.max(1) as u32);
    render_menu(&mut state, &mut fonts, &mut canvas, false);
    x11.present(&canvas);

    let xfd = unsafe { XConnectionNumber(x11.dpy) };
    let mut ev: XEvent = unsafe { MaybeUninit::zeroed().assume_init() };

    loop {
        if state.numbat.poll_rates_ready() {
            render_menu(&mut state, &mut fonts, &mut canvas, false);
            x11.present(&canvas);
        }

        if state.numbat.is_loading() {
            if let Some(ref pipe) = wake_pipe {
                if unsafe { XPending(x11.dpy) } == 0 {
                    let mut fds = [
                        libc::pollfd {
                            fd: xfd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: pipe.read_fd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    let ret =
                        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                    if ret < 0 {
                        continue;
                    }
                    if (fds[1].revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
                        pipe.drain();
                        if state.numbat.poll_rates_ready() {
                            render_menu(&mut state, &mut fonts, &mut canvas, false);
                            x11.present(&canvas);
                        }
                    }
                    if unsafe { XPending(x11.dpy) } == 0 {
                        continue;
                    }
                }
            }
        }

        if unsafe { XNextEvent(x11.dpy, &mut ev) } != 0 {
            break;
        }
        if unsafe { XFilterEvent(&mut ev, x11.win) } != 0 {
            continue;
        }

        match unsafe { ev.type_ } {
            DestroyNotify => {
                if unsafe { ev.destroy_window.window } != x11.win {
                    break;
                }
            }
            Expose => {
                if unsafe { ev.expose.count } == 0 {
                    x11.flush_expose();
                }
            }
            FocusIn => {
                x11.grab_focus()?;
            }
            VisibilityNotify => {
                if unsafe { ev.visibility.state } != VisibilityUnobscured {
                    unsafe { XRaiseWindow(x11.dpy, x11.win) };
                }
            }
            SelectionNotify => {
                if unsafe { ev.selection.property } == x11.utf8_atom {
                    if let Some(raw) = x11.read_paste_property() {
                        state.insert_paste(&raw);
                        render_menu(&mut state, &mut fonts, &mut canvas, false);
                        x11.present(&canvas);
                    }
                }
            }
            KeyPress => {
                let key_ev = unsafe { ev.key };
                if let Some(parsed) = x11.translate_key_event(key_ev) {
                    match state.handle_key(parsed) {
                        MenuAction::None => {}
                        MenuAction::Redraw => {
                            render_menu(&mut state, &mut fonts, &mut canvas, false);
                            x11.present(&canvas);
                        }
                        MenuAction::RequestPaste(src) => {
                            x11.request_paste(src);
                        }
                        MenuAction::SubmitText { text, exit } => {
                            state.record_frecency(&text);
                            println!("{}", text);
                            if exit {
                                break;
                            }
                        }
                        MenuAction::LaunchApp {
                            display,
                            target,
                            exit,
                        } => {
                            state.record_frecency(&display);
                            println!("{}", target);
                            if exit {
                                break;
                            }
                        }
                        MenuAction::CopyClipboard { text, exit } => {
                            copy_to_clipboard(&text).map_err(|err| {
                                Die::Stderr(format!("dmenu: failed to copy numbat result: {}", err))
                            })?;
                            if exit {
                                break;
                            }
                        }
                        MenuAction::Cancel => {
                            return Die::stderr(String::new());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    Ok(())
}
