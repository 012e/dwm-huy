//! Pure-Rust BGRA software renderer with `dwm`-matched TrueType font rendering (`swash`)
//! for the fullscreen capture overlay:
//! - top-center minimal 3-option picker bar (`Screenshot` | `OCR` | `QR Scan`)
//! - built-in region selection & arrow-pointer annotation editor with dirty-rect compositing
//! - multi-QR selection overlay when 2+ QR codes are detected on screen

use std::collections::HashMap;
use std::fs;
use std::process::{Command, Stdio};

use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::{Content, Image as GlyphImage};
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef};

use crate::annotate::{Arrow, draw_arrow_bgra};
use crate::qr::{QrCodeMatch, Rect};

/// The 3 selectable capture modes in the minimal picker bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerAction {
    Screenshot,
    Ocr,
    QrScan,
}

impl PickerAction {
    pub const ALL: [PickerAction; 3] = [
        PickerAction::Screenshot,
        PickerAction::Ocr,
        PickerAction::QrScan,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            PickerAction::Screenshot => "Screenshot",
            PickerAction::Ocr => "OCR",
            PickerAction::QrScan => "QR Scan",
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            PickerAction::Screenshot => "1 · S",
            PickerAction::Ocr => "2 · O",
            PickerAction::QrScan => "3 · Q",
        }
    }
}

/// Interactive controls in the compact screenshot annotation toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorAction {
    Color,
    Undo,
    Reselect,
    Save,
    Copy,
}

impl EditorAction {
    pub const ALL: [EditorAction; 5] = [
        EditorAction::Color,
        EditorAction::Undo,
        EditorAction::Reselect,
        EditorAction::Save,
        EditorAction::Copy,
    ];
}

/// Deterministic screen-space geometry of the floating screenshot editor toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorToolbarLayout {
    pub bounds: Rect,
    pub border: i32,
    pub buttons: [(EditorAction, Rect); 5],
}

impl EditorToolbarLayout {
    pub fn hit_test(&self, px: i32, py: i32) -> Option<EditorAction> {
        self.buttons
            .iter()
            .find(|(_, r)| r.contains(px, py))
            .map(|(a, _)| *a)
    }
}

/// Default font spec read directly from `dwm`'s `src/config.rs`.
pub fn default_dwm_font() -> &'static str {
    dwm::config::FONTS
        .first()
        .copied()
        .unwrap_or("monospace:size=13.5")
}

/// Color palette loaded directly from `dwm::config` (`NORM_COLORS` / `SEL_COLORS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg: (u8, u8, u8),
    pub divider: (u8, u8, u8),
    pub fg: (u8, u8, u8),
    pub fg_muted: (u8, u8, u8),
    pub sel_bg: (u8, u8, u8),
    pub sel_fg: (u8, u8, u8),
    pub border: (u8, u8, u8),
    pub qr_idle: (u8, u8, u8),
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

fn lighten(rgb: (u8, u8, u8), pct: u16) -> (u8, u8, u8) {
    let mix = |c: u8| -> u8 { ((c as u16 * (100 - pct) + 255 * pct) / 100) as u8 };
    (mix(rgb.0), mix(rgb.1), mix(rgb.2))
}

fn darken(rgb: (u8, u8, u8), pct: u16) -> (u8, u8, u8) {
    let mix = |c: u8| -> u8 { ((c as u16 * (100 - pct)) / 100) as u8 };
    (mix(rgb.0), mix(rgb.1), mix(rgb.2))
}

impl Theme {
    pub fn from_dwm_config() -> Self {
        let bg = parse_hex_rgb(dwm::config::NORM_COLORS.1).unwrap_or((0x22, 0x22, 0x22));
        let divider = parse_hex_rgb(dwm::config::NORM_COLORS.2).unwrap_or((0x44, 0x44, 0x44));
        let fg = parse_hex_rgb(dwm::config::NORM_COLORS.0).unwrap_or((0xBB, 0xBB, 0xBB));
        let sel_fg = parse_hex_rgb(dwm::config::SEL_COLORS.0).unwrap_or((0xEE, 0xEE, 0xEE));
        let sel_bg = parse_hex_rgb(dwm::config::SEL_COLORS.1).unwrap_or((0x00, 0x55, 0x77));
        let border = parse_hex_rgb(dwm::config::SEL_COLORS.2).unwrap_or((0xFF, 0x14, 0x93));
        Self {
            bg,
            divider,
            fg,
            fg_muted: darken(fg, 30),
            sel_bg,
            sel_fg,
            border,
            qr_idle: lighten(sel_bg, 35),
        }
    }
}

/// Loaded TrueType/OpenType font face rasterized via `swash`.
pub struct UiFont {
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
    let (file, idx_str) = line.trim().split_once('\t')?;
    let file = file.trim();
    if file.is_empty() {
        return None;
    }
    let idx = idx_str.trim().parse::<u32>().unwrap_or(0);
    Some((file.to_string(), idx))
}

impl UiFont {
    pub fn load(spec: &str) -> Option<Self> {
        Self::load_scaled(spec, 1.0)
    }

