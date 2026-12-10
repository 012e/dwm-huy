use crate::additional_bindings::fontconfig::{FcFalse, FcTrue, FC_CHARSET, FC_COLOR, FC_SCALABLE};
use fontconfig::fontconfig::{
    FcCharSetAddChar, FcCharSetCreate, FcCharSetDestroy, FcConfigSubstitute, FcMatchPattern,
    FcPatternAddBool, FcPatternAddCharSet, FcPatternDestroy, FcPatternDuplicate,
};
use itertools::Itertools;
use libc::{c_int, c_uchar, c_uint, c_void, free};
use std::{mem::MaybeUninit, ptr};
use unicode_segmentation::UnicodeSegmentation;
use x11::xft::{
    FcPattern, XftCharExists, XftColor, XftDraw, XftDrawCreate, XftDrawDestroy, XftDrawStringUtf8,
    XftFontMatch, XftTextExtentsUtf8,
};
use x11::xlib::{
    AnyKey, AnyModifier, Display, Drawable, False, Window, XCloseDisplay, XCopyArea,
    XDefaultColormap, XDefaultVisual, XDrawRectangle, XFillRectangle, XFreeGC, XFreePixmap,
    XSetForeground, XSync, XUngrabKey, XWindowAttributes, GC,
};
use x11::xrender::XGlyphInfo;

use crate::config::*;
use crate::fnt::*;
use crate::frecency::FrecencyDb;
use crate::globals::*;
use crate::item::{Direction::*, Items};
use crate::matcher::FuzzyMatcher;
use crate::numbat_calc::NumbatEvaluator;
use crate::result::*;

#[derive(PartialEq, Debug)]
pub enum TextOption<'a> {
    Prompt,
    Input,
    Other(&'a String),
}
use TextOption::*;

#[derive(Debug)]
pub struct Drw {
    pub wa: XWindowAttributes,
    pub dpy: *mut Display,
    pub screen: c_int,
    pub root: Window,
    pub drawable: Drawable,
    pub gc: GC,
    pub scheme: [*mut XftColor; 2],
    pub fonts: Vec<Fnt>,
    pub pseudo_globals: PseudoGlobals,
    pub w: c_int,
    pub h: c_int,
    pub config: Config,
    pub input: String,
    pub items: Option<Items>,
    pub matcher: FuzzyMatcher,
    pub frecency: FrecencyDb,
    pub numbat: NumbatEvaluator,
}

impl Drw {
    #[inline]
    pub fn hpad(&self) -> u32 {
        if self.config.lines > 0 {
            5
        } else {
            (self.pseudo_globals.lrpad / 2).max(0) as u32
        }
    }

    pub fn fontset_getwidth(&mut self, text: TextOption) -> CompResult<c_int> {
        if self.fonts.len() == 0 {
            Ok(0)
        } else {
            self.text(0, 0, 0, 0, 0, text, false).map(|o| o.0)
        }
    }

