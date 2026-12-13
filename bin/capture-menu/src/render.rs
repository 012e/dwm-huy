//! Pure-Rust BGRA software renderer with `dwm`-matched TrueType font rendering (`x11-overlay`)
//! for the fullscreen capture overlay:
//! - top-center minimal 3-option picker bar (`Screenshot` | `OCR` | `QR Scan`)
//! - built-in region selection & arrow-pointer annotation editor with dirty-rect compositing
//! - multi-QR selection overlay when 2+ QR codes are detected on screen

use x11_overlay::draw::{blend_rect, fill_solid, stroke_rect, stroke_rect_clipped};
use x11_overlay::font::{OverlayFont, TextStyle, draw_text, measure_text};
use x11_overlay::geom::Rect;
use x11_overlay::theme::{Theme, darken, lighten};

use crate::annotate::{Arrow, draw_arrow_bgra};
use crate::qr::QrCodeMatch;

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
        font: Option<&mut OverlayFont>,
        sub_font: Option<&mut OverlayFont>,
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
    pub font: Option<OverlayFont>,
    pub sub_font: Option<OverlayFont>,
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
        let mut font = OverlayFont::load(font_spec);
        let mut sub_font = font.as_ref().and_then(|f| f.with_scale(0.78));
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
                label,
                TextStyle {
                    x: label_x,
                    y: top_y,
                    clip: tile,
                    fg: title_fg,
                    fallback_scale: 2,
                },
            );

            let hint = action.hint();
            let hint_w = measure_text(self.sub_font.as_mut(), hint, 1);
            let hint_x = tile.x + (tile.w - hint_w) / 2;
            draw_text(
                &mut self.out_bgra,
                w,
                h,
                self.sub_font.as_mut(),
                hint,
                TextStyle {
                    x: hint_x,
                    y: top_y + label_h + row_gap,
                    clip: tile,
                    fg: hint_fg,
                    fallback_scale: 1,
                },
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
            text,
            TextStyle {
                x: pill.x + pad_x,
                y: pill.y + pad_y,
                clip,
                fg: theme.sel_fg,
                fallback_scale: 2,
            },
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
        let labels = [color_label.as_str(), "Undo", "Reselect", "Save", "Copy"];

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
            let inner = sel.intersect(dirty);
            if !inner.is_empty() {
                for y in inner.y..inner.bottom() {
                    let row_base = y as usize * self.width;
                    let start = (row_base + inner.x as usize) * 4;
                    let end = (row_base + inner.right() as usize) * 4;
                    self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
                }
            }

            // 3. Draw crisp 2px selection border.
            stroke_rect_clipped(&mut self.out_bgra, w, h, sel, 2, self.theme.border, dirty);

            // 4. Draw live `W × H` badge.
            let badge = self.drag_badge_rect(sel);
            if badge.intersects(dirty) {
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
                    &text,
                    TextStyle {
                        x: badge.x + (badge.w - tw) / 2,
                        y: badge.y + (badge.h - th) / 2,
                        clip: badge,
                        fg: self.theme.sel_fg,
                        fallback_scale: 1,
                    },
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
        let inner_dirty = sel.intersect(dirty);
        if !inner_dirty.is_empty() {
            for y in inner_dirty.y..inner_dirty.bottom() {
                let row_base = y as usize * self.width;
                let start = (row_base + inner_dirty.x as usize) * 4;
                let end = (row_base + inner_dirty.right() as usize) * 4;
                self.out_bgra[start..end].copy_from_slice(&self.base_bgra[start..end]);
            }

            for &arrow in arrows {
                if arrow.bounding_rect().intersects(inner_dirty) {
                    draw_arrow_bgra(&mut self.out_bgra, w, h, arrow, inner_dirty);
                }
            }
            if let Some(arrow) = active_arrow
                && arrow.bounding_rect().intersects(inner_dirty)
            {
                draw_arrow_bgra(&mut self.out_bgra, w, h, arrow, inner_dirty);
            }
        }

        // 3. Draw crisp 2px selection border around `sel`.
        stroke_rect_clipped(&mut self.out_bgra, w, h, sel, 2, theme.border, dirty);

        // 4. Draw live `W × H` (and arrow count) badge if visible and not occluded by toolbar.
        let badge = self.region_badge_rect(sel, arrows.len());
        if badge.intersects(dirty) && !badge.intersects(toolbar.bounds) {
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
                &text,
                TextStyle {
                    x: badge.x + (badge.w - tw) / 2,
                    y: badge.y + (badge.h - th) / 2,
                    clip: badge,
                    fg: theme.sel_fg,
                    fallback_scale: 1,
                },
            );
        }

        // 5. Draw floating minimal editor toolbar.
        if toolbar.bounds.intersects(dirty) {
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
                        label,
                        TextStyle {
                            x: sx + swatch_sz + gap,
                            y: rect.y + (rect.h - th) / 2,
                            clip: rect,
                            fg,
                            fallback_scale: 1,
                        },
                    );
                } else {
                    draw_text(
                        &mut self.out_bgra,
                        w,
                        h,
                        self.sub_font.as_mut(),
                        label,
                        TextStyle {
                            x: rect.x + (rect.w - tw) / 2,
                            y: rect.y + (rect.h - th) / 2,
                            clip: rect,
                            fg,
                            fallback_scale: 1,
                        },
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
                &label,
                TextStyle {
                    x: badge.x + (badge.w - tw) / 2,
                    y: badge.y + (badge.h - th) / 2,
                    clip: badge,
                    fg: theme.sel_fg,
                    fallback_scale: 2,
                },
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
            &status,
            TextStyle {
                x: hud.x + pad_x,
                y: hud.y + pad_y,
                clip,
                fg: theme.sel_fg,
                fallback_scale: 2,
            },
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

#[cfg(test)]
mod tests {
    use super::*;
    use x11_overlay::theme::default_dwm_font;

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
