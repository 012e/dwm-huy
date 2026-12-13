//! TrueType/OpenType font rasterizer (`swash` + `fc-match`) with shared `Arc<Vec<u8>>`
//! font bytes and a 5x7 bitmap fallback renderer.

use std::collections::HashMap;
use std::fs;
use std::process::{Command, Stdio};
use std::sync::Arc;

use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::{Content, Image as GlyphImage};
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef};

use crate::geom::Rect;

/// Text rendering options for [`draw_text`].
#[derive(Debug, Clone, Copy)]
pub struct TextStyle {
    pub x: i32,
    pub y: i32,
    pub clip: Rect,
    pub fg: (u8, u8, u8),
    pub fallback_scale: i32,
}

/// Loaded TrueType/OpenType font face rasterized via `swash`.
///
/// Shares the underlying font file bytes via `Arc<Vec<u8>>` so scaled variants created with
/// [`OverlayFont::with_scale`] do not invoke `fc-match` or read disk a second time.
pub struct OverlayFont {
    data: Arc<Vec<u8>>,
    face_index: u32,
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

/// Parse `:size=N` (points at 96 DPI) or `:pixelsize=N` from a Fontconfig-style font spec.
pub fn parse_px_size(spec: &str) -> f32 {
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

impl OverlayFont {
    /// Resolve and load a Fontconfig-style font spec (e.g. `"Iosevka Nerd Font:size=13.5"`).
    /// Falls back to `"monospace:size=13.5"` if the requested face cannot be opened.
    pub fn load(spec: &str) -> Option<Self> {
        Self::load_scaled(spec, 1.0)
    }

    /// Resolve and load a font spec scaled by `scale`.
    pub fn load_scaled(spec: &str, scale: f32) -> Option<Self> {
        let px_size = (parse_px_size(spec) * scale).max(9.0);
        for cand in [spec, "monospace:size=13.5"] {
            if let Some((path, index)) = fc_match_font(cand)
                && let Ok(bytes) = fs::read(&path)
                && let Some(font) = Self::from_shared_bytes(Arc::new(bytes), index, px_size)
            {
                return Some(font);
            }
        }
        None
    }

    /// Create a scaled variant of this font sharing the same `Arc<Vec<u8>>` font bytes without
    /// invoking `fc-match` or re-reading the font file from disk.
    pub fn with_scale(&self, scale: f32) -> Option<Self> {
        let px_size = (self.px_size * scale).max(9.0);
        Self::from_shared_bytes(Arc::clone(&self.data), self.face_index, px_size)
    }

    /// Construct an `OverlayFont` from shared TrueType/OpenType bytes.
    pub fn from_shared_bytes(data: Arc<Vec<u8>>, face_index: u32, px_size: f32) -> Option<Self> {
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
            face_index,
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

    /// Measure the pixel advance width of `text`.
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
        self.glyph_cache.get(&gid).and_then(Option::as_ref)
    }
}

/// Measure text width using `font` when available, or the 5x7 fallback bitmap font.
pub fn measure_text(font: Option<&mut OverlayFont>, text: &str, fallback_scale: i32) -> i32 {
    if let Some(f) = font {
        f.measure_width(text)
    } else {
        text.chars().count() as i32 * 6 * fallback_scale
    }
}

/// Draw `text` onto a canonical BGRA buffer (`buf_w × buf_h`), using `font` when available
/// and falling back to the built-in 5x7 bitmap font otherwise.
pub fn draw_text(
    buf: &mut [u8],
    buf_w: i32,
    buf_h: i32,
    font: Option<&mut OverlayFont>,
    text: &str,
    style: TextStyle,
) {
    let clip = style.clip.clamp(buf_w, buf_h);
    if clip.is_empty() {
        return;
    }
    let Some(font) = font else {
        draw_bitmap_text(
            buf,
            buf_w,
            style.x,
            style.y,
            clip,
            text,
            style.fg,
            style.fallback_scale,
        );
        return;
    };

    let baseline = style.y + font.ascent;
    let mut pen_x = style.x as f32;
    let (fr, fg_c, fb) = (style.fg.0 as u16, style.fg.1 as u16, style.fg.2 as u16);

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

            let sx0 = (clip.x - gx0).max(0);
            let sy0 = (clip.y - gy0).max(0);
            let sx1 = (clip.right() - gx0).min(gw);
            let sy1 = (clip.bottom() - gy0).min(gh);

            match img.content {
                Content::Mask => {
                    for gy in sy0..sy1 {
                        let py = gy0 + gy;
                        let row_off = py as usize * buf_w as usize;
                        let g_row = gy as usize * gw as usize;
                        for gx in sx0..sx1 {
                            let alpha = img.data[g_row + gx as usize] as u16;
                            if alpha == 0 {
                                continue;
                            }
                            let idx = (row_off + (gx0 + gx) as usize) * 4;
                            if alpha == 255 {
                                buf[idx] = style.fg.2;
                                buf[idx + 1] = style.fg.1;
                                buf[idx + 2] = style.fg.0;
                                buf[idx + 3] = 0xFF;
                            } else {
                                let inv = 255 - alpha;
                                buf[idx] = ((buf[idx] as u16 * inv + fb * alpha + 127) / 255) as u8;
                                buf[idx + 1] =
                                    ((buf[idx + 1] as u16 * inv + fg_c * alpha + 127) / 255) as u8;
                                buf[idx + 2] =
                                    ((buf[idx + 2] as u16 * inv + fr * alpha + 127) / 255) as u8;
                                buf[idx + 3] = 0xFF;
                            }
                        }
                    }
                }
                Content::Color => {
                    for gy in sy0..sy1 {
                        let py = gy0 + gy;
                        let row_off = py as usize * buf_w as usize;
                        let g_row = gy as usize * gw as usize;
                        for gx in sx0..sx1 {
                            let si = (g_row + gx as usize) * 4;
                            let alpha = img.data[si + 3] as u16;
                            if alpha == 0 {
                                continue;
                            }
                            let inv = 255 - alpha;
                            let idx = (row_off + (gx0 + gx) as usize) * 4;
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
    let scale = scale.max(1);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_px_size_handles_pt_and_pixelsize() {
        assert!((parse_px_size("monospace:size=12") - 16.0).abs() < 1e-3);
        assert!((parse_px_size("monospace:pixelsize=20") - 20.0).abs() < 1e-3);
    }

    #[test]
    fn fallback_bitmap_draws_non_empty_pixels() {
        let mut buf = vec![0u8; 64 * 32 * 4];
        draw_text(
            &mut buf,
            64,
            32,
            None,
            "OK",
            TextStyle {
                x: 4,
                y: 4,
                clip: Rect::new(0, 0, 64, 32),
                fg: (255, 128, 64),
                fallback_scale: 2,
            },
        );
        let painted = buf
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[2] == 255 && px[1] == 128 && px[0] == 64)
            .count();
        assert!(painted > 10);
    }

    #[test]
    fn with_scale_shares_font_bytes() {
        if let Some(font) = OverlayFont::load("monospace:size=14") {
            let sub = font.with_scale(0.75).expect("scaled variant");
            assert!(Arc::ptr_eq(&font.data, &sub.data));
            assert!(sub.height <= font.height);
        }
    }
}
