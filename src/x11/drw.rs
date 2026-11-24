//! Xlib + Xft + Fontconfig drawing engine (`drw.c` / `Dwm/Drw.lean` port).

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr;

use x11::xft::{self, FcChar32, FcPattern, FcResult, XftColor, XftDraw, XftFont};
use x11::xlib::{self, Display, Drawable, GC, Window, XPoint};
use x11::xrender::XGlyphInfo;

use crate::pure::scale_polygon;
use crate::util::utf8_decode;
use crate::x11::{Pixel, X11Error};

/// Minimal Fontconfig FFI bindings (linked via `build.rs` / `pkg-config fontconfig`).
mod fc {
    use super::*;

    pub type FcBool = c_int;
    pub type FcChar8 = u8;

    #[repr(C)]
    pub struct FcCharSet {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct FcConfig {
        _private: [u8; 0],
    }

    pub const FC_MATCH_PATTERN: c_int = 0;
    pub const FC_TRUE: FcBool = 1;
    pub const FC_CHARSET: &CStr = c"charset";
    pub const FC_SCALABLE: &CStr = c"scalable";

    unsafe extern "C" {
        pub fn FcNameParse(name: *const FcChar8) -> *mut FcPattern;
        pub fn FcPatternDestroy(p: *mut FcPattern);
        pub fn FcPatternDuplicate(p: *const FcPattern) -> *mut FcPattern;
        pub fn FcCharSetCreate() -> *mut FcCharSet;
        pub fn FcCharSetDestroy(fcs: *mut FcCharSet);
        pub fn FcCharSetAddChar(fcs: *mut FcCharSet, ucs4: FcChar32) -> FcBool;
        pub fn FcPatternAddCharSet(
            p: *mut FcPattern,
            object: *const c_char,
            c: *const FcCharSet,
        ) -> FcBool;
        pub fn FcPatternAddBool(p: *mut FcPattern, object: *const c_char, b: FcBool) -> FcBool;
        pub fn FcConfigSubstitute(
            config: *mut FcConfig,
            p: *mut FcPattern,
            kind: c_int,
        ) -> FcBool;
        pub fn FcDefaultSubstitute(pattern: *mut FcPattern);
    }
}

/// Loaded Xft font with optional base Fontconfig pattern for dynamic glyph fallback.
pub struct Fnt {
    xfont: *mut XftFont,
    pattern: *mut FcPattern,
    pub h: i32,
    pub ascent: i32,
}

/// Allocated Xft color triplet (foreground, background, border).
pub struct ColorScheme {
    pub fg: XftColor,
    pub bg: XftColor,
    pub border: XftColor,
    pub fg_pixel: Pixel,
    pub bg_pixel: Pixel,
    pub border_pixel: Pixel,
}

/// Off-screen pixmap & Xft text/shape drawing context.
pub struct Drw {
    dpy: *mut Display,
    screen: c_int,
    root: Window,
    w: i32,
    h: i32,
    drawable: Drawable,
    gc: GC,
    fonts: Vec<Fnt>,
    nomatches: [u32; 128],
    ellipsis_width: Option<u32>,
    invalid_width: Option<u32>,
}

impl Drw {
    /// Create a new drawing surface of size `(w.max(1), h.max(1))`.
    ///
    /// # Safety
    /// `dpy` must be a valid, open X11 `Display` pointer that outlives the returned [`Drw`].
    pub unsafe fn create(dpy: *mut Display, screen: c_int, root: Window, w: i32, h: i32) -> Self {
        let cw = w.max(1);
        let ch = h.max(1);
        // SAFETY: `dpy` is a valid open X11 display handle.
        let (drawable, gc) = unsafe {
            let depth = xlib::XDefaultDepth(dpy, screen) as c_uint;
            let pm = xlib::XCreatePixmap(dpy, root as xlib::Drawable, cw as c_uint, ch as c_uint, depth);
            let gc = xlib::XCreateGC(dpy, root as xlib::Drawable, 0, ptr::null_mut());
            xlib::XSetLineAttributes(
                dpy,
                gc,
                1,
                xlib::LineSolid,
                xlib::CapButt,
                xlib::JoinMiter,
            );
            (pm, gc)
        };
        Self {
            dpy,
            screen,
            root,
            w: cw,
            h: ch,
            drawable,
            gc,
            fonts: Vec::new(),
            nomatches: [0; 128],
            ellipsis_width: None,
            invalid_width: None,
        }
    }