    pub fn load_scaled(spec: &str, scale: f32) -> Option<Self> {
        let px_size = (parse_px_size(spec) * scale).max(9.0);
        for cand in [spec, "monospace:size=13.5"] {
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

    fn glyph_metrics(&mut self, ch: char) -> (u16, f32) {
        let cp = ch as u32;
        if let Some(&cached) = self.charmap_cache.get(&cp) {
            return cached;
        }
        let fr = self.font_ref();
        let gid = self.charmap_proxy.materialize(&fr).map(cp);
        let adv = self
            .metrics_proxy
            .materialize_glyph_metrics(&fr, &[])
            .scale(self.px_size)
            .advance_width(gid);
        self.charmap_cache.insert(cp, (gid, adv));
        (gid, adv)
    }

    pub fn measure_width(&mut self, text: &str) -> i32 {
        let mut x = 0.0f32;
        for ch in text.chars() {
            let (_, adv) = self.glyph_metrics(ch);
            x += adv;
        }
        x.ceil() as i32
    }

    fn rasterize_glyph(&mut self, gid: u16) -> Option<&GlyphImage> {
        if !self.glyph_cache.contains_key(&gid) {
            let img = {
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
                Render::new(&[
                    SwashSource::ColorOutline(0),
                    SwashSource::ColorBitmap(StrikeWith::BestFit),
                    SwashSource::Outline,
                ])
                .render(&mut scaler, gid)
            };
            self.glyph_cache.insert(gid, img);
        }
        self.glyph_cache.get(&gid).and_then(|o| o.as_ref())
    }
}

/// Deterministic screen-space geometry of the floating 3-option picker pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerLayout {
    pub bounds: Rect,
    pub border: i32,
    pub tiles: [Rect; 3],
}

impl PickerLayout {
    /// Compute the floating pill bar positioned at top-center of `monitor_rect` so the rest
    /// of the screen stays unobstructed for immediate drag-to-screenshot region selection.
    pub fn compute_in_monitor(
        monitor_rect: Rect,
        font: Option<&mut UiFont>,
        sub_font: Option<&mut UiFont>,
    ) -> Self {
        let border = 2;
        let divider = 1;
        let pad_x = 24;
        let pad_top = 11;
        let pad_bottom = 11;
        let row_gap = 4;

        let (max_label_w, label_h) = if let Some(f) = font {
            let mw = PickerAction::ALL
                .iter()
                .map(|a| f.measure_width(a.label()))
                .max()
                .unwrap_or(90);
            (mw, f.height)
        } else {
            let mw = PickerAction::ALL
                .iter()
                .map(|a| a.label().chars().count() as i32 * 12)
                .max()
                .unwrap_or(90);
            (mw, 14)
        };

        let (max_hint_w, hint_h) = if let Some(sf) = sub_font {
            let mw = PickerAction::ALL
                .iter()
                .map(|a| sf.measure_width(a.hint()))
                .max()
                .unwrap_or(48);
            (mw, sf.height)
        } else {
            (48, 10)
        };

        let tile_w = (max_label_w.max(max_hint_w) + pad_x * 2).max(132);
        let tile_h = (pad_top + label_h + row_gap + hint_h + pad_bottom).max(56);
        let inner_w = tile_w * 3 + divider * 2;
        let width = inner_w + border * 2;
        let height = tile_h + border * 2;

        let ox = monitor_rect.x + (monitor_rect.w - width) / 2;
        let oy = monitor_rect.y + 18;
        let bounds = Rect::new(ox, oy, width, height);

        let tiles = [
            Rect::new(ox + border, oy + border, tile_w, tile_h),
            Rect::new(ox + border + tile_w + divider, oy + border, tile_w, tile_h),
            Rect::new(
                ox + border + (tile_w + divider) * 2,
                oy + border,
                tile_w,
                tile_h,
            ),
        ];

        Self {
            bounds,
            border,
            tiles,
        }
    }

    /// Return the tile index under screen-space coordinates `(px, py)`, if any.
    pub fn hit_test(&self, px: i32, py: i32) -> Option<usize> {
        self.tiles.iter().position(|r| r.contains(px, py))
    }
}

/// Unified fullscreen software BGRA compositor for the picker bar, built-in screenshot
/// region & arrow annotation editor, and multi-QR selection overlay.
pub struct OverlayCanvas {
    pub width: usize,
    pub height: usize,
    pub base_bgra: Vec<u8>,
    pub out_bgra: Vec<u8>,
    pub font: Option<UiFont>,
    pub sub_font: Option<UiFont>,
    pub theme: Theme,
    pub picker: PickerLayout,
}

impl OverlayCanvas {
    pub fn new(
        width: usize,
        height: usize,
        base_bgra: Vec<u8>,
        monitor_rect: Rect,
        font_spec: &str,
        theme: Theme,
    ) -> Self {
        let out_bgra = base_bgra.clone();
        let mut font = UiFont::load(font_spec);
        let mut sub_font = UiFont::load_scaled(font_spec, 0.78);
        let picker =
            PickerLayout::compute_in_monitor(monitor_rect, font.as_mut(), sub_font.as_mut());
        Self {
            width,
            height,
            base_bgra,
            out_bgra,
            font,
            sub_font,
            theme,
            picker,
        }
    }

