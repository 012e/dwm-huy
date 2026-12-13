//! Pure-Rust anti-aliased arrow pointer annotations and PNG region export.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::Local;
use x11_overlay::geom::Rect;

/// Minimum pointer drag distance (in pixels) to commit an arrow annotation.
pub const MIN_ARROW_LEN_PX: i32 = 6;

/// Default arrow shaft thickness in pixels.
pub const DEFAULT_ARROW_THICKNESS: i32 = 4;

/// Allowed arrow shaft thickness range in pixels.
pub const MIN_ARROW_THICKNESS: i32 = 2;
pub const MAX_ARROW_THICKNESS: i32 = 14;

/// Crisp high-contrast annotation colors (RGB). Red is the default pointer color.
pub const ARROW_PALETTE: [(u8, u8, u8); 5] = [
    (0xFF, 0x3B, 0x30), // Red (default)
    (0xFF, 0x14, 0x93), // DeepPink (dwm accent)
    (0xFF, 0xC1, 0x07), // Amber
    (0x00, 0xD1, 0xFF), // Cyan
    (0x2E, 0xCC, 0x71), // Emerald
];

/// A single arrow pointer annotation in screen-space coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrow {
    pub start: (i32, i32),
    pub end: (i32, i32),
    pub color: (u8, u8, u8),
    pub thickness: i32,
}

impl Arrow {
    /// Create a new arrow annotation with thickness clamped to the supported range.
    pub fn new(start: (i32, i32), end: (i32, i32), color: (u8, u8, u8), thickness: i32) -> Self {
        Self {
            start,
            end,
            color,
            thickness: thickness.clamp(MIN_ARROW_THICKNESS, MAX_ARROW_THICKNESS),
        }
    }

    /// Return `true` when the arrow is long enough to be intentional rather than an accidental click.
    pub fn is_valid(&self) -> bool {
        let dx = (self.end.0 - self.start.0) as i64;
        let dy = (self.end.1 - self.start.1) as i64;
        let min_len = MIN_ARROW_LEN_PX as i64;
        dx * dx + dy * dy >= min_len * min_len
    }

    /// Translate the arrow into region-local coordinates (e.g. for PNG export).
    pub fn translated(&self, dx: i32, dy: i32) -> Self {
        Self {
            start: (self.start.0 + dx, self.start.1 + dy),
            end: (self.end.0 + dx, self.end.1 + dy),
            color: self.color,
            thickness: self.thickness,
        }
    }

    /// Tight pixel bounding box covering the shaft, arrowhead, contrast outline, and AA fringe.
    pub fn bounding_rect(&self) -> Rect {
        let head_len = arrow_head_len(self.thickness, self.length());
        let head_half_w = head_len * 0.50;
        let pad = (head_half_w.max(self.thickness as f32 * 0.5) + 4.0).ceil() as i32;
        let min_x = self.start.0.min(self.end.0) - pad;
        let min_y = self.start.1.min(self.end.1) - pad;
        let max_x = self.start.0.max(self.end.0) + pad;
        let max_y = self.start.1.max(self.end.1) + pad;
        Rect::new(
            min_x,
            min_y,
            (max_x - min_x + 1).max(0),
            (max_y - min_y + 1).max(0),
        )
    }

    fn length(&self) -> f32 {
        let dx = (self.end.0 - self.start.0) as f32;
        let dy = (self.end.1 - self.start.1) as f32;
        dx.hypot(dy)
    }
}

#[inline]
fn arrow_head_len(thickness: i32, len: f32) -> f32 {
    (thickness as f32 * 4.5)
        .clamp(14.0, 48.0)
        .min((len * 0.65).max(1.0))
}

/// Signed distance from point `p` to line segment `a..b`.
#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-6 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

/// Exact signed distance from point `p` to triangle `(a, b, c)` (negative inside).
#[inline]
#[allow(clippy::too_many_arguments)]
fn sd_triangle(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    let e0x = bx - ax;
    let e0y = by - ay;
    let e1x = cx - bx;
    let e1y = cy - by;
    let e2x = ax - cx;
    let e2y = ay - cy;

    let v0x = px - ax;
    let v0y = py - ay;
    let v1x = px - bx;
    let v1y = py - by;
    let v2x = px - cx;
    let v2y = py - cy;

    let dot0 = (v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y).max(1e-6);
    let dot1 = (v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y).max(1e-6);
    let dot2 = (v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y).max(1e-6);

    let pq0x = v0x - e0x * dot0.clamp(0.0, 1.0);
    let pq0y = v0y - e0y * dot0.clamp(0.0, 1.0);
    let pq1x = v1x - e1x * dot1.clamp(0.0, 1.0);
    let pq1y = v1y - e1y * dot1.clamp(0.0, 1.0);
    let pq2x = v2x - e2x * dot2.clamp(0.0, 1.0);
    let pq2y = v2y - e2y * dot2.clamp(0.0, 1.0);

    let d0 = pq0x * pq0x + pq0y * pq0y;
    let d1 = pq1x * pq1x + pq1y * pq1y;
    let d2 = pq2x * pq2x + pq2y * pq2y;

    let s = (e0x * e2y - e0y * e2x).signum();
    let s0 = s * (v0x * e0y - v0y * e0x);
    let s1 = s * (v1x * e1y - v1y * e1x);
    let s2 = s * (v2x * e2y - v2y * e2x);

    let dist = d0.min(d1).min(d2).sqrt();
    let min_s = s0.min(s1).min(s2);
    if min_s > 0.0 { -dist } else { dist }
}