    pub fn width(&self) -> i32 {
        self.w
    }

    pub fn height(&self) -> i32 {
        self.h
    }

    pub fn gc(&self) -> GC {
        self.gc
    }

    pub fn primary_font_height(&self) -> i32 {
        self.fonts.first().map_or(1, |f| f.h)
    }

    pub fn has_fonts(&self) -> bool {
        !self.fonts.is_empty()
    }

    /// Resize the off-screen pixmap, clamping dimensions to `>= 1`.
    pub fn resize(&mut self, w: i32, h: i32) {
        let cw = w.max(1);
        let ch = h.max(1);
        self.w = cw;
        self.h = ch;
        // SAFETY: `self.dpy` is valid; old pixmap is freed before replacement.
        unsafe {
            if self.drawable != 0 {
                xlib::XFreePixmap(self.dpy, self.drawable);
            }
            let depth = xlib::XDefaultDepth(self.dpy, self.screen) as c_uint;
            self.drawable = xlib::XCreatePixmap(
                self.dpy,
                self.root as xlib::Drawable,
                cw as c_uint,
                ch as c_uint,
                depth,
            );
        }
    }

    fn free_fonts(&mut self) {
        for f in self.fonts.drain(..) {
            // SAFETY: Each font and optional pattern was allocated by Xft/Fontconfig.
            unsafe {
                if !f.pattern.is_null() {
                    fc::FcPatternDestroy(f.pattern);
                }
                if !f.xfont.is_null() {
                    xft::XftFontClose(self.dpy, f.xfont);
                }
            }
        }
    }

    fn xfont_create(&self, fontname: &str) -> Option<Fnt> {
        let Ok(cname) = CString::new(fontname) else {
            eprintln!("error, cannot load font from name: '{fontname}'");
            return None;
        };
        // SAFETY: `self.dpy` and `cname` are valid.
        unsafe {
            let xf = xft::XftFontOpenName(self.dpy, self.screen, cname.as_ptr());
            if xf.is_null() {
                eprintln!("error, cannot load font from name: '{fontname}'");
                return None;
            }
            let pat = fc::FcNameParse(cname.as_ptr() as *const fc::FcChar8);
            if pat.is_null() {
                eprintln!("error, cannot parse font name to pattern: '{fontname}'");
                xft::XftFontClose(self.dpy, xf);
                return None;
            }
            let asc = (*xf).ascent;
            let desc = (*xf).descent;
            Some(Fnt {
                xfont: xf,
                pattern: pat,
                h: (asc + desc).max(1),
                ascent: asc,
            })
        }
    }

    /// Load a set of Xft fonts, freeing any previously loaded fonts and resetting caches.
    pub fn fontset_create(&mut self, font_names: &[String]) -> usize {
        self.free_fonts();
        for name in font_names {
            if let Some(f) = self.xfont_create(name) {
                self.fonts.push(f);
            }
        }
        self.nomatches = [0; 128];
        self.ellipsis_width = None;
        self.invalid_width = None;
        self.fonts.len()
    }

