//! Pure-Rust BGRA software compositor with `dwm`-matched TrueType HUD font rendering (`x11-overlay`).

use std::sync::Arc;

use x11_overlay::draw::{blend_rect_clipped, stroke_rect_alpha_clipped};
use x11_overlay::font::{OverlayFont, TextStyle, draw_text, measure_text};
use x11_overlay::geom::Rect;
use x11_overlay::theme::Theme;

use crate::layout::{OcrDocument, Selection};

/// Overlay rendering state for a single frame.
pub struct RenderParams<'a> {
    pub doc: &'a OcrDocument,
    pub selection: &'a Selection,
    pub hover_word: Option<usize>,
    pub show_all_boxes: bool,
    pub status_text: &'a str,
}

/// Composited BGRA framebuffer keeping a shared immutable reference (`Arc<Vec<u8>>`) to the
/// captured screen so any dirty rectangle can be restored and re-composited in microseconds
/// without duplicating the 8–33MB screenshot buffer.
pub struct OverlayCanvas {
    pub width: usize,
    pub height: usize,
    /// Original frozen screen capture (`[B, G, R, 0xFF]`), shared with OCR workers.
    pub base_bgra: Arc<Vec<u8>>,
    /// Working buffer sent to X11.
    pub out_bgra: Vec<u8>,
    /// Active monitor geometry for centering the HUD pill on multi-monitor setups.
    pub monitor_rect: Rect,
    /// TrueType font matching `dwm_theme::FONTS[0]`.
    pub font: Option<OverlayFont>,
    /// Overlay color palette loaded from `dwm_theme`.
    pub theme: Theme,
}

impl OverlayCanvas {
    pub fn new(
        width: usize,
        height: usize,
        base_bgra: Arc<Vec<u8>>,
        monitor_rect: Rect,
        font: Option<OverlayFont>,
        theme: Theme,
    ) -> Self {
        let out_bgra = base_bgra.as_ref().clone();
        Self {
            width,
            height,
            base_bgra,
            out_bgra,
            monitor_rect,
            font,
            theme,
        }
    }

    /// Compute the bounding rectangle of the top-center HUD pill inside `self.monitor_rect`.
    pub fn hud_rect(&mut self, status_text: &str) -> Rect {
        if status_text.is_empty() {
            return Rect::default();
        }
        let pad_x = 14;
        let pad_y = 6;
        let text_w = measure_text(self.font.as_mut(), status_text, 2);
        let text_h = self.font.as_ref().map_or(14, |f| f.height);
        let mon = self.monitor_rect;
        let max_w = (mon.w - 16).max(40);
        let w = (text_w + pad_x * 2).min(max_w).max(40);
        let h = text_h + pad_y * 2;
        let x = mon.x + (mon.w - w) / 2;
        let y = mon.y + 12;
        Rect::new(x, y, w, h)
    }

