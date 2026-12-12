//! Pure-Rust BGRA software compositor with `dwm`-matched TrueType HUD font rendering (`swash`).

use std::collections::HashMap;
use std::fs;
use std::process::{Command, Stdio};

use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::{Content, Image as GlyphImage};
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef};

use crate::layout::{OcrDocument, Selection};
use crate::ocr::Rect;

/// Default font spec read directly from `dwm`'s `src/config.rs`.
pub fn default_dwm_font() -> &'static str {
    dwm::config::FONTS
        .first()
        .copied()
        .unwrap_or("monospace:size=13.5")
}

/// Colors loaded directly from `dwm::config` (`NORM_COLORS` / `SEL_COLORS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub hud_bg: (u8, u8, u8),
    pub hud_fg: (u8, u8, u8),
    pub hud_border: (u8, u8, u8),
    pub select_fill: (u8, u8, u8),
    pub hint_accent: (u8, u8, u8),
}

pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.strip_prefix('#').unwrap_or(hex);
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Brighten a color toward white by `pct` percent (`0..=100`) so dark accents stay readable on dark UIs.
fn lighten(rgb: (u8, u8, u8), pct: u16) -> (u8, u8, u8) {
    let mix = |c: u8| -> u8 { ((c as u16 * (100 - pct) + 255 * pct) / 100) as u8 };
    (mix(rgb.0), mix(rgb.1), mix(rgb.2))
}

impl Theme {
    /// Build overlay colors directly from `dwm::config` (`NORM_COLORS` and `SEL_COLORS`).
    pub fn from_dwm_config() -> Self {
        let hud_bg = parse_hex_rgb(dwm::config::NORM_COLORS.1).unwrap_or((0x22, 0x22, 0x22));
        let hud_fg = parse_hex_rgb(dwm::config::SEL_COLORS.0).unwrap_or((0xEE, 0xEE, 0xEE));
        let sel_bg = parse_hex_rgb(dwm::config::SEL_COLORS.1).unwrap_or((0x00, 0x55, 0x77));
        let sel_border = parse_hex_rgb(dwm::config::SEL_COLORS.2).unwrap_or((0xFF, 0x14, 0x93));
        Self {
            hud_bg,
            hud_fg,
            hud_border: sel_border,
            select_fill: lighten(sel_bg, 25),
            hint_accent: lighten(sel_bg, 40),
        }
    }
}

/// Loaded TrueType/OpenType font face rasterized via `swash`, matching `dwm`'s `drw.rs`.
pub struct HudFont {
    data: Vec<u8>,
    offset: u32,
    key: CacheKey,
    charmap_proxy: CharmapProxy,
    metrics_proxy: MetricsProxy,
    scale_ctx: ScaleContext,
    px_size: f32,
    pub height: i32,
    pub ascent: i32,
    charmap_cache: HashMap<u32, (u16, f32)>,
    glyph_cache: HashMap<u16, Option<GlyphImage>>,
}

/// Parse `:size=N` (points at 96 DPI) or `:pixelsize=N` from a Fontconfig-style font spec,
/// matching `dwm`'s `src/x11/drw.rs`.
fn parse_px_size(spec: &str) -> f32 {
    let mut px_size = 13.5 * 96.0 / 72.0;
    for attr in spec.split(':').skip(1) {
        if let Some((k, v)) = attr.trim().split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("size") {
                if let Ok(pt) = v.parse::<f32>()
                    && pt.is_finite()
                    && pt > 0.0
                {
                    px_size = pt * 96.0 / 72.0;
                }
            } else if k.eq_ignore_ascii_case("pixelsize")
                && let Ok(px) = v.parse::<f32>()
                && px.is_finite()
                && px > 0.0
            {
                px_size = px;
            }
        }
    }
    px_size
}

fn fc_match_font(spec: &str) -> Option<(String, u32)> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\t%{index}\n", spec])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let line = line.trim();
    let (file, idx_str) = line.split_once('\t')?;
    let file = file.trim();
    if file.is_empty() {
        return None;
    }
    let idx = idx_str.trim().parse::<u32>().unwrap_or(0);
    Some((file.to_string(), idx))
}