    /// Allocate a single Xft color by X11 color name or `#RRGGBB`.
    pub fn clr_create(&self, clrname: &str) -> Result<(XftColor, Pixel), X11Error> {
        let Ok(cname) = CString::new(clrname) else {
            return Err(X11Error::ColorAllocFailed(clrname.to_string()));
        };
        // SAFETY: `self.dpy` and `cname` are valid.
        unsafe {
            let mut clr: XftColor = std::mem::zeroed();
            let vis = xlib::XDefaultVisual(self.dpy, self.screen);
            let cmap = xlib::XDefaultColormap(self.dpy, self.screen);
            if xft::XftColorAllocName(self.dpy, vis, cmap, cname.as_ptr(), &mut clr) == 0 {
                return Err(X11Error::ColorAllocFailed(clrname.to_string()));
            }
            // Match dwm `drw.c`: ensure opaque alpha channel for compositors.
            clr.pixel |= 0xff_u64 << 24;
            let px = clr.pixel;
            Ok((clr, px))
        }
    }

    /// Allocate a 3-color scheme `(fg, bg, border)`.
    pub fn scm_create(
        &self,
        fg: &str,
        bg: &str,
        border: &str,
    ) -> Result<ColorScheme, X11Error> {
        let (c_fg, p_fg) = self.clr_create(fg)?;
        let (c_bg, p_bg) = match self.clr_create(bg) {
            Ok(v) => v,
            Err(e) => {
                self.clr_free(c_fg);
                return Err(e);
            }
        };
        let (c_bd, p_bd) = match self.clr_create(border) {
            Ok(v) => v,
            Err(e) => {
                self.clr_free(c_fg);
                self.clr_free(c_bg);
                return Err(e);
            }
        };
        Ok(ColorScheme {
            fg: c_fg,
            bg: c_bg,
            border: c_bd,
            fg_pixel: p_fg,
            bg_pixel: p_bg,
            border_pixel: p_bd,
        })
    }

    fn clr_free(&self, mut clr: XftColor) {
        // SAFETY: `clr` was allocated on `(self.dpy, self.screen)`.
        unsafe {
            let vis = xlib::XDefaultVisual(self.dpy, self.screen);
            let cmap = xlib::XDefaultColormap(self.dpy, self.screen);
            xft::XftColorFree(self.dpy, vis, cmap, &mut clr);
        }
    }

    /// Free all three colors in a [`ColorScheme`].
    pub fn scm_free(&self, scm: ColorScheme) {
        self.clr_free(scm.fg);
        self.clr_free(scm.bg);
        self.clr_free(scm.border);
    }

    /// Draw a filled or outlined rectangle onto the off-screen pixmap.
    #[allow(clippy::too_many_arguments)]
    pub fn rect(
        &self,
        scm: &ColorScheme,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        filled: bool,
        invert: bool,
    ) {
        let pixel = if invert { scm.bg_pixel } else { scm.fg_pixel };
        // SAFETY: `self.dpy`, `self.drawable`, and `self.gc` are valid.
        unsafe {
            xlib::XSetForeground(self.dpy, self.gc, pixel as c_ulong);
            if filled {
                xlib::XFillRectangle(
                    self.dpy,
                    self.drawable,
                    self.gc,
                    x,
                    y,
                    w.max(0) as c_uint,
                    h.max(0) as c_uint,
                );
            } else {
                xlib::XDrawRectangle(
                    self.dpy,
                    self.drawable,
                    self.gc,
                    x,
                    y,
                    (w - 1).max(0) as c_uint,
                    (h - 1).max(0) as c_uint,
                );
            }
        }
    }

