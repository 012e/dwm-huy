use libc::{c_char, c_int, c_long, c_void};
use std::mem::MaybeUninit;
use std::ptr;
use x11::xinerama::{XineramaQueryScreens, XineramaScreenInfo};
use x11::xlib::{
    CWBackPixel, CWBorderPixel, CWEventMask, CWOverrideRedirect, ExposureMask, FocusChangeMask,
    KeyPressMask, PointerRoot, SubstructureNotifyMask, VisibilityChangeMask, Window, XClassHint,
    XCreateIC, XCreateWindow, XFree, XGetInputFocus, XGetWindowAttributes, XIMPreeditNothing,
    XIMStatusNothing, XMapRaised, XOpenIM, XQueryPointer, XQueryTree, XSelectInput, XSetClassHint,
    XSetWindowAttributes,
};

use crate::additional_bindings::xlib::{XNClientWindow, XNFocusWindow, XNInputStyle};
use crate::config::{Clrs::*, Schemes::*, WindowWidth};
use crate::drw::Drw;
use crate::result::*;
use crate::util::grabfocus;

#[inline]
fn intersect(x: c_int, y: c_int, w: c_int, h: c_int, r: *mut XineramaScreenInfo) -> c_int {
    unsafe {
        0.max((x + w).min(((*r).x_org + (*r).width) as c_int) - x.max((*r).x_org as c_int))
            * 0.max((y + h).min(((*r).y_org + (*r).height) as c_int) - y.max((*r).y_org as c_int))
    }
}

pub fn compute_vertical_layout(
    font_h: u32,
    min_h: u32,
    lines: u32,
    sep_h: u32,
    item_spacing: u32,
) -> (u32, u32, c_int, c_int) {
    if lines > 0 {
        let input_pad = 5;
        let item_pad = 2;
        let bh = (font_h + item_pad * 2).max(min_h);
        let input_h = (font_h + input_pad * 2).max(min_h);
        let sep_gap = if sep_h > 0 { item_spacing } else { 0 };
        let list_y = (input_h + sep_h + sep_gap) as c_int;
        let items_h = lines * bh + lines.saturating_sub(1) * item_spacing + item_pad;
        let total_h = list_y + items_h as c_int;
        (bh, input_h, list_y, total_h)
    } else {
        let bh = (font_h + 4).max(min_h);
        (bh, bh, bh as c_int, bh as c_int)
    }
}

pub fn compute_window_geometry(
    mon_x: c_int,
    mon_y: c_int,
    mon_w: c_int,
    mon_h: c_int,
    total_h: c_int,
    center: bool,
    topbar: bool,
    width_spec: WindowWidth,
    border_width: u32,
) -> (c_int, c_int, c_int, u32) {
    if center {
        let desired_w = match width_spec {
            WindowWidth::Percent(pct) => ((mon_w as i64 * pct as i64) / 100) as c_int,
            WindowWidth::Pixels(px) => px as c_int,
        };
        let max_inner_w = (mon_w - 2 * border_width as c_int).max(1);
        let w = desired_w.max(1).min(max_inner_w);
        let bw = border_width as c_int;
        let x = mon_x + ((mon_w - w - 2 * bw) / 2).max(0);
        let y = mon_y + ((mon_h - total_h - 2 * bw) / 2).max(0);
        (x, y, w, border_width)
    } else {
        let bw = border_width as c_int;
        let w = (mon_w - 2 * bw).max(1);
        let x = mon_x;
        let y = mon_y
            + if topbar {
                0
            } else {
                (mon_h - total_h - 2 * bw).max(0)
            };
        (x, y, w, border_width)
    }
}