    /// Draw (or re-draw) just the floating top-center picker pill over the frozen screen and
    /// return the dirty rect to blit.
    pub fn render_picker_pill(&mut self, selected: usize) -> Rect {
        let w = self.width as i32;
        let h = self.height as i32;
        let bounds = self.picker.bounds;
        let b = self.picker.border;
        let theme = self.theme;

        fill_solid(&mut self.out_bgra, w, h, bounds, theme.bg);
        stroke_rect(&mut self.out_bgra, w, h, bounds, b, theme.border);

        // 1px vertical dividers between tiles.
        for i in 0..2 {
            let dx = self.picker.tiles[i].right();
            fill_solid(
                &mut self.out_bgra,
                w,
                h,
                Rect::new(dx, bounds.y + b, 1, bounds.h - b * 2),
                theme.divider,
            );
        }

        let label_h = self.font.as_ref().map_or(14, |f| f.height);
        let hint_h = self.sub_font.as_ref().map_or(10, |f| f.height);
        let row_gap = 4;
        let content_h = label_h + row_gap + hint_h;

        for (idx, action) in PickerAction::ALL.iter().enumerate() {
            let tile = self.picker.tiles[idx];
            let is_sel = idx == selected;
            let tile_bg = if is_sel { theme.sel_bg } else { theme.bg };
            fill_solid(&mut self.out_bgra, w, h, tile, tile_bg);

            if is_sel {
                fill_solid(
                    &mut self.out_bgra,
                    w,
                    h,
                    Rect::new(tile.x, tile.bottom() - 2, tile.w, 2),
                    theme.border,
                );
            }

            let title_fg = if is_sel { theme.sel_fg } else { theme.fg };
            let hint_fg = if is_sel {
                darken(theme.sel_fg, 14)
            } else {
                theme.fg_muted
            };

            let top_y = tile.y + (tile.h - content_h) / 2;

            let label = action.label();
            let label_w = measure_text(self.font.as_mut(), label, 2);
            let label_x = tile.x + (tile.w - label_w) / 2;
            draw_text(
                &mut self.out_bgra,
                w,
                h,
                self.font.as_mut(),
                label_x,
                top_y,
                tile,
                label,
                title_fg,
                2,
            );

            let hint = action.hint();
            let hint_w = measure_text(self.sub_font.as_mut(), hint, 1);
            let hint_x = tile.x + (tile.w - hint_w) / 2;
            draw_text(
                &mut self.out_bgra,
                w,
                h,
                self.sub_font.as_mut(),
                hint_x,
                top_y + label_h + row_gap,
                tile,
                hint,
                hint_fg,
                1,
            );
        }

        bounds.clamp(w, h)
    }

    /// Draw a compact top-center hint pill when entering standalone region selection mode.
    pub fn render_region_select_hint(&mut self, monitor_rect: Rect) -> Rect {
        self.out_bgra.copy_from_slice(&self.base_bgra);
        let w = self.width as i32;
        let h = self.height as i32;
        let theme = self.theme;
        let text = "Drag to select region · Enter full screen · Esc cancel";
        let pad_x = 16;
        let pad_y = 9;
        let tw = measure_text(self.font.as_mut(), text, 2);
        let th = self.font.as_ref().map_or(14, |f| f.height);
        let max_w = (monitor_rect.w - 32).max(200);
        let bw = (tw + pad_x * 2).min(max_w);
        let bh = th + pad_y * 2;
        let bx = monitor_rect.x + (monitor_rect.w - bw) / 2;
        let by = monitor_rect.y + 18;
        let pill = Rect::new(bx, by, bw, bh).clamp(w, h);

        blend_rect(&mut self.out_bgra, w, h, pill, theme.bg, 240);
        stroke_rect(&mut self.out_bgra, w, h, pill, 2, theme.border);
        let clip = Rect::new(
            pill.x + pad_x,
            pill.y + pad_y,
            (pill.w - pad_x * 2).max(0),
            (pill.h - pad_y * 2).max(0),
        );
        draw_text(
            &mut self.out_bgra,
            w,
            h,
            self.font.as_mut(),
            pill.x + pad_x,
            pill.y + pad_y,
            clip,
            text,
            theme.sel_fg,
            2,
        );
        pill
    }

    /// Compute the bounding rect of the live `WxH` dimension badge for a dragged or active region.
    pub fn drag_badge_rect(&mut self, sel: Rect) -> Rect {
        self.region_badge_rect(sel, 0)
    }

    /// Compute the bounding rect of the region badge (`W × H` plus optional arrow count).
    pub fn region_badge_rect(&mut self, sel: Rect, arrow_count: usize) -> Rect {
        if sel.is_empty() {
            return Rect::default();
        }
        let text = format_region_badge(sel, arrow_count);
        let tw = measure_text(self.sub_font.as_mut(), &text, 1);
        let th = self.sub_font.as_ref().map_or(10, |f| f.height);
        let pad_x = 8;
        let pad_y = 4;
        let bw = tw + pad_x * 2;
        let bh = th + pad_y * 2;
        let bx = sel.x.clamp(4, (self.width as i32 - bw - 4).max(4));
        let by = if sel.y >= bh + 6 {
            sel.y - bh - 4
        } else {
            (sel.y + 6).clamp(4, (self.height as i32 - bh - 4).max(4))
        };
        Rect::new(bx, by, bw, bh)
    }

    /// Compute the floating editor toolbar anchored cleanly to `sel` inside `monitor_rect`.
    pub fn compute_editor_toolbar(
        &mut self,
        sel: Rect,
        monitor_rect: Rect,
        thickness: i32,
    ) -> EditorToolbarLayout {
        let border = 2;
        let divider = 1;
        let pad_x = 12;
        let pad_y = 7;
        let swatch_w = 12;
        let swatch_gap = 7;
        let th = self.sub_font.as_ref().map_or(12, |f| f.height);
        let btn_h = (th + pad_y * 2).max(32);

        let color_label = format!("Arrow {thickness}px");
        let labels = [
            color_label.as_str(),
            "Undo",
            "Reselect",
            "Save",
            "Copy",
        ];

        let mut widths = [0i32; 5];
        for (i, label) in labels.iter().enumerate() {
            let tw = measure_text(self.sub_font.as_mut(), label, 1);
            let extra = if i == 0 { swatch_w + swatch_gap } else { 0 };
            widths[i] = (tw + extra + pad_x * 2).max(58);
        }

        let inner_w: i32 = widths.iter().sum::<i32>() + divider * 4;
        let total_w = inner_w + border * 2;
        let total_h = btn_h + border * 2;

        let margin = 8;
        let min_x = monitor_rect.x + margin;
        let max_x = (monitor_rect.right() - total_w - margin).max(min_x);
        let desired_x = sel.x + (sel.w - total_w) / 2;
        let ox = desired_x.clamp(min_x, max_x);

        let below_y = sel.bottom() + 8;
        let above_y = sel.y - total_h - 8;
        let oy = if below_y + total_h + margin <= monitor_rect.bottom() {
            below_y
        } else if above_y >= monitor_rect.y + margin {
            above_y
        } else {
            (monitor_rect.bottom() - total_h - 14).max(monitor_rect.y + margin)
        };

        let bounds = Rect::new(ox, oy, total_w, total_h);
        let mut x = ox + border;
        let mut buttons = [(EditorAction::Copy, Rect::default()); 5];
        for (i, action) in EditorAction::ALL.iter().enumerate() {
            buttons[i] = (*action, Rect::new(x, oy + border, widths[i], btn_h));
            x += widths[i] + divider;
        }

        EditorToolbarLayout {
            bounds,
            border,
            buttons,
        }
    }

