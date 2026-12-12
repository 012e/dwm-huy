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

use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::io::{IsTerminal, Write};
use std::mem::MaybeUninit;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::RawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use libc::{c_char, c_int, c_long, c_uint, c_ulong, setlocale, LC_CTYPE};
use x11::xinerama::{XineramaQueryScreens, XineramaScreenInfo};
use x11::xlib::*;

use crate::core::config::{replace_file, Config, RgbColor, Schemes::*};
use crate::core::input::{Key, KeyEvent, Modifiers, PasteSource};
use crate::core::item::Item;
use crate::core::layout::{MonitorRect, TextMeasurer};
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
        unsafe { while libc::read(self.read_fd, buf.as_mut_ptr() as *mut c_void, buf.len()) > 0 {} }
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

    fn try_grab_keyboard(&self, embed: Window) -> bool {
        if embed != 0 {
            return true;
        }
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
        status == GrabSuccess
    }

    fn grab_keyboard(&self, embed: Window) -> CompResult<()> {
        if embed != 0 {
            return Ok(());
        }
        let ts = Duration::from_millis(1);
        for _ in 0..1000 {
            if self.try_grab_keyboard(embed) {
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
                        self.dpy, self.root, &mut dw, &mut dw, &mut px, &mut py, &mut di, &mut di,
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
                    let dst_row =
                        std::slice::from_raw_parts_mut(raw.add(row * w as usize), w as usize);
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
                let raw =
                    String::from_utf8_lossy(std::slice::from_raw_parts(prop, nitems as usize))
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

fn default_path_cache_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("dmenu_run"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".cache").join("dmenu_run"));
        }
    }
    None
}