    /// Draw a scaled filled polygon or polyline onto the off-screen pixmap.
    #[allow(clippy::too_many_arguments)]
    pub fn polygon(
        &self,
        scm: &ColorScheme,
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
        if points.is_empty() {
            return;
        }
        let scaled = scale_polygon(x, y, ow, oh, sw, sh, filled, points);
        let mut xpts: Vec<XPoint> = scaled
            .into_iter()
            .map(|(px, py)| XPoint {
                x: px as i16,
                y: py as i16,
            })
            .collect();
        // SAFETY: `xpts` pointer is valid for `xpts.len()` elements.
        unsafe {
            xlib::XSetForeground(self.dpy, self.gc, scm.fg_pixel as c_ulong);
            if filled {
                xlib::XFillPolygon(
                    self.dpy,
                    self.drawable,
                    self.gc,
                    xpts.as_mut_ptr(),
                    xpts.len() as c_int,
                    shape as c_int,
                    xlib::CoordModeOrigin,
                );
            } else {
                xlib::XDrawLines(
                    self.dpy,
                    self.drawable,
                    self.gc,
                    xpts.as_mut_ptr(),
                    xpts.len() as c_int,
                    xlib::CoordModeOrigin,
                );
            }
        }
    }

    fn font_get_exts_width(&self, font: &Fnt, bytes: &[u8]) -> u32 {
        if font.xfont.is_null() || bytes.is_empty() {
            return 0;
        }
        // SAFETY: `bytes` is valid for `bytes.len()`.
        unsafe {
            let mut ext: XGlyphInfo = std::mem::zeroed();
            xft::XftTextExtentsUtf8(
                self.dpy,
                font.xfont,
                bytes.as_ptr(),
                bytes.len() as c_int,
                &mut ext,
            );
            if ext.xOff > 0 { ext.xOff as u32 } else { 0 }
        }
    }

    fn char_exists(&self, font: &Fnt, cp: u32) -> bool {
        if font.xfont.is_null() {
            return false;
        }
        // SAFETY: `self.dpy` and `font.xfont` are valid.
        unsafe { xft::XftCharExists(self.dpy, font.xfont, cp as FcChar32) != 0 }
    }

    fn match_fallback_font(&self, base_pat: *mut FcPattern, cp: u32) -> Option<Fnt> {
        if base_pat.is_null() {
            return None;
        }
        // SAFETY: Standard Fontconfig + Xft fallback matching sequence.
        unsafe {
            let cs = fc::FcCharSetCreate();
            if cs.is_null() {
                return None;
            }
            fc::FcCharSetAddChar(cs, cp as FcChar32);
            let pat = fc::FcPatternDuplicate(base_pat);
            if pat.is_null() {
                fc::FcCharSetDestroy(cs);
                return None;
            }
            fc::FcPatternAddCharSet(pat, fc::FC_CHARSET.as_ptr(), cs);
            fc::FcPatternAddBool(pat, fc::FC_SCALABLE.as_ptr(), fc::FC_TRUE);
            fc::FcConfigSubstitute(ptr::null_mut(), pat, fc::FC_MATCH_PATTERN);
            fc::FcDefaultSubstitute(pat);

            let mut res: FcResult = std::mem::zeroed();
            let matched = xft::XftFontMatch(self.dpy, self.screen, pat, &mut res);
            fc::FcCharSetDestroy(cs);
            fc::FcPatternDestroy(pat);
            if matched.is_null() {
                return None;
            }
            let xf = xft::XftFontOpenPattern(self.dpy, matched);
            if xf.is_null() {
                fc::FcPatternDestroy(matched);
                return None;
            }
            if xft::XftCharExists(self.dpy, xf, cp as FcChar32) == 0 {
                xft::XftFontClose(self.dpy, xf);
                return None;
            }
            let asc = (*xf).ascent;
            let desc = (*xf).descent;
            Some(Fnt {
                xfont: xf,
                pattern: ptr::null_mut(),
                h: (asc + desc).max(1),
                ascent: asc,
            })
        }
    }

    #[inline]
    fn nomatch_hash(cp: u32) -> (usize, usize) {
        let h0 = ((cp >> 16) ^ cp).wrapping_mul(0x21F0AAAD);
        let h1 = ((h0 >> 15) ^ h0).wrapping_mul(0xD35A2D97);
        let idx0 = (((h1 >> 15) ^ h1) % 128) as usize;
        let idx1 = ((h1 >> 17) % 128) as usize;
        (idx0, idx1)
    }