    /// Re-composite only `dirty` for screenshot drag-selection mode:
    /// dims everything outside `sel`, preserves crisp brightness inside `sel`, strokes a 2px
    /// border in `theme.border`, and draws a live `W × H` badge.
    pub fn composite_drag_region(&mut self, dirty: Rect, sel: Rect) -> Rect {
        let w = self.width as i32;
        let h = self.height as i32;
        let dirty = dirty.clamp(w, h);
        if dirty.is_empty() {
            return dirty;
        }
        let sel = sel.clamp(w, h);

        // 1. Fill `dirty` with dimmed screen pixels.
        for y in dirty.y..dirty.bottom() {
            let row_base = y as usize * self.width;
            for x in dirty.x..dirty.right() {
                let idx = (row_base + x as usize) * 4;
                self.out_bgra[idx] = ((self.base_bgra[idx] as u16 * 135) >> 8) as u8;
                self.out_bgra[idx + 1] = ((self.base_bgra[idx + 1] as u16 * 135) >> 8) as u8;
                self.out_bgra[idx + 2] = ((self.base_bgra[idx + 2] as u16 * 135) >> 8) as u8;
                self.out_bgra[idx + 3] = 0xFF;
            }
        }

        // 2. Restore original full-brightness pixels inside `sel ∩ dirty`.
        if !sel.is_empty() {
            let ix0 = sel.x.max(dirty.x);
            let iy0 = sel.y.max(dirty.y);
            let ix1 = sel.right().min(dirty.right());
            let iy1 = sel.bottom().min(dirty.bottom());
            if ix1 > ix0 && iy1 > iy0 {
                for y in iy0..iy1 {
                    let row_base = y as usize * self.width;
                    let start = (row_base + ix0 as usize) * 4;
                    let end = (row_base + ix1 as usize) * 4;
                    self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
                }
            }

            // 3. Draw crisp 2px selection border.
            stroke_rect_clipped(&mut self.out_bgra, w, h, sel, 2, self.theme.border, dirty);

            // 4. Draw live `W × H` badge.
            let badge = self.drag_badge_rect(sel);
            if rects_intersect(badge, dirty) {
                let text = format_region_badge(sel, 0);
                let tw = measure_text(self.sub_font.as_mut(), &text, 1);
                let th = self.sub_font.as_ref().map_or(10, |f| f.height);
                fill_solid(&mut self.out_bgra, w, h, badge, self.theme.bg);
                stroke_rect(&mut self.out_bgra, w, h, badge, 1, self.theme.border);
                draw_text(
                    &mut self.out_bgra,
                    w,
                    h,
                    self.sub_font.as_mut(),
                    badge.x + (badge.w - tw) / 2,
                    badge.y + (badge.h - th) / 2,
                    badge,
                    &text,
                    self.theme.sel_fg,
                    1,
                );
            }
        }

        dirty
    }