fn is_path_cache_fresh(cache_path: &Path, path_env: &str) -> bool {
    let cache_mtime = match fs::metadata(cache_path).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    for raw_dir in path_env.split(':') {
        let dir = if raw_dir.is_empty() { "." } else { raw_dir };
        if let Ok(meta) = fs::metadata(dir) {
            if meta.is_dir() {
                if let Ok(dir_mtime) = meta.modified() {
                    if dir_mtime > cache_mtime {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn write_path_cache(cache_path: &Path, names: &[String]) {
    if let Some(parent) = cache_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let mut buf = String::with_capacity(names.iter().map(|s| s.len() + 1).sum());
    for name in names {
        buf.push_str(name);
        buf.push('\n');
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        cache_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("dmenu_run"),
        std::process::id()
    );
    let tmp_path = cache_path.with_file_name(tmp_name);
    if fs::write(&tmp_path, buf.as_bytes()).is_ok() {
        let _ = replace_file(&tmp_path, cache_path);
    }
}

fn discover_path_executables(path_env: &str, cache_path: Option<&Path>) -> Vec<String> {
    if let Some(cache) = cache_path {
        if is_path_cache_fresh(cache, path_env) {
            if let Ok(raw) = fs::read_to_string(cache) {
                if !raw.is_empty() {
                    return raw
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
            }
        }
    }

    let mut seen_dirs = HashSet::new();
    let mut names = Vec::with_capacity(2048);
    for raw_dir in path_env.split(':') {
        let dir = if raw_dir.is_empty() { "." } else { raw_dir };
        if !seen_dirs.insert(dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                continue;
            }
            if ft.is_file() || ft.is_symlink() {
                if let Ok(meta) = fs::metadata(entry.path()) {
                    if meta.is_file() && (meta.permissions().mode() & 0o111) != 0 {
                        names.push(name.to_owned());
                    }
                }
            }
        }
    }

    names.sort_unstable();
    names.dedup();

    if let Some(cache) = cache_path {
        write_path_cache(cache, &names);
    }

    names
}

fn discover_path_items(fonts: &mut FontEngine, lrpad: i32, measure_widths: bool) -> Vec<Item> {
    let path_env = std::env::var("PATH").unwrap_or_default();
    let cache_path = default_path_cache_path();
    let names = discover_path_executables(&path_env, cache_path.as_deref());
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        let width = if measure_widths {
            fonts.measure_text(&name) + lrpad
        } else {
            0
        };
        items.push(Item::normal(name, width));
    }
    items
}

fn is_simple_executable(cmdline: &str) -> bool {
    !cmdline.is_empty()
        && !cmdline.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '|' | '&'
                        | ';'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '$'
                        | '`'
                        | '\\'
                        | '"'
                        | '\''
                        | '*'
                        | '?'
                        | '['
                        | ']'
                        | '#'
                        | '~'
                        | '='
                        | '%'
                        | '!'
                        | '{'
                        | '}'
                )
        })
}

const TMUX_MAX_DEAD_WINDOWS: usize = 20;
const TMUX_WINDOW_NAME_MAX_CHARS: usize = 24;
const TMUX_DMENU_HOOK_SLOT: &str = "after-new-window[99]";
const TMUX_DMENU_WINDOW_TAG: &str = "@dmenu_run";
const TMUX_FORWARD_ENV: &[&str] = &[
    "DISPLAY",
    "XAUTHORITY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_RUNTIME_DIR",
    "SSH_AUTH_SOCK",
    "PATH",
    "LANG",
    "LC_ALL",
];
/// Variables injected by tmux or leaked from a host terminal/snap (e.g. `floatyghostty`) into
/// the tmux server environment that break or pollute apps launched from `dmenu --run`.
const TMUX_SCRUB_ENV: &[&str] = &[
    "TMUX",
    "TMUX_PANE",
    "WINDOWID",
    "GHOSTTY_BIN_DIR",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_SHELL_FEATURES",
    "GHOSTTY_SURFACE_ID",
    "GDK_PIXBUF_MODULE_FILE",
    "GDK_PIXBUF_MODULEDIR",
    "GTK_PATH",
    "TERMINFO",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
];

fn tmux_window_name(cmdline: &str) -> String {
    let mut name = String::new();
    let mut prev_ws = false;
    let mut chars = 0usize;
    for ch in cmdline.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws && !name.is_empty() {
                if chars >= TMUX_WINDOW_NAME_MAX_CHARS {
                    break;
                }
                name.push(' ');
                chars += 1;
                prev_ws = true;
            }
        } else if ch.is_control() {
            continue;
        } else {
            if chars >= TMUX_WINDOW_NAME_MAX_CHARS {
                break;
            }
            name.push(ch);
            chars += 1;
            prev_ws = false;
        }
    }
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == ";" {
        "cmd".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_owned())
}