    /// Measure or render UTF-8 (or raw potentially-invalid byte) text with dynamic Fontconfig
    /// fallback and ellipsis truncation on overflow.
    #[allow(clippy::too_many_arguments)]
    pub fn text_bytes(
        &mut self,
        scm: Option<&ColorScheme>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        bytes: &[u8],
        invert: bool,
        clamp_w: Option<u32>,
    ) -> i32 {
        let render = x != 0 || y != 0 || w != 0 || h != 0;
        if self.fonts.is_empty() {
            return 0;
        }
        if render && (scm.is_none() || w == 0) {
            return 0;
        }

        let mut cur_x = x;
        let mut rem_w = if render {
            w
        } else {
            clamp_w.unwrap_or(u32::MAX)
        };
        let mut xft_draw: *mut XftDraw = ptr::null_mut();

        if render {
            let Some(s) = scm else {
                return 0;
            };
            // SAFETY: `self.dpy`, `self.drawable`, `self.gc` are valid.
            unsafe {
                xlib::XSetForeground(
                    self.dpy,
                    self.gc,
                    if invert { s.fg_pixel } else { s.bg_pixel } as c_ulong,
                );
                xlib::XFillRectangle(self.dpy, self.drawable, self.gc, x, y, w, h);
            }
            if w < lpad {
                return x + w as i32;
            }
            // SAFETY: Creates XftDraw for our offscreen pixmap, destroyed before return.
            xft_draw = unsafe {
                let vis = xlib::XDefaultVisual(self.dpy, self.screen);
                let cmap = xlib::XDefaultColormap(self.dpy, self.screen);
                xft::XftDrawCreate(self.dpy, self.drawable, vis, cmap)
            };
            cur_x += lpad as i32;
            rem_w -= lpad;
        }

        if render {
            if self.ellipsis_width.is_none() {
                let w0 = self.text_bytes(None, 0, 0, 0, 0, 0, b"...", false, None);
                self.ellipsis_width = Some(w0.max(0) as u32);
            }
            if self.invalid_width.is_none() {
                let w0 = self.text_bytes(None, 0, 0, 0, 0, 0, "\u{FFFD}".as_bytes(), false, None);
                self.invalid_width = Some(w0.max(0) as u32);
            }
        }

        let ellipsis_w = self.ellipsis_width.unwrap_or(0);
        let mut invalid_w_opt = self.invalid_width;
        let mut pos = 0usize;
        let mut used_font_idx = 0usize;
        let mut overflow = false;
        let mut ellipsis_x = 0i32;
        let mut ellipsis_rem_w = 0u32;
        let mut charexists = false;

        while pos < bytes.len() && !overflow {
            let start_pos = pos;
            let mut ew = 0u32;
            let mut utf8_str_len = 0usize;
            let mut ellipsis_len = 0usize;
            let mut utf8_err = false;
            let mut err_width = 0u32;
            let mut next_font_idx: Option<usize> = None;

            while pos < bytes.len() {
                let (cp, char_len, is_err) = utf8_decode(bytes, pos);
                if is_err {
                    let iw = match invalid_w_opt {
                        Some(v) => v,
                        None => {
                            let w0 = self.text_bytes(
                                None,
                                0,
                                0,
                                0,
                                0,
                                0,
                                "\u{FFFD}".as_bytes(),
                                false,
                                None,
                            );
                            let v = w0.max(0) as u32;
                            self.invalid_width = Some(v);
                            invalid_w_opt = Some(v);
                            v
                        }
                    };
                    if ew.saturating_add(ellipsis_w) <= rem_w {
                        ellipsis_x = cur_x + ew as i32;
                        ellipsis_rem_w = rem_w - ew;
                        ellipsis_len = utf8_str_len;
                    }
                    if ew.saturating_add(iw) > rem_w {
                        overflow = true;
                        if !render {
                            cur_x = cur_x.saturating_add(iw as i32);
                        } else {
                            utf8_str_len = ellipsis_len;
                        }
                    } else {
                        utf8_err = true;
                        err_width = iw;
                        pos += char_len;
                    }
                    break;
                }

                let mut found_idx: Option<usize> = None;
                let mut tmp_w = 0u32;
                for (idx, cf) in self.fonts.iter().enumerate() {
                    let ex = if charexists {
                        true
                    } else {
                        self.char_exists(cf, cp)
                    };
                    if ex {
                        charexists = true;
                        tmp_w = self.font_get_exts_width(cf, &bytes[pos..pos + char_len]);
                        found_idx = Some(idx);
                        break;
                    }
                }

                if charexists {
                    if ew.saturating_add(ellipsis_w) <= rem_w {
                        ellipsis_x = cur_x + ew as i32;
                        ellipsis_rem_w = rem_w - ew;
                        ellipsis_len = utf8_str_len;
                    }
                    if ew.saturating_add(tmp_w) > rem_w {
                        overflow = true;
                        if !render {
                            cur_x = cur_x.saturating_add(tmp_w as i32);
                        } else {
                            utf8_str_len = ellipsis_len;
                        }
                    } else if found_idx == Some(used_font_idx) {
                        pos += char_len;
                        utf8_str_len += char_len;
                        ew = ew.saturating_add(tmp_w);
                    } else {
                        next_font_idx = found_idx;
                    }
                }

                if overflow || !charexists || next_font_idx.is_some() {
                    break;
                } else {
                    charexists = false;
                }
            }

            if utf8_str_len > 0 {
                if render
                    && !xft_draw.is_null()
                    && let (Some(s), Some(uf)) = (scm, self.fonts.get(used_font_idx))
                {
                    let ty = y + (h as i32 - uf.h) / 2 + uf.ascent;
                    let clr = if invert { &s.bg } else { &s.fg };
                    // SAFETY: All pointers and slice bounds are valid.
                    unsafe {
                        xft::XftDrawStringUtf8(
                            xft_draw,
                            clr,
                            uf.xfont,
                            cur_x,
                            ty,
                            bytes[start_pos..start_pos + utf8_str_len].as_ptr(),
                            utf8_str_len as c_int,
                        );
                    }
                }
                cur_x = cur_x.saturating_add(ew as i32);
                rem_w = rem_w.saturating_sub(ew);
            }

            if utf8_err && !overflow {
                if render && rem_w > 0 {
                    let _ = self.text_bytes(
                        scm,
                        cur_x,
                        y,
                        rem_w,
                        h,
                        0,
                        "\u{FFFD}".as_bytes(),
                        invert,
                        None,
                    );
                }
                cur_x = cur_x.saturating_add(err_width as i32);
                rem_w = rem_w.saturating_sub(err_width);
            }

            if render && overflow && ellipsis_rem_w > 0 {
                let _ = self.text_bytes(
                    scm,
                    ellipsis_x,
                    y,
                    ellipsis_rem_w,
                    h,
                    0,
                    b"...",
                    invert,
                    None,
                );
            }

            if pos >= bytes.len() || overflow {
                break;
            } else if utf8_err {
                charexists = false;
            } else if let Some(ni) = next_font_idx {
                charexists = false;
                used_font_idx = ni;
            } else {
                let (cp, _, _) = utf8_decode(bytes, pos);
                let (h0, h1) = Self::nomatch_hash(cp);
                if self.nomatches[h0] == cp || self.nomatches[h1] == cp {
                    charexists = true;
                    used_font_idx = 0;
                } else {
                    let base_pat = self.fonts.first().map_or(ptr::null_mut(), |f| f.pattern);
                    if let Some(fb_font) = self.match_fallback_font(base_pat, cp) {
                        let new_idx = self.fonts.len();
                        self.fonts.push(fb_font);
                        used_font_idx = new_idx;
                        charexists = false;
                    } else {
                        let slot = if self.nomatches[h0] != 0 { h1 } else { h0 };
                        self.nomatches[slot] = cp;
                        charexists = true;
                        used_font_idx = 0;
                    }
                }
            }
        }

        if !xft_draw.is_null() {
            // SAFETY: `xft_draw` was created above.
            unsafe {
                xft::XftDrawDestroy(xft_draw);
            }
        }

        cur_x + if render { rem_w as i32 } else { 0 }
    }