impl HudFont {
    /// Resolve and load a Fontconfig-style font spec (e.g. `"Iosevka Nerd Font:size=13.5"`).
    /// Falls back to `"monospace:size=13.5"` if the requested face cannot be opened.
    pub fn load(spec: &str) -> Option<Self> {
        let px_size = parse_px_size(spec);
        let candidates = [spec, "monospace:size=13.5"];
        for cand in candidates {
            if let Some((path, index)) = fc_match_font(cand)
                && let Ok(data) = fs::read(&path)
                && let Some(font) = Self::from_bytes(data, index, px_size)
            {
                return Some(font);
            }
        }
        None
    }

    fn from_bytes(data: Vec<u8>, face_index: u32, px_size: f32) -> Option<Self> {
        let (offset, key, charmap_proxy, metrics_proxy, ascent, height) = {
            let data_ref = FontDataRef::new(&data)?;
            let font_ref = data_ref.get(face_index as usize)?;
            let offset = font_ref.offset;
            let key = font_ref.key;
            let charmap_proxy = CharmapProxy::from_font(&font_ref);
            let metrics_proxy = MetricsProxy::from_font(&font_ref);
            let metrics = metrics_proxy
                .materialize_metrics(&font_ref, &[])
                .scale(px_size);
            let ascent = metrics.ascent.ceil().max(1.0) as i32;
            let descent = metrics.descent.ceil().max(0.0) as i32;
            let height = (ascent + descent).max(1);
            (offset, key, charmap_proxy, metrics_proxy, ascent, height)
        };

        Some(Self {
            data,
            offset,
            key,
            charmap_proxy,
            metrics_proxy,
            scale_ctx: ScaleContext::new(),
            px_size,
            height,
            ascent,
            charmap_cache: HashMap::new(),
            glyph_cache: HashMap::new(),
        })
    }

    #[inline]
    fn font_ref(&self) -> FontRef<'_> {
        FontRef {
            data: &self.data,
            offset: self.offset,
            key: self.key,
        }
    }

    fn lookup_cp(&mut self, cp: u32) -> (u16, f32) {
        if let Some(&entry) = self.charmap_cache.get(&cp) {
            return entry;
        }
        let fr = self.font_ref();
        let gid = self.charmap_proxy.materialize(&fr).map(cp);
        let adv = self
            .metrics_proxy
            .materialize_glyph_metrics(&fr, &[])
            .scale(self.px_size)
            .advance_width(gid);
        let entry = (gid, adv);
        self.charmap_cache.insert(cp, entry);
        entry
    }

    fn render_glyph(&mut self, gid: u16) -> Option<&GlyphImage> {
        if !self.glyph_cache.contains_key(&gid) {
            let fr = FontRef {
                data: &self.data,
                offset: self.offset,
                key: self.key,
            };
            let mut scaler = self
                .scale_ctx
                .builder(fr)
                .size(self.px_size)
                .hint(true)
                .build();
            let renderer = Render::new(&[
                SwashSource::ColorOutline(0),
                SwashSource::ColorBitmap(StrikeWith::BestFit),
                SwashSource::Outline,
            ]);
            let rendered = renderer.render(&mut scaler, gid);
            self.glyph_cache.insert(gid, rendered);
        }
        self.glyph_cache.get(&gid).and_then(Option::as_ref)
    }

    /// Measure the pixel advance width of `text`.
    pub fn measure_width(&mut self, text: &str) -> i32 {
        let mut w = 0.0f32;
        for ch in text.chars() {
            let (_, adv) = self.lookup_cp(ch as u32);
            w += adv;
        }
        w.ceil() as i32
    }
}

/// Minimal 5x7 fallback bitmap font used only if no system TrueType font can be loaded.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '·' => [0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x00; 7],
    }
}

/// Overlay rendering state for a single frame.
pub struct RenderParams<'a> {
    pub doc: &'a OcrDocument,
    pub selection: &'a Selection,
    pub hover_word: Option<usize>,
    pub show_all_boxes: bool,
    pub status_text: &'a str,
}

/// Composited BGRA framebuffer keeping an immutable copy of the captured screen so any dirty
/// rectangle can be restored and re-composited in microseconds.
pub struct OverlayCanvas {
    pub width: usize,
    pub height: usize,
    /// Original frozen screen capture (`[B, G, R, 0xFF]`).
    pub base_bgra: Vec<u8>,
    /// Working buffer sent to X11.
    pub out_bgra: Vec<u8>,
    /// TrueType font matching `dwm::config::FONTS[0]`.
    pub font: Option<HudFont>,
    /// Overlay color palette loaded from `dwm::config`.
    pub theme: Theme,
}