    /// Re-composite only `dirty` onto `out_bgra` from `base_bgra` + overlay elements.
    pub fn composite_region(&mut self, dirty: Rect, params: &RenderParams<'_>) -> Rect {
        let w = self.width as i32;
        let h = self.height as i32;
        let dirty = dirty.clamp(w, h);
        if dirty.is_empty() {
            return dirty;
        }

        // 1. Restore base pixels inside `dirty` with a subtle 8% dim so the frozen
        //    overlay feels active while keeping every pixel crisp and legible.
        let x0 = dirty.x as usize;
        let y0 = dirty.y as usize;
        let x1 = dirty.right() as usize;
        let y1 = dirty.bottom() as usize;

        for row in y0..y1 {
            let base_row = row * self.width * 4;
            for col in x0..x1 {
                let idx = base_row + col * 4;
                self.out_bgra[idx] = ((self.base_bgra[idx] as u16 * 235) >> 8) as u8;
                self.out_bgra[idx + 1] = ((self.base_bgra[idx + 1] as u16 * 235) >> 8) as u8;
                self.out_bgra[idx + 2] = ((self.base_bgra[idx + 2] as u16 * 235) >> 8) as u8;
                self.out_bgra[idx + 3] = 0xFF;
            }
        }

        let t = self.theme;

        // 2. Thin top/bottom screen edge accent (2px) using dwm's focused border color.
        blend_rect_clipped(
            &mut self.out_bgra,
            w,
            h,
            Rect::new(0, 0, w, 2),
            dirty,
            t.border,
            200,
        );
        blend_rect_clipped(
            &mut self.out_bgra,
            w,
            h,
            Rect::new(0, h - 2, w, 2),
            dirty,
            t.border,
            200,
        );

        // 3. Faint detected-word outlines or subtle underlines so user sees Live Text regions.
        if params.show_all_boxes {
            for word in &params.doc.words {
                if word.rect.intersects(dirty) {
                    blend_rect_clipped(
                        &mut self.out_bgra,
                        w,
                        h,
                        word.rect,
                        dirty,
                        t.hint_accent,
                        36,
                    );
                    stroke_rect_alpha_clipped(
                        &mut self.out_bgra,
                        w,
                        h,
                        word.rect,
                        1,
                        t.hint_accent,
                        150,
                        dirty,
                    );
                }
            }
        } else {
            for line in &params.doc.lines {
                let underline = Rect::new(line.rect.x, line.rect.bottom(), line.rect.w, 1);
                if underline.intersects(dirty) {
                    blend_rect_clipped(
                        &mut self.out_bgra,
                        w,
                        h,
                        underline,
                        dirty,
                        t.hint_accent,
                        90,
                    );
                }
            }
        }

        // 4. Hover word subtle glow.
        if let Some(hw) = params.hover_word
            && let Some(word) = params.doc.words.get(hw)
            && word.rect.intersects(dirty)
        {
            blend_rect_clipped(
                &mut self.out_bgra,
                w,
                h,
                word.rect.expand(1),
                dirty,
                t.hint_accent,
                50,
            );
        }

        // 5. Selected text highlights using dwm's SEL_COLORS accent.
        for r in params.doc.selected_rects(params.selection) {
            let hr = r.expand(1);
            if hr.intersects(dirty) {
                self.restore_full_brightness_clipped(hr, dirty);
                blend_rect_clipped(&mut self.out_bgra, w, h, hr, dirty, t.select_fill, 125);
            }
        }

        // 6. Marquee selection rectangle (if in Box mode).
        if let Selection::Box(rect) = *params.selection
            && rect.w >= 2
            && rect.h >= 2
            && rect.expand(2).intersects(dirty)
        {
            blend_rect_clipped(&mut self.out_bgra, w, h, rect, dirty, t.select_fill, 36);
            stroke_rect_alpha_clipped(&mut self.out_bgra, w, h, rect, 2, t.border, 230, dirty);
        }

        // 7. Top-center HUD pill on the active monitor using dwm's NORM_COLORS / SEL_COLORS.
        let hud = self.hud_rect(params.status_text);
        if !hud.is_empty() && hud.intersects(dirty) {
            blend_rect_clipped(&mut self.out_bgra, w, h, hud, dirty, t.bg, 238);
            stroke_rect_alpha_clipped(&mut self.out_bgra, w, h, hud, 1, t.border, 220, dirty);
            let clip = hud.intersect(dirty);
            draw_text(
                &mut self.out_bgra,
                w,
                h,
                self.font.as_mut(),
                params.status_text,
                TextStyle {
                    x: hud.x + 14,
                    y: hud.y + 6,
                    clip,
                    fg: t.sel_fg,
                    fallback_scale: 2,
                },
            );
        }

        dirty
    }

    fn restore_full_brightness_clipped(&mut self, rect: Rect, clip: Rect) {
        let r = rect
            .intersect(clip)
            .clamp(self.width as i32, self.height as i32);
        if r.is_empty() {
            return;
        }
        let x0 = r.x as usize;
        let x1 = r.right() as usize;
        for row in r.y as usize..r.bottom() as usize {
            let start = (row * self.width + x0) * 4;
            let end = (row * self.width + x1) * 4;
            self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
        }
    }
}
