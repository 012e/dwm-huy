//! X11 display, window, input method, selection, and software blit wrapper.

#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;
use std::thread::sleep;
use std::time::Duration;

use libc::{c_char, c_int, c_long, c_uint, c_ulong, setlocale, LC_CTYPE};
use x11::xinerama::{XineramaQueryScreens, XineramaScreenInfo};
use x11::xlib::*;

use crate::core::config::RgbColor;
use crate::core::input::{Key, KeyEvent, Modifiers, PasteSource};
use crate::core::layout::MonitorRect;
use crate::core::result::{CompResult, Die};
use crate::render::Canvas;

const XN_INPUT_STYLE: *const c_char = c"inputStyle".as_ptr();
const XN_CLIENT_WINDOW: *const c_char = c"clientWindow".as_ptr();
const XN_FOCUS_WINDOW: *const c_char = c"focusWindow".as_ptr();

pub struct WindowSpec {
    pub parentwin: Window,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub bw: u32,
    pub bg: RgbColor,
    pub border: RgbColor,
    pub embed: Window,
}

pub struct X11Context {
    pub dpy: *mut Display,
    pub root: Window,
    visual: *mut Visual,
    depth: u32,
    colormap: Colormap,
    gc: GC,
    pub win: Window,
    pixmap: Pixmap,
    xim: XIM,
    xic: XIC,
    pub utf8_atom: Atom,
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
            XUngrabKeyboard(self.dpy, CurrentTime);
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
    pub fn open() -> CompResult<Self> {
        unsafe {
            if setlocale(LC_CTYPE, c"".as_ptr()).is_null() || XSupportsLocale() == 0 {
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
            if gc.is_null() {
                XCloseDisplay(dpy);
                return Die::stderr("cannot create graphics context".to_owned());
            }
            let utf8_atom = XInternAtom(dpy, c"UTF8_STRING".as_ptr(), False);
            let clipboard_atom = XInternAtom(dpy, c"CLIPBOARD".as_ptr(), False);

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

    pub fn try_grab_keyboard(&self, embed: Window) -> bool {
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

    pub fn grab_keyboard(&self, embed: Window) -> CompResult<()> {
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

    pub fn grab_focus(&self) -> CompResult<()> {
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

    pub fn detect_monitor(&self, parentwin: Window, requested_mon: i32) -> CompResult<MonitorRect> {
        unsafe {
            let mut n: c_int = 0;
            let info: *mut XineramaScreenInfo =
                if cfg!(feature = "Xinerama") && parentwin == self.root {
                    XineramaQueryScreens(self.dpy, &mut n)
                } else {
                    ptr::null_mut()
                };

            if cfg!(feature = "Xinerama") && !info.is_null() {
                if n > 0 {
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
                            self.dpy, self.root, &mut dw, &mut dw, &mut px, &mut py, &mut di,
                            &mut di, &mut du,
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
                XFree(info as *mut c_void);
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

    pub fn create_window(&mut self, spec: WindowSpec) -> CompResult<()> {
        unsafe {
            let mut swa: XSetWindowAttributes = std::mem::zeroed();
            swa.override_redirect = True;
            swa.background_pixel = self.alloc_pixel(spec.bg);
            swa.border_pixel = self.alloc_pixel(spec.border);
            swa.event_mask = ExposureMask | KeyPressMask | VisibilityChangeMask;

            self.win = XCreateWindow(
                self.dpy,
                spec.parentwin,
                spec.x,
                spec.y,
                spec.w,
                spec.h,
                spec.bw,
                CopyFromParent,
                InputOutput as c_uint,
                CopyFromParent as *mut Visual,
                CWOverrideRedirect | CWBackPixel | CWBorderPixel | CWEventMask,
                &mut swa,
            );
            self.win_w = spec.w;
            self.win_h = spec.h;
            self.pixmap = XCreatePixmap(
                self.dpy,
                self.root,
                spec.w.max(1),
                spec.h.max(1),
                self.depth,
            );

            let mut ch = XClassHint {
                res_name: c"dmenu".as_ptr() as *mut c_char,
                res_class: c"dmenu".as_ptr() as *mut c_char,
            };
            XSetClassHint(self.dpy, self.win, &mut ch);

            self.xim = XOpenIM(self.dpy, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            if !self.xim.is_null() {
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
            }

            XMapRaised(self.dpy, self.win);

            if spec.embed != 0 {
                XSelectInput(
                    self.dpy,
                    spec.parentwin,
                    FocusChangeMask | SubstructureNotifyMask,
                );
                let mut dw: Window = 0;
                let mut w_ret: Window = 0;
                let mut dws: *mut Window = ptr::null_mut();
                let mut du: c_uint = 0;
                if XQueryTree(
                    self.dpy,
                    spec.parentwin,
                    &mut dw,
                    &mut w_ret,
                    &mut dws,
                    &mut du,
                ) != 0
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
    pub fn present(&self, canvas: &Canvas) {
        let w = canvas.width().min(self.win_w);
        let h = canvas.height().min(self.win_h);
        if w == 0 || h == 0 {
            return;
        }
        let Some(pixel_count) = (w as usize).checked_mul(h as usize) else {
            return;
        };
        let Some(bytes_per_line) = (w as usize)
            .checked_mul(std::mem::size_of::<u32>())
            .and_then(|b| c_int::try_from(b).ok())
        else {
            return;
        };

        unsafe {
            // Allocate zero-initialized buffer for XImage; XDestroyImage frees `data`.
            let raw = libc::calloc(pixel_count, std::mem::size_of::<u32>()) as *mut u32;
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
                ptr::copy_nonoverlapping(src.as_ptr(), raw, pixel_count);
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
                bytes_per_line,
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

    pub fn flush_expose(&self) {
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

    pub fn request_paste(&self, src: PasteSource) {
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

    pub fn read_paste_property(&self) -> Option<String> {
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
                True,
                self.utf8_atom,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut prop,
            );
            if ok == 0 && !prop.is_null() {
                let result = if actual_type == self.utf8_atom && actual_format == 8 {
                    Some(
                        String::from_utf8_lossy(std::slice::from_raw_parts(prop, nitems as usize))
                            .into_owned(),
                    )
                } else {
                    None
                };
                XFree(prop as *mut c_void);
                result
            } else {
                None
            }
        }
    }

    pub fn translate_key_event(&self, mut ev: XKeyEvent) -> Option<KeyEvent> {
        use x11::keysym::*;
        unsafe {
            let mut buf = [0u8; 64];
            let mut ksym: KeySym = 0;
            let mut status: Status = 0;

            let text_str = if !self.xic.is_null() {
                let len = XmbLookupString(
                    self.xic,
                    &mut ev,
                    buf.as_mut_ptr() as *mut c_char,
                    buf.len() as c_int,
                    &mut ksym,
                    &mut status,
                );
                if status == XBufferOverflow && len > 0 {
                    let mut dyn_buf = vec![0u8; len as usize];
                    let len2 = XmbLookupString(
                        self.xic,
                        &mut ev,
                        dyn_buf.as_mut_ptr() as *mut c_char,
                        dyn_buf.len() as c_int,
                        &mut ksym,
                        &mut status,
                    );
                    if len2 > 0 {
                        let n = (len2 as usize).min(dyn_buf.len());
                        String::from_utf8_lossy(&dyn_buf[..n]).into_owned()
                    } else {
                        String::new()
                    }
                } else if len > 0 {
                    let n = (len as usize).min(buf.len());
                    String::from_utf8_lossy(&buf[..n]).into_owned()
                } else {
                    String::new()
                }
            } else {
                let len = XLookupString(
                    &mut ev,
                    buf.as_mut_ptr() as *mut c_char,
                    buf.len() as c_int,
                    &mut ksym,
                    ptr::null_mut(),
                );
                status = if ksym != 0 {
                    XLookupBoth
                } else if len > 0 {
                    XLookupChars
                } else {
                    XLookupNone
                };
                if len > 0 {
                    let n = (len as usize).min(buf.len());
                    String::from_utf8_lossy(&buf[..n]).into_owned()
                } else {
                    String::new()
                }
            };

            let mods = Modifiers {
                ctrl: (ev.state & ControlMask) != 0,
                alt: (ev.state & Mod1Mask) != 0,
                shift: (ev.state & ShiftMask) != 0,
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