    pub fn text(
        &mut self,
        mut x: c_int,
        y: c_int,
        mut w: c_uint,
        h: c_uint,
        lpad: c_uint,
        text_opt: TextOption,
        invert: bool,
    ) -> CompResult<(c_int, Option<i32>)> {
        let mut text: String = {
            match text_opt {
                Prompt => self.config.prompt.clone(),
                Input => self.format_input()?,
                Other(string) => string.to_string(),
            }
        };
        unsafe {
            let render = x > 0 || y > 0 || w > 0 || h > 0;

            if text.len() == 0 || self.fonts.len() == 0 {
                return Ok((0, None));
            }

            let mut d: *mut XftDraw = ptr::null_mut();

            if !render {
                w = !0; // maximize w so that underflow never occurs
            } else {
                XSetForeground(
                    self.dpy,
                    self.gc,
                    (*self.scheme[if invert { ColFg } else { ColBg } as usize]).pixel,
                );
                XFillRectangle(self.dpy, self.drawable, self.gc, x, y, w as u32, h);
                d = XftDrawCreate(
                    self.dpy,
                    self.drawable,
                    XDefaultVisual(self.dpy, self.screen),
                    XDefaultColormap(self.dpy, self.screen),
                );
                x += lpad as c_int;
                w = w.saturating_sub(lpad);
            }

            let mut slice_start = 0;
            let mut slice_end = 0;
            let mut cur_font: Option<usize> = None;
            let mut spool = Spool::new();

            text.push_str("."); // this will be removed later; turned into elipses

            for cur_char in text.chars() {
                // String is already utf8 so we don't need to do extra conversions
                // As such, this logic is changed from the source dmenu quite a bit

                let mut found_font = self
                    .fonts
                    .iter()
                    .position(|font| XftCharExists(self.dpy, font.xfont, cur_char as u32) == 1);
                if cur_font.is_some() && cur_font == found_font {
                    // append to list to be printed
                    slice_end += cur_char.len_utf8();
                }
                if cur_font.is_none() || cur_font != found_font {
                    if found_font.is_none() {
                        // char is not found in any fonts
                        // In this case, pretend it's in the first font, as it must be drawn

                        let fccharset = FcCharSetCreate();
                        FcCharSetAddChar(fccharset, cur_char as u32);
                        if self.fonts[0].pattern_pointer == ptr::null_mut() {
                            /* Refer to the comment in xfont_create for more information. */
                            return Die::stderr(
                                "fonts must be loaded from font strings".to_owned(),
                            );
                        }

                        let fcpattern =
                            FcPatternDuplicate(self.fonts[0].pattern_pointer as *const c_void);
                        FcPatternAddCharSet(fcpattern as *mut c_void, FC_CHARSET, fccharset);
                        FcPatternAddBool(fcpattern as *mut c_void, FC_SCALABLE, FcTrue);
                        FcPatternAddBool(fcpattern as *mut c_void, FC_COLOR, FcFalse);

                        FcConfigSubstitute(
                            ptr::null_mut(),
                            fcpattern as *mut c_void,
                            FcMatchPattern,
                        );
                        let mut result: x11::xft::FcResult = x11::xft::FcResult::NoId; // XftFontMatch isn't null safe so we need some memory (result is actually discarded)
                        let font_match = XftFontMatch(
                            self.dpy,
                            self.screen,
                            fcpattern as *const FcPattern,
                            &mut result,
                        );

                        FcCharSetDestroy(fccharset);
                        FcPatternDestroy(fcpattern);

                        if font_match != ptr::null_mut() {
                            let mut usedfont = Fnt::new(self, None, font_match)?;

                            if XftCharExists(self.dpy, usedfont.xfont, cur_char as u32) != 0 {
                                found_font = Some(self.fonts.len());
                                self.fonts.push(usedfont);
                            } else {
                                usedfont.free(self.dpy);
                                found_font = Some(0);
                            }
                        }
                    }
                    // Need to switch fonts
                    // First, take care of the stuff pending print
                    if cur_font.is_some() {
                        spool.push((
                            String::from_utf8_unchecked(
                                text.as_bytes()[slice_start..slice_end].to_vec(),
                            ),
                            cur_font,
                        ));
                    }
                    // Then, set up next thing to print
                    cur_font = found_font;
                    slice_start = slice_end;
                    slice_end += cur_char.len_utf8();
                }
            }
            // take care of the remaining slice, if it exists
            spool.push((
                String::from_utf8_unchecked(text.as_bytes()[slice_start..slice_end].to_vec()),
                cur_font,
            ));

            let padded_width = w.saturating_sub(self.hpad());
            spool.elipsate(&self, padded_width);
            while render && spool.width(&self) > padded_width {
                spool.elipse_pop();
            }

            let elip_width = spool.elip_width(&self);
            for (slice, font) in spool.into_iter() {
                // Do early truncation (...)
                self.render(&mut x, &y, &mut w, &h, slice, &font, d, render, invert);
            }

            if d != ptr::null_mut() {
                XftDrawDestroy(d);
            }

            Ok((x + if render { w } else { 0 } as i32, elip_width))
        }
    }

    fn render(
        &self,
        x: &mut i32,
        y: &i32,
        w: &mut u32,
        h: &u32,
        text: String,
        cur_font: &Option<usize>,
        d: *mut XftDraw,
        render: bool,
        invert: bool,
    ) {
        if text.len() == 0 {
            return;
        }
        unsafe {
            let usedfont = cur_font.map(|i| &self.fonts[i]).unwrap();
            let font_ref = usedfont;
            let (substr_width, _) =
                self.font_getexts(font_ref, text.as_ptr() as *mut c_uchar, text.len() as c_int);
            if render {
                let ty = *y + (*h as i32 - usedfont.height as i32) / 2 + (*usedfont.xfont).ascent;
                XftDrawStringUtf8(
                    d,
                    self.scheme[if invert { ColBg } else { ColFg } as usize],
                    self.fonts[cur_font.unwrap()].xfont,
                    *x,
                    ty,
                    text.as_ptr() as *mut c_uchar,
                    text.len() as c_int,
                );
            }
            *x += substr_width as i32;
            *w = w.saturating_sub(substr_width);
        }
    }