    /// Re-composite only `dirty` for the built-in screenshot arrow-annotation editor.
    #[allow(clippy::too_many_arguments)]
    pub fn composite_editor(
        &mut self,
        dirty: Rect,
        sel: Rect,
        arrows: &[Arrow],
        active_arrow: Option<Arrow>,
        arrow_color: (u8, u8, u8),
        thickness: i32,
        toolbar: &EditorToolbarLayout,
        hovered: Option<EditorAction>,
    ) -> Rect {
        let w = self.width as i32;
        let h = self.height as i32;
        let dirty = dirty.clamp(w, h);
        if dirty.is_empty() {
            return dirty;
        }
        let sel = sel.clamp(w, h);
        let theme = self.theme;

        // 1. Fill `dirty` with dimmed screen pixels.
        for y in dirty.y..dirty.bottom() {
            let row_base = y as usize * self.width;
            for x in dirty.x..dirty.right() {
                let idx = (row_base + x as usize) * 4;
                self.out_bgra[idx] = ((self.base_bgra[idx] as u16 * 135) >> 8) as u8;
                self.out_bgra[idx + 1] = ((self.base_bgra[idx + 1] as u16 * 135) >> 8) as u8;
                self.out_bgra[idx + 2] = ((self.base_bgra[idx + 2] as u16 * 135) >> 8) as u8;
                self.out_bgra[idx + 3] = 0xFF;
            }
        }

        // 2. Restore original full-brightness pixels inside `sel ∩ dirty` and render arrows.
        let inner_dirty = rect_intersect(sel, dirty);
        if !inner_dirty.is_empty() {
            for y in inner_dirty.y..inner_dirty.bottom() {
                let row_base = y as usize * self.width;
                let start = (row_base + inner_dirty.x as usize) * 4;
                let end = (row_base + inner_dirty.right() as usize) * 4;
                self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
            }

            for &arrow in arrows {
                if rects_intersect(arrow.bounding_rect(), inner_dirty) {
                    draw_arrow_bgra(&mut self.out_bgra, w, h, arrow, inner_dirty);
                }
            }
            if let Some(arrow) = active_arrow
                && rects_intersect(arrow.bounding_rect(), inner_dirty)
            {
                draw_arrow_bgra(&mut self.out_bgra, w, h, arrow, inner_dirty);
            }
        }

        // 3. Draw crisp 2px selection border around `sel`.
        stroke_rect_clipped(&mut self.out_bgra, w, h, sel, 2, theme.border, dirty);

        // 4. Draw live `W × H` (and arrow count) badge if visible and not occluded by toolbar.
        let badge = self.region_badge_rect(sel, arrows.len());
        if rects_intersect(badge, dirty) && !rects_intersect(badge, toolbar.bounds) {
            let text = format_region_badge(sel, arrows.len());
            let tw = measure_text(self.sub_font.as_mut(), &text, 1);
            let th = self.sub_font.as_ref().map_or(10, |f| f.height);
            fill_solid(&mut self.out_bgra, w, h, badge, theme.bg);
            stroke_rect(&mut self.out_bgra, w, h, badge, 1, theme.border);
            draw_text(
                &mut self.out_bgra,
                w,
                h,
                self.sub_font.as_mut(),
                badge.x + (badge.w - tw) / 2,
                badge.y + (badge.h - th) / 2,
                badge,
                &text,
                theme.sel_fg,
                1,
            );
        }

        // 5. Draw floating minimal editor toolbar.
        if rects_intersect(toolbar.bounds, dirty) {
            let tb = toolbar.bounds;
            let b = toolbar.border;
            fill_solid(&mut self.out_bgra, w, h, tb, theme.bg);
            stroke_rect(&mut self.out_bgra, w, h, tb, b, theme.border);

            for (_, rect) in toolbar.buttons.iter().take(4) {
                let dx = rect.right();
                fill_solid(
                    &mut self.out_bgra,
                    w,
                    h,
                    Rect::new(dx, tb.y + b, 1, tb.h - b * 2),
                    theme.divider,
                );
            }

            let color_label = format!("Arrow {thickness}px");
            let th = self.sub_font.as_ref().map_or(10, |f| f.height);

            for (action, rect) in toolbar.buttons {
                let is_primary = action == EditorAction::Copy;
                let is_hovered = hovered == Some(action);
                let is_disabled = action == EditorAction::Undo && arrows.is_empty();

                let bg = if is_primary {
                    if is_hovered {
                        lighten(theme.sel_bg, 14)
                    } else {
                        theme.sel_bg
                    }
                } else if is_hovered && !is_disabled {
                    lighten(theme.bg, 12)
                } else {
                    theme.bg
                };
                fill_solid(&mut self.out_bgra, w, h, rect, bg);

                if is_primary {
                    fill_solid(
                        &mut self.out_bgra,
                        w,
                        h,
                        Rect::new(rect.x, rect.bottom() - 2, rect.w, 2),
                        theme.border,
                    );
                }

                let fg = if is_primary {
                    theme.sel_fg
                } else if is_disabled {
                    theme.fg_muted
                } else if is_hovered {
                    theme.sel_fg
                } else {
                    theme.fg
                };

                let label = match action {
                    EditorAction::Color => color_label.as_str(),
                    EditorAction::Undo => "Undo",
                    EditorAction::Reselect => "Reselect",
                    EditorAction::Save => "Save",
                    EditorAction::Copy => "Copy",
                };
                let tw = measure_text(self.sub_font.as_mut(), label, 1);

                if action == EditorAction::Color {
                    let swatch_sz = 12;
                    let gap = 7;
                    let content_w = swatch_sz + gap + tw;
                    let sx = rect.x + (rect.w - content_w) / 2;
                    let sy = rect.y + (rect.h - swatch_sz) / 2;
                    let swatch = Rect::new(sx, sy, swatch_sz, swatch_sz);
                    fill_solid(&mut self.out_bgra, w, h, swatch, arrow_color);
                    stroke_rect(&mut self.out_bgra, w, h, swatch, 1, theme.sel_fg);
                    draw_text(
                        &mut self.out_bgra,
                        w,
                        h,
                        self.sub_font.as_mut(),
                        sx + swatch_sz + gap,
                        rect.y + (rect.h - th) / 2,
                        rect,
                        label,
                        fg,
                        1,
                    );
                } else {
                    draw_text(
                        &mut self.out_bgra,
                        w,
                        h,
                        self.sub_font.as_mut(),
                        rect.x + (rect.w - tw) / 2,
                        rect.y + (rect.h - th) / 2,
                        rect,
                        label,
                        fg,
                        1,
                    );
                }
            }
        }

        dirty
    }

    /// Compute the corner number badge rect for QR code `idx`.
    pub fn qr_badge_rect(&mut self, qr: &QrCodeMatch, idx: usize) -> Rect {
        let label = format!("[{}]", idx + 1);
        let tw = measure_text(self.font.as_mut(), &label, 2);
        let th = self.font.as_ref().map_or(14, |f| f.height);
        let pad_x = 8;
        let pad_y = 4;
        let bw = tw + pad_x * 2;
        let bh = th + pad_y * 2;
        let bx = qr.rect.x.clamp(4, (self.width as i32 - bw - 4).max(4));
        let by = if qr.rect.y >= bh + 6 {
            qr.rect.y - bh - 4
        } else {
            (qr.rect.y + 4).clamp(4, (self.height as i32 - bh - 4).max(4))
        };
        Rect::new(bx, by, bw, bh)
    }

    /// Hit-test a pointer position against all detected QR boxes and their number badges.
    pub fn hit_test_qr(&mut self, qrs: &[QrCodeMatch], px: i32, py: i32) -> Option<usize> {
        for (i, qr) in qrs.iter().enumerate() {
            if qr.rect.expand(6).contains(px, py) || self.qr_badge_rect(qr, i).contains(px, py) {
                return Some(i);
            }
        }
        None
    }