    /// Measure or render a `&str` slice.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        scm: Option<&ColorScheme>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        s: &str,
        invert: bool,
    ) -> i32 {
        self.text_bytes(scm, x, y, w, h, lpad, s.as_bytes(), invert, None)
    }

    /// Measure the full pixel width of `s`.
    pub fn fontset_get_width(&mut self, s: &str) -> u32 {
        self.fontset_get_width_bytes(s.as_bytes())
    }

    /// Measure the full pixel width of raw UTF-8 (or invalid) bytes.
    pub fn fontset_get_width_bytes(&mut self, bytes: &[u8]) -> u32 {
        if self.fonts.is_empty() || bytes.is_empty() {
            return 0;
        }
        self.text_bytes(None, 0, 0, 0, 0, 0, bytes, false, None)
            .max(0) as u32
    }

    /// Measure pixel width of `s`, stopping once width exceeds `n`.
    pub fn fontset_get_width_clamp(&mut self, s: &str, n: u32) -> u32 {
        self.fontset_get_width_clamp_bytes(s.as_bytes(), n)
    }

    /// Measure pixel width of raw bytes, stopping once width exceeds `n`.
    pub fn fontset_get_width_clamp_bytes(&mut self, bytes: &[u8], n: u32) -> u32 {
        if self.fonts.is_empty() || bytes.is_empty() || n == 0 {
            return 0;
        }
        let w = self
            .text_bytes(None, 0, 0, 0, 0, 0, bytes, false, Some(n))
            .max(0) as u32;
        w.min(n)
    }