    pub fn font_getexts(
        &self,
        font: &Fnt,
        subtext: *const c_uchar,
        len: c_int,
    ) -> (c_uint, c_uint) {
        unsafe {
            //                                                                (width,  height)
            let mut ext = MaybeUninit::<XGlyphInfo>::uninit();
            XftTextExtentsUtf8(self.dpy, font.xfont, subtext, len, ext.as_mut_ptr());
            (ext.assume_init().xOff as c_uint, font.height) // (width, height)
        }
    }

    pub fn draw(&mut self) -> CompResult<()> {
        // drawmenu
        let vertical = self.config.lines > 0;
        let input_h = if vertical {
            self.pseudo_globals.input_h
        } else {
            self.pseudo_globals.bh
        };
        let lpad = self.hpad();
        let prompt_gap = if vertical {
            let font_h = self
                .fonts
                .iter()
                .map(|f| f.height)
                .max()
                .unwrap_or(16);
            ((font_h as f32 * 0.3).round() as u32).max(lpad)
        } else {
            lpad
        };

        self.pseudo_globals.promptw = if self.config.prompt.len() != 0 {
            if vertical {
                self.fontset_getwidth(Prompt)? + (lpad + prompt_gap) as c_int
            } else {
                self.textw(Prompt)?
            }
        } else {
            0
        };

        self.setscheme(SchemeNorm);
        self.rect(0, 0, self.w as u32, self.h as u32, true, true); // clear menu

        let mut x = 0;

        if self.config.prompt.len() > 0 {
            // draw prompt: normal colors in vertical/rofi mode, highlighted in classic horizontal mode
            self.setscheme(if vertical { SchemeNorm } else { SchemeSel });
            x = self
                .text(
                    x,
                    0,
                    self.pseudo_globals.promptw as c_uint,
                    input_h,
                    lpad,
                    Prompt,
                    false,
                )?
                .0;
        }

        if vertical && self.config.separator_height > 0 {
            self.setscheme(SchemeBorder);
            self.rect(
                0,
                input_h as c_int,
                self.w as u32,
                self.config.separator_height,
                true,
                false,
            );
        }

        let matches = Items::draw(
            self,
            if vertical {
                Vertical
            } else {
                Horizontal
            },
        )?;

        /* draw input field */
        let w =
            if vertical || self.items.as_mut().unwrap().match_len() == 0 || !matches {
                (self.w - x).max(0)
            } else {
                if self.config.render_overrun {
                    self.textw(Input)?.min((self.w - x).max(0))
                } else {
                    self.pseudo_globals.inputw
                }
            };
        let input_lpad = if vertical && self.config.prompt.len() > 0 {
            0
        } else {
            lpad
        };
        self.setscheme(SchemeNorm);
        let truncated = self
            .text(
                x,
                0,
                w as c_uint,
                input_h,
                input_lpad,
                Input,
                false,
            )?
            .1
            .map(|u| u + input_lpad as i32);
        let inputw = self.textw(Input)?;
        let otherw = self.textw(Other(
            &self
                .input
                .graphemes(true)
                .skip(self.pseudo_globals.cursor)
                .join(""),
        ))?;

        let curpos: c_int = inputw - otherw + input_lpad as c_int - if input_lpad > 0 { 1 } else { 0 };

        if curpos < truncated.unwrap_or(w - lpad as c_int) {
            self.setscheme(SchemeNorm);
            let tallest_font = self.fonts.iter().map(|f| f.height).max().unwrap();
            self.rect(
                x + curpos,
                (input_h.saturating_sub(tallest_font)) as i32 / 2 + 2,
                2,
                tallest_font.saturating_sub(4).max(1),
                true,
                false,
            );
        }

        self.map(self.pseudo_globals.win, 0, 0, self.w, self.h);
        Ok(())
    }