    /// Render the multi-QR selection overlay onto `out_bgra`.
    pub fn render_qr_overlay(&mut self, qrs: &[QrCodeMatch], selected: usize, monitor_rect: Rect) {
        let w = self.width as i32;
        let h = self.height as i32;
        let theme = self.theme;

        // 1. Subtly dim base screen so QR boxes pop cleanly.
        for (dst, src) in self
            .out_bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.base_bgra.as_chunks::<4>().0.iter())
        {
            dst[0] = ((src[0] as u16 * 140) >> 8) as u8;
            dst[1] = ((src[1] as u16 * 140) >> 8) as u8;
            dst[2] = ((src[2] as u16 * 140) >> 8) as u8;
            dst[3] = 0xFF;
        }

        // 2. Restore original full-brightness pixels inside every detected QR code box.
        for qr in qrs {
            let r = qr.rect.expand(4).clamp(w, h);
            if r.is_empty() {
                continue;
            }
            for y in r.y..r.bottom() {
                let row_off = y as usize * self.width;
                let start = (row_off + r.x as usize) * 4;
                let end = (row_off + r.right() as usize) * 4;
                self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
            }
        }

        // 3. Draw borders & corner number badges for each QR code.
        for (idx, qr) in qrs.iter().enumerate() {
            let is_sel = idx == selected;
            let frame = qr.rect.expand(4).clamp(w, h);
            if is_sel {
                blend_rect(&mut self.out_bgra, w, h, frame, theme.border, 28);
                stroke_rect(&mut self.out_bgra, w, h, frame, 3, theme.border);
            } else {
                stroke_rect(&mut self.out_bgra, w, h, frame, 2, theme.qr_idle);
            }

            let badge = self.qr_badge_rect(qr, idx);
            let badge_bg = if is_sel { theme.border } else { theme.sel_bg };
            fill_solid(&mut self.out_bgra, w, h, badge, badge_bg);
            stroke_rect(&mut self.out_bgra, w, h, badge, 1, theme.sel_fg);
            let label = format!("[{}]", idx + 1);
            let tw = measure_text(self.font.as_mut(), &label, 2);
            let th = self.font.as_ref().map_or(14, |f| f.height);
            draw_text(
                &mut self.out_bgra,
                w,
                h,
                self.font.as_mut(),
                badge.x + (badge.w - tw) / 2,
                badge.y + (badge.h - th) / 2,
                badge,
                &label,
                theme.sel_fg,
                2,
            );
        }

        // 4. Draw top-center HUD pill on the active monitor with preview of selected QR.
        let status = build_qr_hud_text(qrs, selected);
        let pad_x = 16;
        let pad_y = 8;
        let text_w = measure_text(self.font.as_mut(), &status, 2);
        let text_h = self.font.as_ref().map_or(14, |f| f.height);
        let max_hud_w = (monitor_rect.w - 32).max(200);
        let hud_w = (text_w + pad_x * 2).min(max_hud_w);
        let hud_h = text_h + pad_y * 2;
        let hud_x = monitor_rect.x + (monitor_rect.w - hud_w) / 2;
        let hud_y = monitor_rect.y + 18;
        let hud = Rect::new(hud_x, hud_y, hud_w, hud_h).clamp(w, h);

        blend_rect(&mut self.out_bgra, w, h, hud, theme.bg, 238);
        stroke_rect(&mut self.out_bgra, w, h, hud, 2, theme.border);
        let clip = Rect::new(
            hud.x + pad_x,
            hud.y + pad_y,
            (hud.w - pad_x * 2).max(0),
            (hud.h - pad_y * 2).max(0),
        );
        draw_text(
            &mut self.out_bgra,
            w,
            h,
            self.font.as_mut(),
            hud.x + pad_x,
            hud.y + pad_y,
            clip,
            &status,
            theme.sel_fg,
            2,
        );
    }
}

/// Format the compact region dimension badge text (plus arrow count when annotating).
pub fn format_region_badge(sel: Rect, arrow_count: usize) -> String {
    match arrow_count {
        0 => format!("{} × {}", sel.w, sel.h),
        1 => format!("{} × {} · 1 arrow", sel.w, sel.h),
        n => format!("{} × {} · {n} arrows", sel.w, sel.h),
    }
}

/// Build the concise HUD text for the multi-QR selector.
pub fn build_qr_hud_text(qrs: &[QrCodeMatch], selected: usize) -> String {
    let count = qrs.len();
    let preview = qrs
        .get(selected)
        .map(|q| truncate_single_line(&q.text, 56))
        .unwrap_or_default();
    let max_key = count.min(9);
    format!(
        "{count} QR codes · [{}] {preview} · Click / 1-{max_key} / Enter copy · Esc cancel",
        selected + 1
    )
}

/// Collapse newlines/tabs and truncate to `max_chars` with an ellipsis for HUD/notifications.
pub fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = clean.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

// --- Low-level software drawing primitives ---

fn rects_intersect(a: Rect, b: Rect) -> bool {
    !a.is_empty()
        && !b.is_empty()
        && a.x < b.right()
        && a.right() > b.x
        && a.y < b.bottom()
        && a.bottom() > b.y
}

fn rect_intersect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

fn fill_solid(buf: &mut [u8], w: i32, h: i32, rect: Rect, color: (u8, u8, u8)) {
    let r = rect.clamp(w, h);
    if r.is_empty() {
        return;
    }
    let px = [color.2, color.1, color.0, 0xFF];
    for y in r.y..r.bottom() {
        let row_base = y as usize * w as usize;
        for x in r.x..r.right() {
            let idx = (row_base + x as usize) * 4;
            buf[idx..idx + 4].copy_from_slice(&px);
        }
    }
}