    /// Blit rectangle `(x, y, w, h)` from the off-screen pixmap onto `win`.
    pub fn map(&self, win: Window, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        // SAFETY: `self.dpy`, `self.drawable`, `self.gc` are valid.
        unsafe {
            xlib::XCopyArea(
                self.dpy,
                self.drawable,
                win as xlib::Drawable,
                self.gc,
                x,
                y,
                w as c_uint,
                h as c_uint,
                x,
                y,
            );
            xlib::XSync(self.dpy, xlib::False);
        }
    }

    /// Fill a systray window background using the drawing context's GC.
    pub fn fill_window_bg(&self, win: Window, w: u32, h: u32, pixel: Pixel) {
        // SAFETY: `self.dpy` and `self.gc` are valid.
        unsafe {
            xlib::XSetForeground(self.dpy, self.gc, pixel as c_ulong);
            xlib::XFillRectangle(self.dpy, win as xlib::Drawable, self.gc, 0, 0, w, h);
        }
    }

    /// Consume and release all X11/Xft resources owned by this drawing context.
    /// Called automatically by [`Drop`].
    fn cleanup(&mut self) {
        self.free_fonts();
        // SAFETY: Free pixmap and GC once.
        unsafe {
            if self.drawable != 0 {
                xlib::XFreePixmap(self.dpy, self.drawable);
                self.drawable = 0;
            }
            if !self.gc.is_null() {
                xlib::XFreeGC(self.dpy, self.gc);
                self.gc = ptr::null_mut();
            }
        }
    }
}

impl Drop for Drw {
    fn drop(&mut self) {
        self.cleanup();
    }
}

// Keep c_void import referenced cleanly if needed across platforms.
const _: *const c_void = ptr::null();