/// Rasterize an anti-aliased arrow with a subtle dark contrast halo onto a canonical BGRA buffer,
/// strictly clipped to `clip`.
pub fn draw_arrow_bgra(buf: &mut [u8], width: i32, height: i32, arrow: Arrow, clip: Rect) {
    let x0 = arrow.start.0 as f32;
    let y0 = arrow.start.1 as f32;
    let x1 = arrow.end.0 as f32;
    let y1 = arrow.end.1 as f32;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }

    let bounds = arrow.bounding_rect();
    let clip = clip.clamp(width, height);
    let rx0 = bounds.x.max(clip.x);
    let ry0 = bounds.y.max(clip.y);
    let rx1 = bounds.right().min(clip.right());
    let ry1 = bounds.bottom().min(clip.bottom());
    if rx1 <= rx0 || ry1 <= ry0 {
        return;
    }

    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;

    let radius = (arrow
        .thickness
        .clamp(MIN_ARROW_THICKNESS, MAX_ARROW_THICKNESS) as f32)
        * 0.5;
    let head_len = arrow_head_len(arrow.thickness, len);
    let head_half_w = head_len * 0.48;

    // Extend the shaft slightly into the arrowhead base to guarantee a seamless join.
    let shaft_len = (len - head_len * 0.72).max(0.0);
    let sx1 = x0 + ux * shaft_len;
    let sy1 = y0 + uy * shaft_len;

    // Arrowhead triangle vertices.
    let bx = x1 - ux * head_len;
    let by = y1 - uy * head_len;
    let lx = bx + nx * head_half_w;
    let ly = by + ny * head_half_w;
    let rx = bx - nx * head_half_w;
    let ry = by - ny * head_half_w;

    let outline_w = 1.25f32;
    let max_perp = head_half_w.max(radius) + outline_w + 1.5;

    let (cr, cg, cb) = (
        arrow.color.0 as f32,
        arrow.color.1 as f32,
        arrow.color.2 as f32,
    );
    let stride = width as usize;

    for py in ry0..ry1 {
        let fy = py as f32 + 0.5;
        let cy = (fy - y0) * ny - x0 * nx;

        // Narrow the horizontal scan span to the perpendicular strip containing the arrow.
        let (span_x0, span_x1) = if nx.abs() > 1e-4 {
            let a = (-max_perp - cy) / nx;
            let b = (max_perp - cy) / nx;
            let lo = (a.min(b).floor() as i32 - 1).max(rx0);
            let hi = (a.max(b).ceil() as i32 + 1).min(rx1);
            (lo, hi)
        } else if cy.abs() <= max_perp {
            (rx0, rx1)
        } else {
            continue;
        };

        if span_x1 <= span_x0 {
            continue;
        }

        let row_base = py as usize * stride;
        for px in span_x0..span_x1 {
            let fx = px as f32 + 0.5;

            let d_shaft = sd_segment(fx, fy, x0, y0, sx1, sy1) - radius;
            let d_head = sd_triangle(fx, fy, x1, y1, lx, ly, rx, ry);
            let d = d_shaft.min(d_head);

            if d >= outline_w + 0.5 {
                continue;
            }

            let fill_a = (0.5 - d).clamp(0.0, 1.0);
            let outer_a = (outline_w + 0.5 - d).clamp(0.0, 1.0);
            if fill_a <= 0.0 && outer_a <= 0.0 {
                continue;
            }

            let idx = (row_base + px as usize) * 4;
            let mut db = buf[idx] as f32;
            let mut dg = buf[idx + 1] as f32;
            let mut dr = buf[idx + 2] as f32;

            // Subtle dark contrast outline behind the arrow fill.
            if outer_a > 0.0 {
                let oa = outer_a * 0.52;
                let inv = 1.0 - oa;
                db *= inv;
                dg *= inv;
                dr *= inv;
            }

            // Anti-aliased arrow color fill on top.
            if fill_a > 0.0 {
                let inv = 1.0 - fill_a;
                db = db * inv + cb * fill_a;
                dg = dg * inv + cg * fill_a;
                dr = dr * inv + cr * fill_a;
            }

            buf[idx] = db.round().clamp(0.0, 255.0) as u8;
            buf[idx + 1] = dg.round().clamp(0.0, 255.0) as u8;
            buf[idx + 2] = dr.round().clamp(0.0, 255.0) as u8;
            buf[idx + 3] = 0xFF;
        }
    }
}