fn blend_rect(buf: &mut [u8], w: i32, h: i32, rect: Rect, color: (u8, u8, u8), alpha: u8) {
    let r = rect.clamp(w, h);
    if r.is_empty() || alpha == 0 {
        return;
    }
    let a = alpha as u16;
    let inv = 255 - a;
    let (cr, cg, cb) = (color.0 as u16, color.1 as u16, color.2 as u16);
    for y in r.y..r.bottom() {
        let row_base = y as usize * w as usize;
        for x in r.x..r.right() {
            let idx = (row_base + x as usize) * 4;
            buf[idx] = ((buf[idx] as u16 * inv + cb * a + 127) / 255) as u8;
            buf[idx + 1] = ((buf[idx + 1] as u16 * inv + cg * a + 127) / 255) as u8;
            buf[idx + 2] = ((buf[idx + 2] as u16 * inv + cr * a + 127) / 255) as u8;
            buf[idx + 3] = 0xFF;
        }
    }
}

fn stroke_rect(buf: &mut [u8], w: i32, h: i32, rect: Rect, thickness: i32, color: (u8, u8, u8)) {
    stroke_rect_clipped(buf, w, h, rect, thickness, color, Rect::new(0, 0, w, h));
}

fn stroke_rect_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    rect: Rect,
    thickness: i32,
    color: (u8, u8, u8),
    clip: Rect,
) {
    if rect.is_empty() || thickness <= 0 {
        return;
    }
    let t = thickness.min(rect.w).min(rect.h);
    let edges = [
        Rect::new(rect.x, rect.y, rect.w, t),
        Rect::new(rect.x, rect.bottom() - t, rect.w, t),
        Rect::new(rect.x, rect.y, t, rect.h),
        Rect::new(rect.right() - t, rect.y, t, rect.h),
    ];
    for edge in edges {
        let clipped = rect_intersect(edge, clip);
        if !clipped.is_empty() {
            fill_solid(buf, w, h, clipped, color);
        }
    }
}

