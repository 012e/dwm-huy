//! Layer 2: Cross-platform pure-Rust software renderer (`Canvas`, `FontEngine`, `scene`).
//!
//! Renders into a `0x00RRGGBB` pixel buffer (`[B, G, R, 0]` on little-endian), which blits
//! natively to both X11 (`XPutImage`) and Win32 (`SetDIBitsToDevice` top-down DIB).

pub mod font;
pub mod scene;

use crate::core::config::RgbColor;

/// Software 32-bit `0x00RRGGBB` framebuffer.
#[derive(Debug, Clone)]
pub struct Canvas {
    w: u32,
    h: u32,
    pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Self {
        let len = (w as usize).saturating_mul(h as usize);
        Self {
            w,
            h,
            pixels: vec![0; len],
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if self.w == w && self.h == h {
            return;
        }
        self.w = w;
        self.h = h;
        self.pixels
            .resize((w as usize).saturating_mul(h as usize), 0);
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.w
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.h
    }

    #[inline]
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// Fill a rectangle `[x, x + w) x [y, y + h)` clipped to canvas bounds.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: RgbColor) {
        if w == 0 || h == 0 || self.w == 0 || self.h == 0 {
            return;
        }
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        let x1 = (x as i64 + w as i64).clamp(0, self.w as i64) as u32;
        let y1 = (y as i64 + h as i64).clamp(0, self.h as i64) as u32;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let px = color.to_xrgb();
        let stride = self.w as usize;
        for row in y0..y1 {
            let start = row as usize * stride + x0 as usize;
            let end = row as usize * stride + x1 as usize;
            self.pixels[start..end].fill(px);
        }
    }

    /// Draw a solid border frame of `thickness` pixels along the inner edge of the canvas.
    pub fn draw_border_frame(&mut self, thickness: u32, color: RgbColor) {
        if thickness == 0 || self.w == 0 || self.h == 0 {
            return;
        }
        let t = thickness.min(self.w).min(self.h);
        // Top
        self.fill_rect(0, 0, self.w, t, color);
        // Bottom
        self.fill_rect(0, (self.h - t) as i32, self.w, t, color);
        // Left
        self.fill_rect(0, 0, t, self.h, color);
        // Right
        self.fill_rect((self.w - t) as i32, 0, t, self.h, color);
    }

    /// Alpha-blend an 8-bit coverage mask onto the canvas, clipped to `clip_rect`.
    #[allow(clippy::too_many_arguments)]
    pub fn blend_mask(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        mask: &[u8],
        fg: RgbColor,
        clip_x0: i32,
        clip_y0: i32,
        clip_x1: i32,
        clip_y1: i32,
    ) {
        let cx0 = clip_x0.max(0);
        let cy0 = clip_y0.max(0);
        let cx1 = clip_x1.min(self.w as i32);
        let cy1 = clip_y1.min(self.h as i32);
        if cx0 >= cx1 || cy0 >= cy1 || src_w == 0 || src_h == 0 {
            return;
        }

        let stride = self.w as usize;
        for sy in 0..src_h as i32 {
            let py = dst_y + sy;
            if py < cy0 || py >= cy1 {
                continue;
            }
            let row_off = py as usize * stride;
            let mask_row = sy as usize * src_w as usize;
            for sx in 0..src_w as i32 {
                let px = dst_x + sx;
                if px < cx0 || px >= cx1 {
                    continue;
                }
                let a = mask[mask_row + sx as usize] as u32;
                if a == 0 {
                    continue;
                }
                let idx = row_off + px as usize;
                if a == 255 {
                    self.pixels[idx] = fg.to_xrgb();
                } else {
                    let bg = self.pixels[idx];
                    let br = (bg >> 16) & 0xFF;
                    let bg_c = (bg >> 8) & 0xFF;
                    let bb = bg & 0xFF;
                    let inv = 255 - a;
                    let r = (fg.r as u32 * a + br * inv + 127) / 255;
                    let g = (fg.g as u32 * a + bg_c * inv + 127) / 255;
                    let b = (fg.b as u32 * a + bb * inv + 127) / 255;
                    self.pixels[idx] = (r << 16) | (g << 8) | b;
                }
            }
        }
    }

    /// Alpha-blend a 4-byte-per-pixel RGBA bitmap (e.g. color emoji) onto the canvas.
    #[allow(clippy::too_many_arguments)]
    pub fn blend_rgba(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        rgba: &[u8],
        clip_x0: i32,
        clip_y0: i32,
        clip_x1: i32,
        clip_y1: i32,
    ) {
        let cx0 = clip_x0.max(0);
        let cy0 = clip_y0.max(0);
        let cx1 = clip_x1.min(self.w as i32);
        let cy1 = clip_y1.min(self.h as i32);
        if cx0 >= cx1 || cy0 >= cy1 || src_w == 0 || src_h == 0 {
            return;
        }

        let stride = self.w as usize;
        for sy in 0..src_h as i32 {
            let py = dst_y + sy;
            if py < cy0 || py >= cy1 {
                continue;
            }
            let row_off = py as usize * stride;
            let src_row = sy as usize * src_w as usize * 4;
            for sx in 0..src_w as i32 {
                let px = dst_x + sx;
                if px < cx0 || px >= cx1 {
                    continue;
                }
                let off = src_row + sx as usize * 4;
                let sr = rgba[off] as u32;
                let sg = rgba[off + 1] as u32;
                let sb = rgba[off + 2] as u32;
                let a = rgba[off + 3] as u32;
                if a == 0 {
                    continue;
                }
                let idx = row_off + px as usize;
                if a == 255 {
                    self.pixels[idx] = (sr << 16) | (sg << 8) | sb;
                } else {
                    let bg = self.pixels[idx];
                    let br = (bg >> 16) & 0xFF;
                    let bg_c = (bg >> 8) & 0xFF;
                    let bb = bg & 0xFF;
                    let inv = 255 - a;
                    let r = (sr * a + br * inv + 127) / 255;
                    let g = (sg * a + bg_c * inv + 127) / 255;
                    let b = (sb * a + bb * inv + 127) / 255;
                    self.pixels[idx] = (r << 16) | (g << 8) | b;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_rect_and_border_clip_safely() {
        let mut c = Canvas::new(10, 10);
        c.fill_rect(-5, -5, 20, 20, RgbColor::new(0x10, 0x20, 0x30));
        assert!(c.pixels().iter().all(|&p| p == 0x0010_2030));

        c.draw_border_frame(2, RgbColor::new(0xff, 0x00, 0x00));
        assert_eq!(c.pixels()[0], 0x00ff_0000);
        assert_eq!(c.pixels()[5 * 10 + 5], 0x0010_2030);
    }
}