/// Crop `region` from `base_bgra` and render all `arrows` onto a tightly packed BGRA buffer.
fn render_annotated_region_bgra(
    base_bgra: &[u8],
    screen_w: usize,
    screen_h: usize,
    region: Rect,
    arrows: &[Arrow],
) -> Result<(usize, usize, Vec<u8>), String> {
    let r = region.clamp(screen_w as i32, screen_h as i32);
    if r.is_empty() {
        return Err("cannot export empty screenshot region".to_string());
    }

    let rw = r.w as usize;
    let rh = r.h as usize;
    let mut crop_bgra = vec![0u8; rw * rh * 4];

    for row in 0..rh {
        let src_y = r.y as usize + row;
        let src_start = (src_y * screen_w + r.x as usize) * 4;
        let dst_start = row * rw * 4;
        crop_bgra[dst_start..dst_start + rw * 4]
            .copy_from_slice(&base_bgra[src_start..src_start + rw * 4]);
    }

    let local_clip = Rect::new(0, 0, r.w, r.h);
    for arrow in arrows {
        draw_arrow_bgra(
            &mut crop_bgra,
            r.w,
            r.h,
            arrow.translated(-r.x, -r.y),
            local_clip,
        );
    }

    Ok((rw, rh, crop_bgra))
}

/// Crop `region` from `base_bgra`, render all `arrows`, and return tightly packed RGBA pixels
/// (opaque alpha `0xFF`) ready for native clipboard transfer via `arboard::ImageData`.
pub fn render_annotated_region_rgba(
    base_bgra: &[u8],
    screen_w: usize,
    screen_h: usize,
    region: Rect,
    arrows: &[Arrow],
) -> Result<(usize, usize, Vec<u8>), String> {
    let (rw, rh, mut buf) =
        render_annotated_region_bgra(base_bgra, screen_w, screen_h, region, arrows)?;
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 0xFF;
    }
    Ok((rw, rh, buf))
}

/// Crop `region` from `base_bgra`, render all `arrows` cleanly onto the cropped pixels, and
/// encode the result as an RGB PNG byte stream.
pub fn encode_annotated_region_png(
    base_bgra: &[u8],
    screen_w: usize,
    screen_h: usize,
    region: Rect,
    arrows: &[Arrow],
) -> Result<Vec<u8>, String> {
    let (rw, rh, crop_bgra) =
        render_annotated_region_bgra(base_bgra, screen_w, screen_h, region, arrows)?;

    // Convert BGRA -> tightly packed RGB for compact, universally compatible PNG output.
    let mut rgb = Vec::with_capacity(rw * rh * 3);
    for px in crop_bgra.as_chunks::<4>().0 {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, rw as u32, rh as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("failed to write PNG header: {e}"))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| format!("failed to encode PNG data: {e}"))?;
    }
    Ok(out)
}

/// Resolve the default screenshot directory (`override_dir` -> `$XDG_PICTURES_DIR` -> `~/Pictures` -> `$HOME` -> `.`).
pub fn resolve_save_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir.to_path_buf();
    }
    if let Some(xdg) = env::var_os("XDG_PICTURES_DIR") {
        let p = PathBuf::from(xdg);
        if p.is_dir() {
            return p;
        }
    }
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        let pictures = home.join("Pictures");
        if pictures.is_dir() {
            return pictures;
        }
        return home;
    }
    PathBuf::from(".")
}

/// Atomically create a collision-free timestamped PNG file inside `dir` using
/// `OpenOptions::create_new(true)` and write `png_bytes` to it.
pub fn save_unique_screenshot(dir: &Path, png_bytes: &[u8]) -> Result<PathBuf, String> {
    if !dir.as_os_str().is_empty() {
        fs::create_dir_all(dir)
            .map_err(|e| format!("failed to create directory '{}': {e}", dir.display()))?;
    }
    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    for suffix in 0..=999usize {
        let name = if suffix == 0 {
            format!("screenshot-{stamp}.png")
        } else {
            format!("screenshot-{stamp}-{suffix}.png")
        };
        let cand = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&cand) {
            Ok(mut file) => {
                file.write_all(png_bytes)
                    .map_err(|e| format!("failed to save screenshot '{}': {e}", cand.display()))?;
                return Ok(cand);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "failed to create screenshot '{}': {e}",
                    cand.display()
                ));
            }
        }
    }
    Err(format!(
        "failed to allocate unique screenshot filename in '{}' after 1000 attempts",
        dir.display()
    ))
}