fn tmux_command(socket: Option<&str>) -> Command {
    let mut cmd = Command::new("tmux");
    if let Some(sock) = socket {
        cmd.arg("-L").arg(sock);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn push_tmux_env_args(cmd: &mut Command) {
    for key in TMUX_FORWARD_ENV {
        if let Ok(val) = std::env::var(key) {
            if !val.is_empty() {
                cmd.arg("-e").arg(format!("{}={}", key, val));
            }
        }
    }
    if let Ok(val) = std::env::var("LD_LIBRARY_PATH") {
        if !val.is_empty() {
            cmd.arg("-e").arg(format!("LD_LIBRARY_PATH={}", val));
        }
    }
}

fn should_scrub_ld_library_path() -> bool {
    std::env::var("LD_LIBRARY_PATH")
        .map(|v| v.is_empty())
        .unwrap_or(true)
}

fn push_tmux_shell_command(cmd: &mut Command, shell: &str, safe_cmd: &str) {
    cmd.arg("env");
    for key in TMUX_SCRUB_ENV {
        cmd.arg("-u").arg(key);
    }
    if should_scrub_ld_library_path() {
        cmd.arg("-u").arg("LD_LIBRARY_PATH");
    }
    // Run the command with the user's default shell, then exec an interactive default shell
    // so the pane stays live for inspection/follow-up commands (no "Pane is dead").
    // Trapping INT in the POSIX wrapper lets Ctrl-C interrupt the running command while
    // still dropping into the interactive default shell afterwards.
    cmd.args([
        "/bin/sh",
        "-c",
        r#"trap ":" INT; "$1" -c "$2"; exec "$1""#,
        "_",
        shell,
        safe_cmd,
    ]);
}

fn select_dead_windows_to_prune(list_output: &str, max_dead: usize) -> Vec<String> {
    let mut total_dead = 0usize;
    let mut dead_inactive: Vec<(u64, String)> = Vec::new();

    for line in list_output.lines() {
        let mut parts = line.split('\t');
        let Some(win_id) = parts.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let dead = parts.next() == Some("1");
        let active = parts.next() == Some("1");
        let is_dmenu = parts.next() == Some("1");
        if dead && is_dmenu {
            total_dead += 1;
            if !active {
                let numeric_id = win_id
                    .strip_prefix('@')
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(u64::MAX);
                dead_inactive.push((numeric_id, win_id.to_owned()));
            }
        }
    }

    if total_dead <= max_dead {
        return Vec::new();
    }

    let to_remove = total_dead - max_dead;
    dead_inactive.sort_by_key(|(id, _)| *id);
    dead_inactive
        .into_iter()
        .take(to_remove)
        .map(|(_, win_id)| win_id)
        .collect()
}

fn prune_dead_tmux_windows(exact_session: &str, socket: Option<&str>, max_dead: usize) {
    let mut list_cmd = Command::new("tmux");
    if let Some(sock) = socket {
        list_cmd.arg("-L").arg(sock);
    }
    let Ok(output) = list_cmd
        .args([
            "list-windows",
            "-t",
            exact_session,
            "-F",
            "#{window_id}\t#{pane_dead}\t#{window_active}\t#{@dmenu_run}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let to_kill = select_dead_windows_to_prune(&stdout, max_dead);
    if to_kill.is_empty() {
        return;
    }

    let mut kill_cmd = tmux_command(socket);
    for (idx, win_id) in to_kill.iter().enumerate() {
        if idx > 0 {
            kill_cmd.arg(";");
        }
        kill_cmd.args(["kill-window", "-t", win_id]);
    }
    let _ = kill_cmd.status();
}

fn spawn_command_in_tmux_with_socket(
    cmdline: &str,
    session: &str,
    socket: Option<&str>,
    max_dead: usize,
) -> bool {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() {
        return true;
    }
    let session = session.trim();
    if session.is_empty() || session == ";" {
        return false;
    }

    let exact_session = format!("={}", session);
    let exact_target = format!("={}:", session);
    let win_name = tmux_window_name(trimmed);
    let shell = user_shell();
    // Avoid passing standalone ";" as an argv token, which tmux parses as a command separator.
    let safe_cmd = if trimmed == ";" { " ;" } else { trimmed };
    let hook_cmd = format!(
        "set-option -w {} 1 ; set-hook -u {}",
        TMUX_DMENU_WINDOW_TAG, TMUX_DMENU_HOOK_SLOT
    );

    // Fast path: session already exists. Install a one-shot session hook so `@dmenu_run 1`
    // applies only to this newly created background window, without affecting windows opened
    // manually in the session later.
    let mut existing = tmux_command(socket);
    existing.args([
        "set-hook",
        "-t",
        &exact_target,
        TMUX_DMENU_HOOK_SLOT,
        &hook_cmd,
        ";",
        "new-window",
        "-d",
        "-t",
        &exact_target,
        "-n",
        &win_name,
    ]);
    push_tmux_env_args(&mut existing);
    push_tmux_shell_command(&mut existing, &shell, safe_cmd);

    if existing.status().is_ok_and(|s| s.success()) {
        prune_dead_tmux_windows(&exact_session, socket, max_dead);
        return true;
    }

    // Cold start: create the detached session with our command as its first window and mark only
    // that window with `@dmenu_run 1`.
    let mut create = tmux_command(socket);
    create.args(["new-session", "-d", "-s", session, "-n", &win_name]);
    push_tmux_env_args(&mut create);
    push_tmux_shell_command(&mut create, &shell, safe_cmd);
    create.args([
        ";",
        "set-option",
        "-w",
        "-t",
        &exact_target,
        TMUX_DMENU_WINDOW_TAG,
        "1",
    ]);

    create.status().is_ok_and(|s| s.success())
}

fn spawn_simple_executable_detached(cmdline: &str) -> bool {
    let trimmed = cmdline.trim();
    if !is_simple_executable(trimmed) {
        return false;
    }
    let mut cmd = Command::new(trimmed);
    for key in TMUX_SCRUB_ENV {
        cmd.env_remove(key);
    }
    if should_scrub_ld_library_path() {
        cmd.env_remove("LD_LIBRARY_PATH");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .is_ok()
}

fn spawn_shell_command_detached(cmdline: &str) {
    let shell = user_shell();
    let mut cmd = Command::new(shell);
    for key in TMUX_SCRUB_ENV {
        cmd.env_remove(key);
    }
    if should_scrub_ld_library_path() {
        cmd.env_remove("LD_LIBRARY_PATH");
    }
    let _ = cmd
        .arg("-c")
        .arg(cmdline)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

fn spawn_run_command_with_socket(
    cmdline: &str,
    tmux_session: Option<&str>,
    socket: Option<&str>,
    max_dead: usize,
) {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() {
        return;
    }
    // Launch plain standalone executables (e.g. GUI apps like `ghostty`, `firefox`)
    // detached directly instead of inside a tmux pane. Shell commands, pipelines,
    // commands with arguments, and shell aliases/functions still run in tmux.
    if spawn_simple_executable_detached(trimmed) {
        return;
    }
    if let Some(session) = tmux_session {
        if spawn_command_in_tmux_with_socket(trimmed, session, socket, max_dead) {
            return;
        }
    }
    spawn_shell_command_detached(trimmed);
}

fn spawn_run_command(cmdline: &str, tmux_session: Option<&str>) {
    spawn_run_command_with_socket(cmdline, tmux_session, None, TMUX_MAX_DEAD_WINDOWS);
}

pub fn run(config: Config) -> CompResult<()> {
    let mut x11 = X11Context::open()?;
    let parentwin = x11.root.max(config.embed);

    let mut fonts = FontEngine::new(&config.fontstrings)?;
    let font_h = fonts.primary_font_height();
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

    let run_mode = state.config.run_mode;
    let tmux_session = state.config.tmux_session.clone();
    let measure_widths = state.config.lines == 0;
    let keyboard_grabbed;
    let items = if run_mode {
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        discover_path_items(&mut fonts, state.lrpad, measure_widths)
    } else if state.config.nostdin {
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        Vec::new()
    } else if state.config.fast && !std::io::stdin().is_terminal() {
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        read_stdin_items(&mut fonts, state.lrpad, measure_widths)?
    } else {
        let items = read_stdin_items(&mut fonts, state.lrpad, measure_widths)?;
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        items
    };
    state.set_items(items);

    #[cfg(target_os = "openbsd")]
    {
        let promises = match (
            state.config.history_enabled,
            state.config.numbat_enabled,
            run_mode,
        ) {
            (_, true, true) => "stdio rpath wpath cpath proc exec unix inet dns",
            (_, true, false) => "stdio rpath wpath cpath proc exec inet dns",
            (_, false, true) => "stdio rpath wpath cpath proc exec unix",
            (true, false, false) => "stdio rpath wpath cpath",
            (false, false, false) => "stdio rpath",
        };
        pledge::pledge(promises, None).map_err(|_| Die::Stderr("Could not pledge".to_owned()))?;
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

    if !keyboard_grabbed {
        x11.grab_keyboard(state.config.embed)?;
    }

    let xfd = unsafe { XConnectionNumber(x11.dpy) };
    let mut ev: XEvent = unsafe { MaybeUninit::zeroed().assume_init() };
    let mut pending_launch: Option<String> = None;

    loop {
        if state.poll_async_ready() {
            if let Some(ref pipe) = wake_pipe {
                pipe.drain();
            }
            render_menu(&mut state, &mut fonts, &mut canvas, false);
            x11.present(&canvas);
        }

        if state.has_async_pending() {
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
                        if state.poll_async_ready() {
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
                            if run_mode {
                                if exit {
                                    pending_launch = Some(text);
                                    break;
                                }
                                spawn_run_command(&text, tmux_session.as_deref());
                            } else {
                                println!("{}", text);
                                if exit {
                                    break;
                                }
                            }
                        }
                        MenuAction::LaunchApp {
                            display,
                            target,
                            exit,
                        } => {
                            state.record_frecency(&display);
                            if run_mode {
                                if exit {
                                    pending_launch = Some(target);
                                    break;
                                }
                                spawn_run_command(&target, tmux_session.as_deref());
                            } else {
                                println!("{}", target);
                                if exit {
                                    break;
                                }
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

    // Close the popup window and release the X11 keyboard grab before invoking tmux/shell.
    drop(x11);
    if let Some(cmd) = pending_launch {
        spawn_run_command(&cmd, tmux_session.as_deref());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_executable_classification() {
        assert!(is_simple_executable("firefox"));
        assert!(is_simple_executable("/usr/bin/firefox"));
        assert!(is_simple_executable("my-tool_2.0"));
        assert!(!is_simple_executable(""));
        assert!(!is_simple_executable("firefox https://example.com"));
        assert!(!is_simple_executable("echo hi | xclip"));
        assert!(!is_simple_executable("FOO=1 bar"));
        assert!(!is_simple_executable("~/bin/app"));
    }

    #[test]
    fn discovers_and_caches_path_executables() {
        let base =
            std::env::temp_dir().join(format!("dmenu-path-discover-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let bin1 = base.join("bin1");
        let bin2 = base.join("bin2");
        fs::create_dir_all(&bin1).unwrap();
        fs::create_dir_all(&bin2).unwrap();

        let make_file = |path: &Path, mode: u32| {
            fs::write(path, b"#!/bin/sh\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };

        make_file(&bin1.join("zeta"), 0o755);
        make_file(&bin1.join("alpha"), 0o755);
        make_file(&bin1.join("not_exec"), 0o644);
        make_file(&bin1.join(".hidden_exec"), 0o755);
        make_file(&bin2.join("beta"), 0o755);
        make_file(&bin2.join("alpha"), 0o755); // duplicate across dirs

        let path_env = format!("{}:{}", bin1.display(), bin2.display());
        let cache_file = base.join("cache").join("dmenu_run");

        let first = discover_path_executables(&path_env, Some(&cache_file));
        assert_eq!(first, vec!["alpha", "beta", "zeta"]);
        assert!(cache_file.exists());
        assert!(is_path_cache_fresh(&cache_file, &path_env));

        // Second call reads directly from cache
        let second = discover_path_executables(&path_env, Some(&cache_file));
        assert_eq!(second, vec!["alpha", "beta", "zeta"]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn tmux_window_name_sanitizes_and_truncates() {
        assert_eq!(tmux_window_name("echo   hello\tworld"), "echo hello world");
        assert_eq!(tmux_window_name("   "), "cmd");
        assert_eq!(tmux_window_name(";"), "cmd");
        assert_eq!(tmux_window_name("\x1b\n"), "cmd");
        let long = "cargo test --workspace --all-targets --nocapture";
        let truncated = tmux_window_name(long);
        assert!(truncated.chars().count() <= TMUX_WINDOW_NAME_MAX_CHARS);
        assert_eq!(truncated, "cargo test --workspace -");
    }

    #[test]
    fn select_dead_windows_to_prune_keeps_live_active_and_newest_dead() {
        let listing = "\
@1\t1\t0\t
@10\t1\t0\t1
@2\t1\t0\t1
@5\t0\t0\t1
@12\t1\t0\t1
@15\t1\t1\t1
";
        // 4 dead dmenu windows (3 inactive: @2, @10, @12; 1 active: @15),
        // 1 live dmenu window (@5), and 1 non-dmenu dead window (@1, untouched).
        // With max_dead = 2, prune oldest 2 inactive dead dmenu windows: @2 and @10.
        assert_eq!(
            select_dead_windows_to_prune(listing, 2),
            vec!["@2".to_owned(), "@10".to_owned()]
        );
        // With max_dead = 4, nothing to prune.
        assert!(select_dead_windows_to_prune(listing, 4).is_empty());
    }

    #[test]
    fn spawns_commands_in_isolated_tmux_session_and_prunes_dead_windows() {
        if Command::new("tmux")
            .arg("-V")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            return;
        }

        struct TmuxTestGuard(String);
        impl Drop for TmuxTestGuard {
            fn drop(&mut self) {
                let _ = Command::new("tmux")
                    .args(["-L", &self.0, "kill-server"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }

        let sock = format!("dmenu-test-{}", std::process::id());
        let _guard = TmuxTestGuard(sock.clone());

        // Create a prefix-matching session "floaty-extra" and an existing interactive "floaty"
        // session with a live shell window so we can verify exact targeting and background `-d`.
        for (sess, win_name) in [("floaty-extra", "other"), ("floaty", "main-shell")] {
            let status = Command::new("tmux")
                .args([
                    "-L",
                    &sock,
                    "new-session",
                    "-d",
                    "-s",
                    sess,
                    "-n",
                    win_name,
                    "sleep 30",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        }

        // Spawn a command into existing session "floaty" that prints output and calls `exit 7`.
        // The pane should stay alive in the interactive default shell (no "Pane is dead").
        assert!(spawn_command_in_tmux_with_socket(
            "echo fourth; exit 7",
            "floaty",
            Some(&sock),
            2
        ));
        sleep(Duration::from_millis(600));

        // Verify "floaty-extra" was completely untouched (still 1 live window).
        let extra_out = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty-extra",
                "-F",
                "#{window_id}\t#{pane_dead}",
            ])
            .output()
            .unwrap();
        assert!(extra_out.status.success());
        let extra_lines: Vec<&str> = std::str::from_utf8(&extra_out.stdout)
            .unwrap()
            .lines()
            .collect();
        assert_eq!(extra_lines.len(), 1);
        assert!(extra_lines[0].ends_with("\t0"));

        // Verify a subsequent user-created window in "floaty" is not tagged `@dmenu_run` and
        // closes normally on exit.
        let user_win_status = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "new-window",
                "-d",
                "-t",
                "=floaty:",
                "-n",
                "user-ephemeral",
                "/bin/sh",
                "-c",
                "true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(user_win_status.success());
        sleep(Duration::from_millis(200));

        // Verify "floaty" kept "main-shell" active (background window creation), closed
        // "user-ephemeral", and kept the dmenu window alive in an interactive shell.
        let floaty_out = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty",
                "-F",
                "#{window_id}\t#{window_name}\t#{pane_dead}\t#{window_active}\t#{@dmenu_run}",
            ])
            .output()
            .unwrap();
        assert!(floaty_out.status.success());
        let floaty_stdout = String::from_utf8_lossy(&floaty_out.stdout);
        let floaty_lines: Vec<&str> = floaty_stdout.lines().collect();
        assert!(
            !floaty_stdout.contains("user-ephemeral"),
            "user window should have closed normally:\n{}",
            floaty_stdout
        );
        let active_line = floaty_lines
            .iter()
            .find(|l| l.contains("\tmain-shell\t"))
            .expect("expected main-shell window in =floaty");
        assert!(
            active_line.ends_with("\tmain-shell\t0\t1\t"),
            "expected main-shell to remain active (background spawns), got: {}",
            active_line
        );
        let fourth_line = floaty_lines
            .iter()
            .find(|l| l.contains("echo fourth; exit 7"))
            .expect("expected dmenu window in =floaty");
        assert!(
            fourth_line.ends_with("\t0\t0\t1"),
            "expected dmenu window to remain alive (pane_dead=0, inactive, @dmenu_run=1), got: {}",
            fourth_line
        );
        let fourth_id = fourth_line.split('\t').next().unwrap();

        // Send a follow-up command to verify the interactive default shell is live, then exit
        // and confirm the window closes cleanly without leaving a dead pane.
        let send_followup = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "send-keys",
                "-t",
                fourth_id,
                "echo followup_ok",
                "Enter",
            ])
            .status()
            .unwrap();
        assert!(send_followup.success());

        let mut captured = String::new();
        for _ in 0..40 {
            let pane_out = Command::new("tmux")
                .args([
                    "-L",
                    &sock,
                    "capture-pane",
                    "-t",
                    fourth_id,
                    "-p",
                    "-S",
                    "-",
                ])
                .output()
                .unwrap();
            assert!(pane_out.status.success());
            captured = String::from_utf8_lossy(&pane_out.stdout).into_owned();
            if captured.contains("fourth") && captured.contains("followup_ok") {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(
            captured.contains("fourth") && captured.contains("followup_ok"),
            "expected command + follow-up interactive output in pane, got:\n{}",
            captured
        );

        let send_exit = Command::new("tmux")
            .args(["-L", &sock, "send-keys", "-t", fourth_id, "exit", "Enter"])
            .status()
            .unwrap();
        assert!(send_exit.success());
        let mut closed = false;
        for _ in 0..40 {
            let after_exit = Command::new("tmux")
                .args([
                    "-L",
                    &sock,
                    "list-windows",
                    "-t",
                    "=floaty",
                    "-F",
                    "#{window_id}",
                ])
                .output()
                .unwrap();
            let ids = String::from_utf8_lossy(&after_exit.stdout);
            if !ids.lines().any(|id| id == fourth_id) {
                closed = true;
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(
            closed,
            "expected window {} to close cleanly after `exit`",
            fourth_id
        );

        // Also verify cold start into a brand-new session stays alive in the interactive shell
        // and tags `@dmenu_run 1`.
        assert!(spawn_command_in_tmux_with_socket(
            "echo cold; exit 5",
            "coldstart",
            Some(&sock),
            2
        ));
        sleep(Duration::from_millis(400));
        let cold_out = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=coldstart",
                "-F",
                "#{window_name}\t#{pane_dead}\t#{@dmenu_run}",
            ])
            .output()
            .unwrap();
        assert!(cold_out.status.success());
        let cold_stdout = String::from_utf8_lossy(&cold_out.stdout);
        assert!(
            cold_stdout.contains("echo cold; exit 5\t0\t1"),
            "unexpected coldstart window output:\n{}",
            cold_stdout
        );
    }

    #[test]
    fn spawns_simple_binary_detached_and_scrubs_tmux_env_for_shell_commands() {
        if Command::new("tmux")
            .arg("-V")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            return;
        }

        struct CleanupGuard {
            sock: String,
            dir: PathBuf,
        }
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                let _ = Command::new("tmux")
                    .args(["-L", &self.sock, "kill-server"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = fs::remove_dir_all(&self.dir);
            }
        }

        let sock = format!("dmenu-bin-test-{}", std::process::id());
        let dir = std::env::temp_dir().join(format!("dmenu-bin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _guard = CleanupGuard {
            sock: sock.clone(),
            dir: dir.clone(),
        };

        let status = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "new-session",
                "-d",
                "-s",
                "floaty",
                "-n",
                "main-shell",
                "sleep 30",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());

        // Inject leaked host-terminal env vars into the tmux server's global environment.
        for (k, v) in [
            ("GHOSTTY_SURFACE_ID", "0xdeadbeef"),
            ("GDK_PIXBUF_MODULE_FILE", "/snap/ghostty/fake.cache"),
            ("WINDOWID", "123456"),
        ] {
            let s = Command::new("tmux")
                .args(["-L", &sock, "set-environment", "-g", k, v])
                .status()
                .unwrap();
            assert!(s.success());
        }

        // 1. Plain executable should spawn detached directly without creating a tmux window.
        let marker = dir.join("binary-ran");
        let bin_path = dir.join("my-gui-bin");
        fs::write(
            &bin_path,
            format!(
                "#!/bin/sh\nprintf 'TMUX=%s\\nGHOSTTY=%s\\n' \"$TMUX\" \"$GHOSTTY_SURFACE_ID\" > \"{}\"\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).unwrap();

        spawn_run_command_with_socket(
            bin_path.to_str().unwrap(),
            Some("floaty"),
            Some(&sock),
            TMUX_MAX_DEAD_WINDOWS,
        );

        for _ in 0..40 {
            if marker.exists() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(marker.exists(), "expected detached binary to execute");
        let marker_content = fs::read_to_string(&marker).unwrap();
        assert_eq!(marker_content, "TMUX=\nGHOSTTY=\n");

        let wins_after_bin = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty",
                "-F",
                "#{window_name}",
            ])
            .output()
            .unwrap();
        assert!(wins_after_bin.status.success());
        let wins_str = String::from_utf8_lossy(&wins_after_bin.stdout);
        assert_eq!(
            wins_str.lines().collect::<Vec<_>>(),
            vec!["main-shell"],
            "plain binary should not spawn a tmux window, got:\n{}",
            wins_str
        );

        // 2. Shell command (with args/operators) should run in tmux with leaked env scrubbed.
        let env_marker = dir.join("shell-env");
        let shell_cmd = format!(
            "printf 'TMUX=%s\\nPANE=%s\\nGHOSTTY=%s\\nGDK=%s\\nWIN=%s\\n' \"$TMUX\" \"$TMUX_PANE\" \"$GHOSTTY_SURFACE_ID\" \"$GDK_PIXBUF_MODULE_FILE\" \"$WINDOWID\" > \"{}\"",
            env_marker.display()
        );
        spawn_run_command_with_socket(
            &shell_cmd,
            Some("floaty"),
            Some(&sock),
            TMUX_MAX_DEAD_WINDOWS,
        );

        for _ in 0..60 {
            if env_marker.exists() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(
            env_marker.exists(),
            "expected shell command to execute in tmux"
        );
        let env_content = fs::read_to_string(&env_marker).unwrap();
        assert_eq!(
            env_content, "TMUX=\nPANE=\nGHOSTTY=\nGDK=\nWIN=\n",
            "expected leaked tmux/terminal env vars to be scrubbed"
        );

        // 3. Unknown single-word command (e.g. shell alias/function/typo) falls through to tmux.
        spawn_run_command_with_socket(
            "dmenu_nonexistent_alias_xyz_12345",
            Some("floaty"),
            Some(&sock),
            TMUX_MAX_DEAD_WINDOWS,
        );
        sleep(Duration::from_millis(200));
        let wins_after_alias = Command::new("tmux")
            .args([
                "-L",
                &sock,
                "list-windows",
                "-t",
                "=floaty",
                "-F",
                "#{window_name}\t#{@dmenu_run}",
            ])
            .output()
            .unwrap();
        assert!(wins_after_alias.status.success());
        let alias_str = String::from_utf8_lossy(&wins_after_alias.stdout);
        assert!(
            alias_str.contains("dmenu_nonexistent_alias_\t1"),
            "expected non-binary single word to fall through to tmux, got:\n{}",
            alias_str
        );
    }
}
