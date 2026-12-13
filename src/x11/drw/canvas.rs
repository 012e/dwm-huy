//! Software RGB canvas for antialiased glyph blending and X11 `PutImage` upload.

use swash::scale::ScaleContext;
use swash::scale::image::Content;
use x11rb::connection::RequestConnection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};
use x11rb::rust_connection::RustConnection;

use super::visual::VisualFormat;
use super::{Fnt, RgbColor};
use crate::util::utf8_decode;

/// Software RGB canvas for antialiased glyph blending before a single `put_image` upload.
pub(super) struct TextCanvas {
    pub(super) origin_x: i32,
    pub(super) origin_y: i32,
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) pixels: Vec<[u8; 3]>,
    pub(super) dirty_min_x: usize,
    pub(super) dirty_max_x: usize,
}

impl TextCanvas {
    pub(super) fn new(
        origin_x: i32,
        origin_y: i32,
        width: usize,
        height: usize,
        bg: RgbColor,
    ) -> Self {
        Self {
            origin_x,
            origin_y,
            width,
            height,
            pixels: vec![[bg.r, bg.g, bg.b]; width.saturating_mul(height)],
            dirty_min_x: width,
            dirty_max_x: 0,
        }
    }

    #[inline]
    pub(super) fn blend_pixel(&mut self, px: i32, py: i32, r: u8, g: u8, b: u8, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let lx = px - self.origin_x;
        let ly = py - self.origin_y;
        if lx < 0 || ly < 0 {
            return;
        }
        let (lx, ly) = (lx as usize, ly as usize);
        if lx >= self.width || ly >= self.height {
            return;
        }
        if lx < self.dirty_min_x {
            self.dirty_min_x = lx;
        }
        if lx + 1 > self.dirty_max_x {
            self.dirty_max_x = lx + 1;
        }
        let idx = ly * self.width + lx;
        let dst = &mut self.pixels[idx];
        if alpha == 255 {
            *dst = [r, g, b];
        } else {
            let a = u16::from(alpha);
            let inv = 255 - a;
            dst[0] = ((u16::from(r) * a + u16::from(dst[0]) * inv + 127) / 255) as u8;
            dst[1] = ((u16::from(g) * a + u16::from(dst[1]) * inv + 127) / 255) as u8;
            dst[2] = ((u16::from(b) * a + u16::from(dst[2]) * inv + 127) / 255) as u8;
        }
    }

    /// Rasterize and alpha-blend a run of UTF-8 bytes onto `self`.
    pub(super) fn render_run(
        &mut self,
        scale_ctx: &mut ScaleContext,
        font: &mut Fnt,
        fg: RgbColor,
        start_x: i32,
        baseline_y: i32,
        bytes: &[u8],
    ) {
        let mut pen_x = start_x as f32;
        let mut pos = 0usize;
        while pos < bytes.len() {
            let (cp, step, _) = utf8_decode(bytes, pos);
            if step == 0 {
                break;
            }
            let (gid, adv) = font.lookup_cp(cp);
            if let Some(image) = font.render_glyph(scale_ctx, gid) {
                let gx = pen_x.round() as i32 + image.placement.left;
                let gy = baseline_y - image.placement.top;
                let gw = image.placement.width as usize;
                let gh = image.placement.height as usize;

                match image.content {
                    Content::Mask => {
                        for row in 0..gh {
                            for col in 0..gw {
                                let a = image.data[row * gw + col];
                                self.blend_pixel(
                                    gx + col as i32,
                                    gy + row as i32,
                                    fg.r,
                                    fg.g,
                                    fg.b,
                                    a,
                                );
                            }
                        }
                    }
                    Content::Color => {
                        for row in 0..gh {
                            for col in 0..gw {
                                let base = (row * gw + col) * 4;
                                if base + 3 < image.data.len() {
                                    self.blend_pixel(
                                        gx + col as i32,
                                        gy + row as i32,
                                        image.data[base],
                                        image.data[base + 1],
                                        image.data[base + 2],
                                        image.data[base + 3],
                                    );
                                }
                            }
                        }
                    }
                    Content::SubpixelMask => {
                        for row in 0..gh {
                            for col in 0..gw {
                                let base = (row * gw + col) * 4;
                                if base + 2 < image.data.len() {
                                    let a = ((u16::from(image.data[base])
                                        + u16::from(image.data[base + 1])
                                        + u16::from(image.data[base + 2]))
                                        / 3) as u8;
                                    self.blend_pixel(
                                        gx + col as i32,
                                        gy + row as i32,
                                        fg.r,
                                        fg.g,
                                        fg.b,
                                        a,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            pen_x += adv;
            pos += step;
        }
    }

    /// Upload the dirty horizontal span of `self` to `drawable` via `PutImage`.
    pub(super) fn upload(
        &self,
        conn: &RustConnection,
        visual: &VisualFormat,
        drawable: u32,
        gc: u32,
    ) {
        if self.dirty_min_x >= self.dirty_max_x || self.height == 0 || drawable == 0 || gc == 0 {
            return;
        }
        let dirty_x0 = self.dirty_min_x;
        let dirty_w = self.dirty_max_x - dirty_x0;
        let bpp = visual.bytes_per_pixel();
        let row_bytes = dirty_w * bpp;
        if row_bytes == 0 {
            return;
        }
        // Keep each PutImage request well below the X11 server's max request size.
        let max_req = conn
            .maximum_request_bytes()
            .saturating_sub(64)
            .max(row_bytes);
        let max_rows = (max_req / row_bytes).max(1);

        let mut start_row = 0usize;
        while start_row < self.height {
            let chunk_rows = (self.height - start_row).min(max_rows);
            let mut raw = vec![0u8; chunk_rows * row_bytes];
            for r in 0..chunk_rows {
                let src_row = start_row + r;
                for c in 0..dirty_w {
                    let [red, green, blue] = self.pixels[src_row * self.width + dirty_x0 + c];
                    let px = visual.encode_rgb(red, green, blue);
                    let off = (r * dirty_w + c) * bpp;
                    visual.write_pixel(&mut raw[off..off + bpp], px);
                }
            }
            let _ = conn.put_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                gc,
                dirty_w as u16,
                chunk_rows as u16,
                (self.origin_x + dirty_x0 as i32) as i16,
                (self.origin_y + start_row as i32) as i16,
                0,
                visual.depth,
                &raw,
            );
            start_row += chunk_rows;
        }
    }
}