/// Write PNG bytes to an explicit `path`, creating parent directories if needed.
pub fn write_png_file(path: &Path, png_bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
    }
    fs::write(path, png_bytes)
        .map_err(|e| format!("failed to save screenshot '{}': {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_draws_colored_shaft_and_head_and_respects_clip() {
        let w = 200;
        let h = 120;
        let mut buf = vec![240u8; w * h * 4];
        let arrow = Arrow::new((30, 60), (150, 60), (255, 0, 0), 4);
        let clip = Rect::new(0, 0, w as i32, h as i32);
        draw_arrow_bgra(&mut buf, w as i32, h as i32, arrow, clip);

        // Midpoint of shaft should be solid red (B=0, G=0, R=255).
        let mid_idx = (60 * w + 90) * 4;
        assert_eq!(buf[mid_idx], 0);
        assert_eq!(buf[mid_idx + 1], 0);
        assert_eq!(buf[mid_idx + 2], 255);

        // Just behind the tip inside the arrowhead should also be red.
        let head_idx = (60 * w + 144) * 4;
        assert_eq!(buf[head_idx + 2], 255);
        assert!(buf[head_idx] < 20);

        // Far corner should remain untouched background.
        let bg_idx = (5 * w + 5) * 4;
        assert_eq!(&buf[bg_idx..bg_idx + 3], &[240, 240, 240]);
    }

    #[test]
    fn arrow_respects_strict_region_clip() {
        let w = 120;
        let h = 120;
        let mut buf = vec![200u8; w * h * 4];
        let arrow = Arrow::new((10, 60), (110, 60), (0, 255, 0), 6);
        let clip = Rect::new(30, 30, 50, 60);
        draw_arrow_bgra(&mut buf, w as i32, h as i32, arrow, clip);

        // Outside clip must remain untouched.
        let left_idx = (60 * w + 15) * 4;
        assert_eq!(&buf[left_idx..left_idx + 3], &[200, 200, 200]);

        // Inside clip along the shaft should be green.
        let in_idx = (60 * w + 55) * 4;
        assert_eq!(buf[in_idx + 1], 255);
        assert_eq!(buf[in_idx + 2], 0);
    }

    #[test]
    fn encode_annotated_region_png_produces_valid_png_with_arrow() {
        let sw = 160usize;
        let sh = 120usize;
        let base = vec![255u8; sw * sh * 4];
        let region = Rect::new(20, 10, 100, 80);
        let arrow = Arrow::new((40, 50), (100, 50), (255, 40, 40), 4);

        let bytes = encode_annotated_region_png(&base, sw, sh, region, &[arrow]).unwrap();
        // Verify PNG magic signature.
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

        // Decode back with `png` to confirm dimensions and arrow pixel presence.
        let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
        let mut reader = decoder.read_info().unwrap();
        let mut decoded = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut decoded).unwrap();
        assert_eq!(info.width, 100);
        assert_eq!(info.height, 80);
        assert_eq!(info.color_type, png::ColorType::Rgb);

        // Local coordinate (50, 40) corresponds to screen (70, 50) on the arrow shaft.
        let px_off = (40 * 100 + 50) * 3;
        assert_eq!(decoded[px_off], 255);
        assert_eq!(decoded[px_off + 1], 40);
        assert_eq!(decoded[px_off + 2], 40);
    }

    #[test]
    fn short_click_is_not_a_valid_arrow() {
        assert!(!Arrow::new((10, 10), (12, 13), ARROW_PALETTE[0], 4).is_valid());
        assert!(Arrow::new((10, 10), (20, 10), ARROW_PALETTE[0], 4).is_valid());
    }

    #[test]
    fn save_unique_screenshot_never_overwrites_existing_files() {
        let dir = env::temp_dir().join(format!("capture-menu-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p1 = save_unique_screenshot(&dir, b"first").unwrap();
        let p2 = save_unique_screenshot(&dir, b"second").unwrap();
        assert_ne!(p1, p2);
        assert_eq!(fs::read(&p1).unwrap(), b"first");
        assert_eq!(fs::read(&p2).unwrap(), b"second");
        let _ = fs::remove_dir_all(&dir);
    }
}