impl OverlayCanvas {
    pub fn new(
        width: usize,
        height: usize,
        base_bgra: Vec<u8>,
        font: Option<HudFont>,
        theme: Theme,
    ) -> Self {
        let out_bgra = base_bgra.clone();
        Self {
            width,
            height,
            base_bgra,
            out_bgra,
            font,
            theme,
        }
    }

    /// Compute the bounding rectangle of the top-center HUD pill for `status_text`.
    pub fn hud_rect(&mut self, status_text: &str) -> Rect {
        if status_text.is_empty() {
            return Rect::default();
        }
        let pad_x = 14;
        let pad_y = 6;
        let (text_w, text_h) = if let Some(font) = self.font.as_mut() {
            (font.measure_width(status_text), font.height)
        } else {
            let scale = 2;
            ((status_text.chars().count() as i32) * 6 * scale, 7 * scale)
        };
        let w = (text_w + pad_x * 2).min(self.width as i32 - 16).max(40);
        let h = text_h + pad_y * 2;
        let x = ((self.width as i32) - w) / 2;
        let y = 12;
        Rect::new(x, y, w, h)
    }

    /// Re-composite only `dirty` onto `out_bgra` from `base_bgra` + overlay elements.
    pub fn composite_region(&mut self, dirty: Rect, params: &RenderParams<'_>) -> Rect {
        let dirty = dirty.clamp(self.width as i32, self.height as i32);
        if dirty.is_empty() {
            return dirty;
        }

        // 1. Restore base pixels inside `dirty` with a subtle 8% dim so the frozen
        //    overlay feels active while keeping every pixel crisp and legible.
        let x0 = dirty.x as usize;
        let y0 = dirty.y as usize;
        let x1 = dirty.x2() as usize;
        let y1 = dirty.y2() as usize;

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
        self.blend_rect_clipped(
            Rect::new(0, 0, self.width as i32, 2),
            dirty,
            (t.hud_border.0, t.hud_border.1, t.hud_border.2, 200),
        );
        self.blend_rect_clipped(
            Rect::new(0, self.height as i32 - 2, self.width as i32, 2),
            dirty,
            (t.hud_border.0, t.hud_border.1, t.hud_border.2, 200),
        );

        // 3. Faint detected-word outlines or subtle underlines so user sees Live Text regions.
        if params.show_all_boxes {
            for w in &params.doc.words {
                if w.rect.intersects(dirty) {
                    self.blend_rect_clipped(
                        w.rect,
                        dirty,
                        (t.hint_accent.0, t.hint_accent.1, t.hint_accent.2, 36),
                    );
                    self.stroke_rect_clipped(
                        w.rect,
                        dirty,
                        1,
                        (t.hint_accent.0, t.hint_accent.1, t.hint_accent.2, 150),
                    );
                }
            }
        } else {
            for line in &params.doc.lines {
                let underline = Rect::new(line.rect.x, line.rect.y2(), line.rect.w, 1);
                if underline.intersects(dirty) {
                    self.blend_rect_clipped(
                        underline,
                        dirty,
                        (t.hint_accent.0, t.hint_accent.1, t.hint_accent.2, 90),
                    );
                }
            }
        }

        // 4. Hover word subtle glow.
        if let Some(hw) = params.hover_word
            && let Some(w) = params.doc.words.get(hw)
            && w.rect.intersects(dirty)
        {
            self.blend_rect_clipped(
                w.rect.expand(1),
                dirty,
                (t.hint_accent.0, t.hint_accent.1, t.hint_accent.2, 50),
            );
        }

        // 5. Selected text highlights using dwm's SEL_COLORS accent.
        for r in params.doc.selected_rects(params.selection) {
            let hr = r.expand(1);
            if hr.intersects(dirty) {
                self.restore_full_brightness_clipped(hr, dirty);
                self.blend_rect_clipped(
                    hr,
                    dirty,
                    (t.select_fill.0, t.select_fill.1, t.select_fill.2, 125),
                );
            }
        }

        // 6. Marquee selection rectangle (if in Box mode).
        if let Selection::Box(rect) = *params.selection
            && rect.w >= 2
            && rect.h >= 2
            && rect.expand(2).intersects(dirty)
        {
            self.blend_rect_clipped(
                rect,
                dirty,
                (t.select_fill.0, t.select_fill.1, t.select_fill.2, 36),
            );
            self.stroke_rect_clipped(
                rect,
                dirty,
                2,
                (t.hud_border.0, t.hud_border.1, t.hud_border.2, 230),
            );
        }

        // 7. Top-center HUD pill using dwm's NORM_COLORS / SEL_COLORS directly.
        let hud = self.hud_rect(params.status_text);
        if !hud.is_empty() && hud.intersects(dirty) {
            self.blend_rect_clipped(hud, dirty, (t.hud_bg.0, t.hud_bg.1, t.hud_bg.2, 238));
            self.stroke_rect_clipped(
                hud,
                dirty,
                1,
                (t.hud_border.0, t.hud_border.1, t.hud_border.2, 220),
            );
            self.draw_hud_text_clipped(
                hud.x + 14,
                hud.y + 6,
                params.status_text,
                t.hud_fg,
                hud.clamp(self.width as i32, self.height as i32),
                dirty,
            );
        }

        dirty
    }