impl Drw {
    pub fn setup(&mut self, parentwin: u64, root: u64) -> CompResult<()> {
        unsafe {
            let mut x: c_int;
            let mut y: c_int;

            let mut ch: XClassHint = XClassHint {
                res_name: (*b"dmenu\0").as_ptr() as *mut c_char,
                res_class: (*b"dmenu\0").as_ptr() as *mut c_char,
            };

            // appearances are set up in constructor

            let font_h = self.fonts.iter().map(|f| f.height).max().unwrap();
            let (bh, input_h, list_y, total_h) = compute_vertical_layout(
                font_h,
                self.config.render_minheight,
                self.config.lines,
                self.config.separator_height,
                self.config.item_spacing,
            );
            self.pseudo_globals.bh = bh;
            self.pseudo_globals.input_h = input_h;
            self.pseudo_globals.list_y = list_y;
            self.h = total_h;

            let mut dws: *mut Window = ptr::null_mut();
            let mut w = MaybeUninit::<Window>::uninit();
            let mut dw = MaybeUninit::<Window>::uninit();
            let n: c_int;
            let info = if cfg!(feature = "Xinerama") && parentwin == root {
                let mut __n = MaybeUninit::uninit();
                let ret = XineramaQueryScreens(self.dpy, __n.as_mut_ptr());
                n = __n.assume_init();
                ret
            } else {
                // Setting n=0 isn't required here, but rustc isn't smart enough
                // to realize that the only use of n can't occur if this branch is taken
                n = 0;
                ptr::null_mut()
            };
            let (mon_x, mon_y, mon_w, mon_h) =
                if cfg!(feature = "Xinerama") && info != ptr::null_mut() {
                    let mut i = 0;
                    let mut area = 0;
                    let mut di = MaybeUninit::<c_int>::uninit();
                    let mut a;
                    let mut pw;

                    XGetInputFocus(self.dpy, w.as_mut_ptr(), di.as_mut_ptr());
                    if self.config.mon >= 0 && self.config.mon < n {
                        i = self.config.mon;
                    } else if w.assume_init() != root
                        && w.assume_init() != PointerRoot as u64
                        && w.assume_init() != 0
                    {
                        /* find top-level window containing current input focus */
                        while {
                            pw = w.assume_init();
                            let mut _du = MaybeUninit::uninit();
                            if XQueryTree(
                                self.dpy,
                                pw,
                                dw.as_mut_ptr(),
                                w.as_mut_ptr(),
                                &mut dws,
                                _du.as_mut_ptr(),
                            ) != 0
                                && dws != ptr::null_mut()
                            {
                                XFree(dws as *mut c_void);
                            }
                            w.assume_init() != root && w.assume_init() != pw
                        } {} // do-while
                             /* find xinerama screen with which the window intersects most */
                        if XGetWindowAttributes(self.dpy, pw, &mut self.wa) != 0 {
                            for j in 0..n {
                                a = intersect(
                                    self.wa.x,
                                    self.wa.y,
                                    self.wa.width,
                                    self.wa.height,
                                    info.offset(j as isize),
                                );
                                if a > area {
                                    area = a;
                                    i = j;
                                }
                            }
                        }
                    }
                    /* no focused window is on screen, so use pointer location instead */
                    let mut _du = MaybeUninit::uninit();
                    let mut __x = MaybeUninit::uninit();
                    let mut __y = MaybeUninit::uninit();
                    if self.config.mon < 0
                        && area == 0
                        && XQueryPointer(
                            self.dpy,
                            root,
                            dw.as_mut_ptr(),
                            dw.as_mut_ptr(),
                            __x.as_mut_ptr(),
                            __y.as_mut_ptr(),
                            di.as_mut_ptr(),
                            di.as_mut_ptr(),
                            _du.as_mut_ptr(),
                        ) != 0
                    {
                        x = __x.assume_init();
                        y = __y.assume_init();
                        for j in 0..n {
                            i = j; // this is here to bypass rust's shadowing rules in an efficient way
                            if intersect(x, y, 1, 1, info.offset(i as isize)) != 0 {
                                break;
                            }
                        }
                    }
                    let screen_info = *info.offset(i as isize);
                    XFree(info as *mut c_void);
                    (
                        screen_info.x_org as c_int,
                        screen_info.y_org as c_int,
                        screen_info.width as c_int,
                        screen_info.height as c_int,
                    )
                } else {
                    if XGetWindowAttributes(self.dpy, parentwin, &mut self.wa) == 0 {
                        return Die::stderr(format!(
                            "could not get embedding window attributes: 0x{:?}",
                            parentwin
                        ));
                    }
                    (0, 0, self.wa.width, self.wa.height)
                };

            let center = self.config.center && self.config.embed == 0;
            let effective_bw = if center || self.config.border_width_explicit {
                self.config.border_width
            } else {
                0
            };
            let (win_x, win_y, win_w, win_bw) = compute_window_geometry(
                mon_x,
                mon_y,
                mon_w,
                mon_h,
                self.h,
                center,
                self.config.topbar,
                self.config.window_width,
                effective_bw,
            );
            x = win_x;
            y = win_y;
            self.w = win_w;

            let mut swa = XSetWindowAttributes {
                override_redirect: true as i32,
                background_pixel: (*self.pseudo_globals.schemeset[SchemeNorm as usize]
                    [ColBg as usize])
                    .pixel,
                event_mask: ExposureMask | KeyPressMask | VisibilityChangeMask,
                background_pixmap: 0,
                backing_pixel: 0,
                backing_store: 0,
                backing_planes: 0,
                bit_gravity: 0,
                border_pixel: (*self.pseudo_globals.schemeset[SchemeBorder as usize]
                    [ColBg as usize])
                    .pixel,
                border_pixmap: 0,
                colormap: 0,
                cursor: 0,
                do_not_propagate_mask: false as c_long,
                save_under: 0,
                win_gravity: 0,
            };
            self.pseudo_globals.win = XCreateWindow(
                self.dpy,
                parentwin,
                x,
                y,
                self.w as u32,
                self.h as u32,
                win_bw,
                0,
                0,
                ptr::null_mut(),
                CWOverrideRedirect | CWBackPixel | CWBorderPixel | CWEventMask,
                &mut swa,
            );
            XSetClassHint(self.dpy, self.pseudo_globals.win, &mut ch);

            /* input methods */
            let xim = XOpenIM(self.dpy, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            if xim == ptr::null_mut() {
                return Die::stderr("XOpenIM failed: could not open input device".to_owned());
            }

            self.pseudo_globals.xic = XCreateIC(
                xim,
                XNInputStyle,
                XIMPreeditNothing | XIMStatusNothing,
                XNClientWindow,
                self.pseudo_globals.win,
                XNFocusWindow,
                self.pseudo_globals.win,
                ptr::null_mut::<c_void>(),
            );
            // void* makes sure the value is large enough for varargs to properly stop
            // parsing. Any smaller and it will skip over, causing a segfault

            XMapRaised(self.dpy, self.pseudo_globals.win);

            if self.config.embed != 0 {
                XSelectInput(
                    self.dpy,
                    parentwin,
                    FocusChangeMask | SubstructureNotifyMask,
                );
                let mut du = MaybeUninit::uninit();
                if XQueryTree(
                    self.dpy,
                    parentwin,
                    dw.as_mut_ptr(),
                    w.as_mut_ptr(),
                    &mut dws,
                    du.as_mut_ptr(),
                ) != 0
                    && dws != ptr::null_mut()
                {
                    for i in 0..du.assume_init() {
                        if *dws.offset(i as isize) == self.pseudo_globals.win {
                            break;
                        }
                        XSelectInput(self.dpy, *dws.offset(i as isize), FocusChangeMask);
                    }
                    XFree(dws as *mut c_void);
                }
                grabfocus(self)?;
            }

            self.draw()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_geometry_matches_rofi_20_percent() {
        let (x, y, w, bw) =
            compute_window_geometry(0, 0, 1920, 1080, 320, true, true, WindowWidth::Percent(20), 3);
        assert_eq!(w, 384);
        assert_eq!(bw, 3);
        assert_eq!(x, (1920 - 384 - 6) / 2);
        assert_eq!(y, (1080 - 320 - 6) / 2);
    }

    #[test]
    fn centered_geometry_respects_monitor_origin_and_pixels() {
        let (x, y, w, bw) = compute_window_geometry(
            1920,
            0,
            2560,
            1440,
            300,
            true,
            true,
            WindowWidth::Pixels(420),
            2,
        );
        assert_eq!(w, 420);
        assert_eq!(bw, 2);
        assert_eq!(x, 1920 + (2560 - 420 - 4) / 2);
        assert_eq!(y, (1440 - 300 - 4) / 2);
    }

    #[test]
    fn vertical_layout_accounts_for_padding_separator_and_spacing() {
        let (bh, input_h, list_y, total_h) = compute_vertical_layout(33, 4, 7, 2, 2);
        assert_eq!(bh, 37);
        assert_eq!(input_h, 43);
        assert_eq!(list_y, 47);
        assert_eq!(total_h, 47 + 7 * 37 + 6 * 2 + 2);
    }
}