    pub fn map(&self, win: Window, x: c_int, y: c_int, w: c_int, h: c_int) {
        unsafe {
            XCopyArea(
                self.dpy,
                self.drawable,
                win,
                self.gc,
                x,
                y,
                w as u32,
                h as u32,
                x,
                y,
            );
            XSync(self.dpy, False);
        }
    }

    pub fn textw(&mut self, text: TextOption) -> CompResult<c_int> {
        self.fontset_getwidth(text)
            .map(|computed_width| computed_width + self.pseudo_globals.lrpad)
    }

    pub fn setscheme(&mut self, scm: Schemes) {
        self.scheme = self.pseudo_globals.schemeset[scm as usize];
    }

    fn rect(&self, x: c_int, y: c_int, w: c_uint, h: c_uint, filled: bool, invert: bool) {
        unsafe {
            XSetForeground(
                self.dpy,
                self.gc,
                (*self.scheme[if invert { ColBg } else { ColFg } as usize]).pixel,
            );
            if filled {
                XFillRectangle(self.dpy, self.drawable, self.gc, x, y, w, h);
            } else {
                XDrawRectangle(self.dpy, self.drawable, self.gc, x, y, w - 1, h - 1);
            }
        }
    }
}

impl Drop for Drw {
    fn drop(&mut self) {
        unsafe {
            for font in &mut self.fonts {
                font.free(self.dpy);
            }
            XUngrabKey(self.dpy, AnyKey, AnyModifier, self.root);
            for i in 0..SchemeLast as usize {
                free(self.pseudo_globals.schemeset[i][0] as *mut c_void);
                free(self.pseudo_globals.schemeset[i][1] as *mut c_void);
            }
            XFreePixmap(self.dpy, self.drawable);
            XFreeGC(self.dpy, self.gc);
            XSync(self.dpy, False);
            XCloseDisplay(self.dpy);
        }
    }
}

// Utility struct; contains chars and fonts
struct Spool {
    data: Vec<(String, Option<usize>)>,
    elipsed: bool,
}

impl Spool {
    pub fn new() -> Self {
        Self {
            data: Vec::new(),
            elipsed: false,
        }
    }
    pub fn width(&self, drw: &Drw) -> u32 {
        self.data
            .iter()
            .map(|(slice, font)| {
                drw.font_getexts(
                    &drw.fonts[font.unwrap()],
                    slice.as_ptr() as *mut c_uchar,
                    slice.len() as c_int,
                )
                .0
            })
            .fold(0, |sum, i| sum + i)
    }
    pub fn elipsate(&mut self, drw: &Drw, w: u32) {
        let elipse = self.pop();
        if self.width(drw) > w {
            self.elipsed = true;
            self.push(elipse.clone());
            self.push(elipse.clone());
            self.push(elipse);
        }
    }
    fn pop(&mut self) -> (String, Option<usize>) {
        let len = self.data.len();
        if self.data[len - 1].0.len() == 1 {
            self.data.pop().unwrap()
        } else {
            (
                self.data[len - 1].0.pop().unwrap().to_string(),
                self.data[len - 1].1,
            )
        }
    }
    pub fn elipse_pop(&mut self) {
        let len = self.data.len();
        if len == 0 {
            return;
        } else if len <= 3 {
            self.data.pop();
        } else {
            if self.data[len - 4].0.len() <= 1 {
                self.data.remove(len - 4);
            } else {
                self.data[len - 4].0.pop();
            }
        }
    }
    pub fn push(&mut self, arg: (String, Option<usize>)) {
        self.data.push(arg);
    }
    pub fn into_iter(self) -> std::vec::IntoIter<(String, Option<usize>)> {
        self.data.into_iter()
    }
    pub fn elip_width(&self, drw: &Drw) -> Option<i32> {
        if !self.elipsed {
            None
        } else {
            Some(if self.data.len() <= 3 {
                self.width(drw)
            } else {
                self.data
                    .iter()
                    .rev()
                    .skip(3)
                    .map(|(slice, font)| {
                        drw.font_getexts(
                            &drw.fonts[font.unwrap()],
                            slice.as_ptr() as *mut c_uchar,
                            slice.len() as c_int,
                        )
                        .0
                    })
                    .fold(0, |sum, i| sum + i)
            } as i32)
        }
    }
}