    fn restore_full_brightness_clipped(&mut self, rect: Rect, clip: Rect) {
        let x0 = rect.x.max(clip.x).max(0) as usize;
        let y0 = rect.y.max(clip.y).max(0) as usize;
        let x1 = rect.x2().min(clip.x2()).min(self.width as i32).max(0) as usize;
        let y1 = rect.y2().min(clip.y2()).min(self.height as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for row in y0..y1 {
            let start = (row * self.width + x0) * 4;
            let end = (row * self.width + x1) * 4;
            self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
        }
    }

    /// Alpha-blend an `(R, G, B, A)` color over `rect` clipped to `clip`.
    fn blend_rect_clipped(&mut self, rect: Rect, clip: Rect, rgba: (u8, u8, u8, u8)) {
        let x0 = rect.x.max(clip.x).max(0) as usize;
        let y0 = rect.y.max(clip.y).max(0) as usize;
        let x1 = rect.x2().min(clip.x2()).min(self.width as i32).max(0) as usize;
        let y1 = rect.y2().min(clip.y2()).min(self.height as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let (sr, sg, sb, sa) = (rgba.0 as u16, rgba.1 as u16, rgba.2 as u16, rgba.3 as u16);
        let inv = 255 - sa;
        for row in y0..y1 {
            let row_base = row * self.width * 4;
            for col in x0..x1 {
                let idx = row_base + col * 4;
                let db = self.out_bgra[idx] as u16;
                let dg = self.out_bgra[idx + 1] as u16;
                let dr = self.out_bgra[idx + 2] as u16;
                self.out_bgra[idx] = ((sb * sa + db * inv) / 255) as u8;
                self.out_bgra[idx + 1] = ((sg * sa + dg * inv) / 255) as u8;
                self.out_bgra[idx + 2] = ((sr * sa + dr * inv) / 255) as u8;
            }
        }
    }

    fn stroke_rect_clipped(
        &mut self,
        rect: Rect,
        clip: Rect,
        thickness: i32,
        rgba: (u8, u8, u8, u8),
    ) {
        if rect.is_empty() || thickness <= 0 {
            return;
        }
        let t = thickness.min(rect.w).min(rect.h);
        self.blend_rect_clipped(Rect::new(rect.x, rect.y, rect.w, t), clip, rgba);
        self.blend_rect_clipped(Rect::new(rect.x, rect.y2() - t, rect.w, t), clip, rgba);
        self.blend_rect_clipped(
            Rect::new(rect.x, rect.y + t, t, (rect.h - 2 * t).max(0)),
            clip,
            rgba,
        );
        self.blend_rect_clipped(
            Rect::new(rect.x2() - t, rect.y + t, t, (rect.h - 2 * t).max(0)),
            clip,
            rgba,
        );
    }

    fn draw_hud_text_clipped(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        rgb: (u8, u8, u8),
        hud_bounds: Rect,
        dirty: Rect,
    ) {
        let clip_x0 = hud_bounds.x.max(dirty.x).max(0);
        let clip_y0 = hud_bounds.y.max(dirty.y).max(0);
        let clip_x1 = hud_bounds.x2().min(dirty.x2()).min(self.width as i32);
        let clip_y1 = hud_bounds.y2().min(dirty.y2()).min(self.height as i32);
        if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
            return;
        }

        if let Some(mut font) = self.font.take() {
            let baseline_y = y + font.ascent;
            let mut pen_x = x as f32;
            let width = self.width;

            for ch in text.chars() {
                let (gid, adv) = font.lookup_cp(ch as u32);
                if let Some(img) = font.render_glyph(gid) {
                    let gx = pen_x.round() as i32 + img.placement.left;
                    let gy = baseline_y - img.placement.top;
                    let gw = img.placement.width as i32;
                    let gh = img.placement.height as i32;

                    match img.content {
                        Content::Mask => {
                            let sx0 = (clip_x0 - gx).max(0);
                            let sy0 = (clip_y0 - gy).max(0);
                            let sx1 = (clip_x1 - gx).min(gw);
                            let sy1 = (clip_y1 - gy).min(gh);
                            for sy in sy0..sy1 {
                                let dy = (gy + sy) as usize;
                                let src_row = (sy * gw) as usize;
                                let dst_row = dy * width * 4;
                                for sx in sx0..sx1 {
                                    let alpha = img.data[src_row + sx as usize];
                                    if alpha == 0 {
                                        continue;
                                    }
                                    let idx = dst_row + (gx + sx) as usize * 4;
                                    if alpha == 255 {
                                        self.out_bgra[idx] = rgb.2;
                                        self.out_bgra[idx + 1] = rgb.1;
                                        self.out_bgra[idx + 2] = rgb.0;
                                    } else {
                                        let a = alpha as u16;
                                        let inv = 255 - a;
                                        self.out_bgra[idx] = ((rgb.2 as u16 * a
                                            + self.out_bgra[idx] as u16 * inv
                                            + 127)
                                            / 255)
                                            as u8;
                                        self.out_bgra[idx + 1] = ((rgb.1 as u16 * a
                                            + self.out_bgra[idx + 1] as u16 * inv
                                            + 127)
                                            / 255)
                                            as u8;
                                        self.out_bgra[idx + 2] = ((rgb.0 as u16 * a
                                            + self.out_bgra[idx + 2] as u16 * inv
                                            + 127)
                                            / 255)
                                            as u8;
                                    }
                                }
                            }
                        }
                        Content::Color => {
                            let sx0 = (clip_x0 - gx).max(0);
                            let sy0 = (clip_y0 - gy).max(0);
                            let sx1 = (clip_x1 - gx).min(gw);
                            let sy1 = (clip_y1 - gy).min(gh);
                            for sy in sy0..sy1 {
                                let dy = (gy + sy) as usize;
                                let src_row = (sy * gw * 4) as usize;
                                let dst_row = dy * width * 4;
                                for sx in sx0..sx1 {
                                    let sidx = src_row + sx as usize * 4;
                                    let alpha = img.data[sidx + 3];
                                    if alpha == 0 {
                                        continue;
                                    }
                                    let idx = dst_row + (gx + sx) as usize * 4;
                                    let a = alpha as u16;
                                    let inv = 255 - a;
                                    self.out_bgra[idx] = ((img.data[sidx + 2] as u16 * a
                                        + self.out_bgra[idx] as u16 * inv
                                        + 127)
                                        / 255)
                                        as u8;
                                    self.out_bgra[idx + 1] = ((img.data[sidx + 1] as u16 * a
                                        + self.out_bgra[idx + 1] as u16 * inv
                                        + 127)
                                        / 255)
                                        as u8;
                                    self.out_bgra[idx + 2] = ((img.data[sidx] as u16 * a
                                        + self.out_bgra[idx + 2] as u16 * inv
                                        + 127)
                                        / 255)
                                        as u8;
                                }
                            }
                        }
                        Content::SubpixelMask => {}
                    }
                }
                pen_x += adv;
                if pen_x as i32 >= clip_x1 {
                    break;
                }
            }

            self.font = Some(font);
            return;
        }

        // Fallback 5x7 bitmap font when no TrueType font is available.
        let clip = Rect::new(clip_x0, clip_y0, clip_x1 - clip_x0, clip_y1 - clip_y0);
        let scale = 2;
        let mut pen_x = x;
        for ch in text.chars() {
            let rows = glyph_5x7(ch);
            for (ry, &bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (bits & (1 << (4 - rx))) != 0 {
                        let px = pen_x + rx * scale;
                        let py = y + (ry as i32) * scale;
                        self.blend_rect_clipped(
                            Rect::new(px, py, scale, scale),
                            clip,
                            (rgb.0, rgb.1, rgb.2, 255),
                        );
                    }
                }
            }
            pen_x += 6 * scale;
        }
    }
}
