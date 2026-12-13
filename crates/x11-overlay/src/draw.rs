//! Low-level BGRA software drawing primitives (`[B, G, R, A]` layout).

use crate::geom::Rect;

/// Fill `rect` with an opaque `(r, g, b)` color.
pub fn fill_solid(buf: &mut [u8], w: i32, h: i32, rect: Rect, color: (u8, u8, u8)) {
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

/// Alpha-blend `(r, g, b)` with `alpha` (`0..=255`) over `rect`.
pub fn blend_rect(buf: &mut [u8], w: i32, h: i32, rect: Rect, color: (u8, u8, u8), alpha: u8) {
    blend_rect_clipped(buf, w, h, rect, Rect::new(0, 0, w, h), color, alpha);
}

/// Alpha-blend `(r, g, b)` with `alpha` (`0..=255`) over `rect ∩ clip`.
pub fn blend_rect_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    rect: Rect,
    clip: Rect,
    color: (u8, u8, u8),
    alpha: u8,
) {
    let r = rect.intersect(clip).clamp(w, h);
    if r.is_empty() || alpha == 0 {
        return;
    }
    if alpha == 255 {
        fill_solid(buf, w, h, r, color);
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

/// Stroke an opaque border of `thickness` pixels inside `rect`.
pub fn stroke_rect(
    buf: &mut [u8],
    w: i32,
    h: i32,
    rect: Rect,
    thickness: i32,
    color: (u8, u8, u8),
) {
    stroke_rect_clipped(buf, w, h, rect, thickness, color, Rect::new(0, 0, w, h));
}

/// Stroke an opaque border of `thickness` pixels inside `rect`, clipped to `clip`.
pub fn stroke_rect_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    rect: Rect,
    thickness: i32,
    color: (u8, u8, u8),
    clip: Rect,
) {
    stroke_rect_alpha_clipped(buf, w, h, rect, thickness, color, 255, clip);
}

/// Stroke an alpha-blended border of `thickness` pixels inside `rect`, clipped to `clip`.
#[allow(clippy::too_many_arguments)]
pub fn stroke_rect_alpha_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    rect: Rect,
    thickness: i32,
    color: (u8, u8, u8),
    alpha: u8,
    clip: Rect,
) {
    if rect.is_empty() || thickness <= 0 || alpha == 0 {
        return;
    }
    let t = thickness.min(rect.w).min(rect.h);
    let edges = [
        Rect::new(rect.x, rect.y, rect.w, t),
        Rect::new(rect.x, rect.bottom() - t, rect.w, t),
        Rect::new(rect.x, rect.y + t, t, (rect.h - 2 * t).max(0)),
        Rect::new(rect.right() - t, rect.y + t, t, (rect.h - 2 * t).max(0)),
    ];
    for edge in edges {
        blend_rect_clipped(buf, w, h, edge, clip, color, alpha);
    }
}