fn measure_text(font: Option<&mut UiFont>, text: &str, fallback_scale: i32) -> i32 {
    if let Some(f) = font {
        f.measure_width(text)
    } else {
        text.chars().count() as i32 * 6 * fallback_scale
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    buf: &mut [u8],
    w: i32,
    h: i32,
    font: Option<&mut UiFont>,
    x: i32,
    y: i32,
    clip: Rect,
    text: &str,
    fg: (u8, u8, u8),
    fallback_scale: i32,
) {
    let clip = clip.clamp(w, h);
    if clip.is_empty() {
        return;
    }
    let Some(font) = font else {
        draw_bitmap_text(buf, w, x, y, clip, text, fg, fallback_scale);
        return;
    };

    let baseline = y + font.ascent;
    let mut pen_x = x as f32;
    let (fr, fg_c, fb) = (fg.0 as u16, fg.1 as u16, fg.2 as u16);

    for ch in text.chars() {
        let (gid, adv) = font.glyph_metrics(ch);
        let origin_x = pen_x.round() as i32;
        if origin_x >= clip.right() {
            break;
        }
        if let Some(img) = font.rasterize_glyph(gid) {
            let gw = img.placement.width as i32;
            let gh = img.placement.height as i32;
            let gx0 = origin_x + img.placement.left;
            let gy0 = baseline - img.placement.top;

            match img.content {
                Content::Mask => {
                    for gy in 0..gh {
                        let py = gy0 + gy;
                        if py < clip.y || py >= clip.bottom() {
                            continue;
                        }
                        let row_off = py as usize * w as usize;
                        let g_row = gy as usize * gw as usize;
                        for gx in 0..gw {
                            let px = gx0 + gx;
                            if px < clip.x || px >= clip.right() {
                                continue;
                            }
                            let alpha = img.data[g_row + gx as usize] as u16;
                            if alpha == 0 {
                                continue;
                            }
                            let inv = 255 - alpha;
                            let idx = (row_off + px as usize) * 4;
                            buf[idx] = ((buf[idx] as u16 * inv + fb * alpha + 127) / 255) as u8;
                            buf[idx + 1] =
                                ((buf[idx + 1] as u16 * inv + fg_c * alpha + 127) / 255) as u8;
                            buf[idx + 2] =
                                ((buf[idx + 2] as u16 * inv + fr * alpha + 127) / 255) as u8;
                            buf[idx + 3] = 0xFF;
                        }
                    }
                }
                Content::Color => {
                    for gy in 0..gh {
                        let py = gy0 + gy;
                        if py < clip.y || py >= clip.bottom() {
                            continue;
                        }
                        let row_off = py as usize * w as usize;
                        let g_row = gy as usize * gw as usize;
                        for gx in 0..gw {
                            let px = gx0 + gx;
                            if px < clip.x || px >= clip.right() {
                                continue;
                            }
                            let si = (g_row + gx as usize) * 4;
                            let alpha = img.data[si + 3] as u16;
                            if alpha == 0 {
                                continue;
                            }
                            let inv = 255 - alpha;
                            let idx = (row_off + px as usize) * 4;
                            buf[idx] =
                                ((buf[idx] as u16 * inv + img.data[si + 2] as u16 * alpha + 127)
                                    / 255) as u8;
                            buf[idx + 1] = ((buf[idx + 1] as u16 * inv
                                + img.data[si + 1] as u16 * alpha
                                + 127)
                                / 255) as u8;
                            buf[idx + 2] =
                                ((buf[idx + 2] as u16 * inv + img.data[si] as u16 * alpha + 127)
                                    / 255) as u8;
                            buf[idx + 3] = 0xFF;
                        }
                    }
                }
                Content::SubpixelMask => {}
            }
        }
        pen_x += adv;
    }
}

/// Minimal 5x7 fallback bitmap text renderer (only used if `fc-match` / system fonts fail).
#[allow(clippy::too_many_arguments)]
fn draw_bitmap_text(
    buf: &mut [u8],
    w: i32,
    x: i32,
    y: i32,
    clip: Rect,
    text: &str,
    fg: (u8, u8, u8),
    scale: i32,
) {
    let mut cx = x;
    let px = [fg.2, fg.1, fg.0, 0xFF];
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        let py = y + ry as i32 * scale + sy;
                        if py < clip.y || py >= clip.bottom() {
                            continue;
                        }
                        let row_off = py as usize * w as usize;
                        for sx in 0..scale {
                            let px_x = cx + rx * scale + sx;
                            if px_x < clip.x || px_x >= clip.right() {
                                continue;
                            }
                            let idx = (row_off + px_x as usize) * 4;
                            buf[idx..idx + 4].copy_from_slice(&px);
                        }
                    }
                }
            }
        }
        cx += 6 * scale;
        if cx >= clip.right() {
            break;
        }
    }
}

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
        'X' | '×' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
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
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '·' => [0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        _ => [0x00; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_pill_is_top_centered_and_hit_tests_accurately() {
        let theme = Theme::from_dwm_config();
        let mon = Rect::new(0, 0, 1280, 720);
        let mut canvas = OverlayCanvas::new(
            1280,
            720,
            vec![100u8; 1280 * 720 * 4],
            mon,
            default_dwm_font(),
            theme,
        );
        let dirty = canvas.render_picker_pill(1);
        assert_eq!(dirty, canvas.picker.bounds);
        assert_eq!(canvas.picker.bounds.y, 18);
        assert!(canvas.picker.bounds.w > 350 && canvas.picker.bounds.h >= 56);

        for (i, tile) in canvas.picker.tiles.iter().enumerate() {
            let (cx, cy) = tile.center();
            assert_eq!(canvas.picker.hit_test(cx, cy), Some(i));
        }
        // Points outside the floating pill miss all tiles (so dragging there selects a region).
        assert_eq!(canvas.picker.hit_test(10, 400), None);
        assert_eq!(canvas.picker.hit_test(640, 500), None);
    }

    #[test]
    fn drag_region_preserves_inner_brightness_and_dims_outside() {
        let theme = Theme::from_dwm_config();
        let mon = Rect::new(0, 0, 400, 300);
        let mut canvas = OverlayCanvas::new(
            400,
            300,
            vec![200u8; 400 * 300 * 4],
            mon,
            default_dwm_font(),
            theme,
        );
        let sel = Rect::new(100, 80, 120, 90);
        canvas.composite_drag_region(mon, sel);

        // Outside selection is dimmed.
        let out_idx = (10 * 400 + 10) * 4;
        assert!(canvas.out_bgra[out_idx] < 120);

        // Center of selection keeps full brightness.
        let in_idx = (125 * 400 + 160) * 4;
        assert_eq!(canvas.out_bgra[in_idx], 200);
    }

    #[test]
    fn qr_overlay_renders_and_hit_tests_multiple_boxes() {
        let qrs = vec![
            QrCodeMatch {
                text: "https://first.example".into(),
                rect: Rect::new(40, 80, 120, 120),
            },
            QrCodeMatch {
                text: "https://second.example".into(),
                rect: Rect::new(300, 90, 120, 120),
            },
        ];
        let theme = Theme::from_dwm_config();
        let mon = Rect::new(0, 0, 600, 300);
        let mut canvas = OverlayCanvas::new(
            600,
            300,
            vec![80u8; 600 * 300 * 4],
            mon,
            default_dwm_font(),
            theme,
        );
        canvas.render_qr_overlay(&qrs, 1, mon);
        assert_eq!(canvas.hit_test_qr(&qrs, 100, 140), Some(0));
        assert_eq!(canvas.hit_test_qr(&qrs, 360, 150), Some(1));
        assert_eq!(canvas.hit_test_qr(&qrs, 10, 10), None);
        let hud = build_qr_hud_text(&qrs, 1);
        assert!(hud.contains("2 QR codes"));
        assert!(hud.contains("[2] https://second.example"));
    }

    #[test]
    fn truncate_single_line_collapses_control_chars_and_adds_ellipsis() {
        assert_eq!(truncate_single_line("a\nb\tc", 10), "a b c");
        assert_eq!(truncate_single_line("abcdefghij", 5), "abcde…");
    }

    #[test]
    fn editor_toolbar_positions_and_composites_arrows() {
        let theme = Theme::from_dwm_config();
        let mon = Rect::new(0, 0, 800, 600);
        let mut canvas = OverlayCanvas::new(
            800,
            600,
            vec![200u8; 800 * 600 * 4],
            mon,
            default_dwm_font(),
            theme,
        );
        let sel = Rect::new(100, 100, 300, 200);
        let toolbar = canvas.compute_editor_toolbar(sel, mon, 4);
        assert!(toolbar.bounds.y >= sel.bottom());
        for (action, rect) in toolbar.buttons {
            let (cx, cy) = rect.center();
            assert_eq!(toolbar.hit_test(cx, cy), Some(action));
        }

        let arrow = Arrow::new((140, 180), (340, 180), (255, 0, 0), 4);
        canvas.composite_editor(
            mon,
            sel,
            &[arrow],
            None,
            (255, 0, 0),
            4,
            &toolbar,
            Some(EditorAction::Copy),
        );
        // Arrow shaft midpoint inside sel should be red.
        let idx = (180 * 800 + 240) * 4;
        assert_eq!(canvas.out_bgra[idx], 0);
        assert_eq!(canvas.out_bgra[idx + 1], 0);
        assert_eq!(canvas.out_bgra[idx + 2], 255);
    }
}
