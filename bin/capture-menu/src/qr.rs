//! Fast full-screen multi-QR code detector using pure-Rust `rqrr` (full-frame + overlapping
//! tiled adaptive and fixed-threshold passes, normal + inverted).

use std::thread;

use x11_overlay::geom::Rect;

/// Target tile dimensions for overlapping local scans. Keeping tiles near ~640×540 both
/// prevents `rqrr`'s global capstone matcher from pairing finder patterns across distant
/// QR codes on crowded screens and keeps its `w / 8` adaptive threshold window local (~80px)
/// so small QR codes surrounded by dark UI aren't washed out.
const TILE_TARGET_W: usize = 640;
const TILE_TARGET_H: usize = 540;

/// Fixed luma threshold for normal (dark-on-light) QR codes; catches colored (e.g. magenta,
/// blue, green) and sharply anti-aliased small QR codes whose modules sit below ~160 luma.
const FIXED_LIGHT_THRESH: u8 = 160;
/// Mirror fixed luma threshold for inverted (light-on-dark) QR codes (`255 - 160 = 95`).
const FIXED_DARK_THRESH: u8 = 255 - FIXED_LIGHT_THRESH;

/// A detected QR code on screen along with its decoded UTF-8 payload and bounding geometry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCodeMatch {
    pub text: String,
    pub rect: Rect,
}

/// Convert canonical `[B, G, R, A]` pixels to 8-bit grayscale luma.
pub fn bgra_to_luma(bgra: &[u8], width: usize, height: usize) -> Vec<u8> {
    let expected = width.saturating_mul(height);
    let mut luma = Vec::with_capacity(expected);
    for px in bgra.as_chunks::<4>().0.iter().take(expected) {
        let b = px[0] as u32;
        let g = px[1] as u32;
        let r = px[2] as u32;
        luma.push(((29 * b + 150 * g + 77 * r) >> 8) as u8);
    }
    luma
}

fn rect_from_points(points: &[(i32, i32)], max_w: i32, max_h: i32) -> Rect {
    if points.is_empty() {
        return Rect::default();
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for &(x, y) in points {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Rect::new(min_x, min_y, (max_x - min_x).max(1), (max_y - min_y).max(1)).clamp(max_w, max_h)
}

#[derive(Clone, Copy)]
struct LumaPlane<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

#[derive(Clone, Copy)]
struct Tile {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

fn collect_rqrr_grids<G: rqrr::BitGrid>(
    grids: Vec<rqrr::Grid<G>>,
    tile: Tile,
    plane: LumaPlane<'_>,
    out: &mut Vec<QrCodeMatch>,
) {
    let ox = tile.x as i32;
    let oy = tile.y as i32;
    let max_w = plane.width as i32;
    let max_h = plane.height as i32;
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            if content.is_empty() {
                continue;
            }
            let pts: [(i32, i32); 4] = grid.bounds.map(|p| (p.x + ox, p.y + oy));
            let rect = rect_from_points(&pts, max_w, max_h);
            if !rect.is_empty() {
                out.push(QrCodeMatch {
                    text: content,
                    rect,
                });
            }
        }
    }
}

fn scan_tile_rqrr_greyscale(
    plane: LumaPlane<'_>,
    tile: Tile,
    invert: bool,
    out: &mut Vec<QrCodeMatch>,
) {
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(tile.w, tile.h, |x, y| {
        let v = plane.data[(tile.y + y) * plane.width + (tile.x + x)];
        if invert { 255 - v } else { v }
    });
    collect_rqrr_grids(img.detect_grids(), tile, plane, out);
}

fn scan_tile_rqrr_threshold(
    plane: LumaPlane<'_>,
    tile: Tile,
    invert: bool,
    out: &mut Vec<QrCodeMatch>,
) {
    let mut img = rqrr::PreparedImage::prepare_from_bitmap(tile.w, tile.h, |x, y| {
        let v = plane.data[(tile.y + y) * plane.width + (tile.x + x)];
        if invert {
            v > FIXED_DARK_THRESH
        } else {
            v < FIXED_LIGHT_THRESH
        }
    });
    collect_rqrr_grids(img.detect_grids(), tile, plane, out);
}

/// Generate overlapping tiles covering `width × height` with 50% stride so any QR code
/// smaller than half a tile fits completely inside at least one tile.
fn overlapping_tiles(width: usize, height: usize) -> Vec<Tile> {
    if width <= TILE_TARGET_W && height <= TILE_TARGET_H {
        return Vec::new();
    }
    let cols = width.div_ceil(TILE_TARGET_W).max(1);
    let rows = height.div_ceil(TILE_TARGET_H).max(1);
    let tw = (width / cols).max(1);
    let th = (height / rows).max(1);
    let step_x = (tw / 2).max(1);
    let step_y = (th / 2).max(1);

    let mut tiles = Vec::new();
    let mut ty = 0usize;
    loop {
        let mut tx = 0usize;
        loop {
            tiles.push(Tile {
                x: tx,
                y: ty,
                w: tw,
                h: th,
            });
            if tx + tw >= width {
                break;
            }
            tx = (tx + step_x).min(width - tw);
        }
        if ty + th >= height {
            break;
        }
        ty = (ty + step_y).min(height - th);
    }
    tiles
}

/// Deduplicate overlapping QR detections (e.g. across full-frame, tiled, and inverted
/// passes) and sort in natural reading order (top-to-bottom row bands, left-to-right within a band).
pub fn dedup_and_sort_qr(mut matches: Vec<QrCodeMatch>) -> Vec<QrCodeMatch> {
    let mut kept: Vec<QrCodeMatch> = Vec::with_capacity(matches.len());
    for cand in matches.drain(..) {
        let (cx, cy) = cand.rect.center();
        let dup = kept.iter().any(|k| {
            let (kx, ky) = k.rect.center();
            let overlap = k.rect.iou(cand.rect) >= 0.35
                || k.rect.contains(cx, cy)
                || cand.rect.contains(kx, ky);
            overlap && k.text == cand.text
        });
        if !dup {
            kept.push(cand);
        }
    }

    // Sort top-to-bottom by center Y first (strict weak ordering), then group adjacent entries
    // into horizontal row bands and sort each band left-to-right.
    kept.sort_by_key(|m| {
        let (cx, cy) = m.rect.center();
        (cy, cx)
    });

    let mut start = 0;
    while start < kept.len() {
        let mut end = start + 1;
        let mut band_y_sum = kept[start].rect.center().1 as i64;
        let mut band_min_h = kept[start].rect.h;
        while end < kept.len() {
            let band_y = (band_y_sum / (end - start) as i64) as i32;
            let cand_y = kept[end].rect.center().1;
            let row_tol = band_min_h.min(kept[end].rect.h) / 2;
            if (cand_y - band_y).abs() <= row_tol {
                band_y_sum += cand_y as i64;
                band_min_h = band_min_h.min(kept[end].rect.h);
                end += 1;
            } else {
                break;
            }
        }
        kept[start..end].sort_by_key(|m| {
            let (cx, cy) = m.rect.center();
            (cx, cy)
        });
        start = end;
    }
    kept
}

/// Pure-Rust multi-pass `rqrr` scan on an 8-bit luma plane (full-frame + overlapping tiles,
/// adaptive grayscale + fixed threshold, normal + inverted), executed in parallel.
fn scan_luma_rqrr_multi(luma: &[u8], width: usize, height: usize) -> Vec<QrCodeMatch> {
    if width == 0 || height == 0 || luma.len() < width * height {
        return Vec::new();
    }
    let plane = LumaPlane {
        data: luma,
        width,
        height,
    };
    let full_tile = Tile {
        x: 0,
        y: 0,
        w: width,
        h: height,
    };
    let tiles = overlapping_tiles(width, height);

    thread::scope(|s| {
        let h_full = s.spawn(|| {
            let mut out = Vec::new();
            scan_tile_rqrr_greyscale(plane, full_tile, false, &mut out);
            scan_tile_rqrr_greyscale(plane, full_tile, true, &mut out);
            out
        });

        let h_tiles_norm = s.spawn(|| {
            let mut out = Vec::new();
            for &tile in &tiles {
                scan_tile_rqrr_greyscale(plane, tile, false, &mut out);
            }
            out
        });

        let h_tiles_inv = s.spawn(|| {
            let mut out = Vec::new();
            for &tile in &tiles {
                scan_tile_rqrr_greyscale(plane, tile, true, &mut out);
            }
            out
        });

        let h_thresh_norm = s.spawn(|| {
            let mut out = Vec::new();
            if tiles.is_empty() {
                scan_tile_rqrr_threshold(plane, full_tile, false, &mut out);
            } else {
                for &tile in &tiles {
                    scan_tile_rqrr_threshold(plane, tile, false, &mut out);
                }
            }
            out
        });

        let h_thresh_inv = s.spawn(|| {
            let mut out = Vec::new();
            if tiles.is_empty() {
                scan_tile_rqrr_threshold(plane, full_tile, true, &mut out);
            } else {
                for &tile in &tiles {
                    scan_tile_rqrr_threshold(plane, tile, true, &mut out);
                }
            }
            out
        });

        let mut combined = h_full.join().unwrap_or_default();
        combined.extend(h_tiles_norm.join().unwrap_or_default());
        combined.extend(h_tiles_inv.join().unwrap_or_default());
        combined.extend(h_thresh_norm.join().unwrap_or_default());
        combined.extend(h_thresh_inv.join().unwrap_or_default());
        combined
    })
}

/// Detect all QR codes in a canonical BGRA framebuffer by running multi-pass `rqrr`
/// (full-frame + overlapping tiled adaptive and fixed-threshold passes, normal + inverted)
/// then merging and deduplicating all hits.
pub fn scan_bgra_qr(bgra: &[u8], width: usize, height: usize) -> Vec<QrCodeMatch> {
    if width == 0 || height == 0 || bgra.len() < width * height * 4 {
        return Vec::new();
    }
    let luma = bgra_to_luma(bgra, width, height);
    dedup_and_sort_qr(scan_luma_rqrr_multi(&luma, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::QrCode;

    /// Render a real QR code onto a BGRA canvas at `(ox, oy)` with module scale `scale` pixels
    /// and explicit `(fg_bgra, bg_bgra)` colors.
    #[allow(clippy::too_many_arguments)]
    fn draw_colored_qr_onto_bgra(
        buf: &mut [u8],
        canvas_w: usize,
        ox: usize,
        oy: usize,
        scale: usize,
        quiet: usize,
        payload: &str,
        fg: [u8; 3],
        bg: [u8; 3],
    ) {
        let code = QrCode::new(payload.as_bytes()).expect("valid QR payload");
        let dim = code.width();
        let total = dim + quiet * 2;

        for my in 0..total {
            for mx in 0..total {
                let is_dark = mx >= quiet
                    && my >= quiet
                    && mx < quiet + dim
                    && my < quiet + dim
                    && matches!(code[(mx - quiet, my - quiet)], qrcode::Color::Dark);
                let col = if is_dark { fg } else { bg };
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = ox + mx * scale + dx;
                        let y = oy + my * scale + dy;
                        let idx = (y * canvas_w + x) * 4;
                        buf[idx] = col[0];
                        buf[idx + 1] = col[1];
                        buf[idx + 2] = col[2];
                        buf[idx + 3] = 255;
                    }
                }
            }
        }
    }

    /// Render a real QR code onto a BGRA canvas at `(ox, oy)` with module scale `scale` pixels.
    fn draw_qr_onto_bgra(
        buf: &mut [u8],
        canvas_w: usize,
        ox: usize,
        oy: usize,
        scale: usize,
        payload: &str,
        invert: bool,
    ) {
        let bg = if invert {
            [20, 20, 20]
        } else {
            [250, 250, 250]
        };
        let fg = if invert {
            [245, 245, 245]
        } else {
            [10, 10, 10]
        };
        draw_colored_qr_onto_bgra(buf, canvas_w, ox, oy, scale, 4, payload, fg, bg);
    }

    #[test]
    fn blank_screen_finds_zero_qr_codes() {
        let bgra = vec![40u8; 320 * 240 * 4];
        let found = scan_bgra_qr(&bgra, 320, 240);
        assert!(found.is_empty());
    }

    #[test]
    fn single_qr_code_detected_light_and_dark_mode() {
        for invert in [false, true] {
            let w = 400usize;
            let h = 400usize;
            let mut bgra = vec![128u8; w * h * 4];
            draw_qr_onto_bgra(
                &mut bgra,
                w,
                60,
                70,
                5,
                "https://example.com/hello-qr",
                invert,
            );
            let found = scan_bgra_qr(&bgra, w, h);
            assert_eq!(found.len(), 1, "invert={invert} should find 1 QR");
            assert_eq!(found[0].text, "https://example.com/hello-qr");
            assert!(found[0].rect.x >= 50 && found[0].rect.y >= 60);
        }
    }

    #[test]
    fn multiple_qr_codes_detected_and_sorted_in_reading_order() {
        let w = 800usize;
        let h = 600usize;
        let mut bgra = vec![180u8; w * h * 4];
        // Draw bottom-right first, then top-right, then top-left; expect reading order output.
        draw_qr_onto_bgra(&mut bgra, w, 460, 340, 4, "qr-three-bottom", false);
        draw_qr_onto_bgra(&mut bgra, w, 460, 40, 4, "qr-two-top-right", true);
        draw_qr_onto_bgra(&mut bgra, w, 40, 40, 4, "qr-one-top-left", false);

        let found = scan_bgra_qr(&bgra, w, h);
        let texts: Vec<&str> = found.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["qr-one-top-left", "qr-two-top-right", "qr-three-bottom"]
        );
    }

    #[test]
    fn crowded_1080p_screen_detects_all_mixed_size_and_colored_qr_codes() {
        let w = 1920usize;
        let h = 1080usize;
        // Dark-mode browser background (#202124)
        let mut bgra = vec![34u8; w * h * 4];
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }

        // Large left card QR (previously missed when full-frame rqrr paired capstones across QRs)
        draw_qr_onto_bgra(
            &mut bgra,
            w,
            50,
            560,
            9,
            "https://left.example/large",
            false,
        );
        // Large center-left QR
        draw_qr_onto_bgra(
            &mut bgra,
            w,
            420,
            410,
            9,
            "https://center.example/large",
            false,
        );
        // Small magenta/colored QR surrounded by dark UI (previously washed out by w/8 luma avg)
        draw_colored_qr_onto_bgra(
            &mut bgra,
            w,
            960,
            435,
            2,
            2,
            "https://colored.example/magenta",
            [130, 35, 195], // BGRA magenta
            [250, 250, 250],
        );
        // Small top-row chip QR
        draw_colored_qr_onto_bgra(
            &mut bgra,
            w,
            1255,
            285,
            2,
            2,
            "https://chip.example/small",
            [20, 20, 20],
            [250, 250, 250],
        );
        // Medium inverted dark-mode QR
        draw_qr_onto_bgra(
            &mut bgra,
            w,
            1340,
            450,
            3,
            "https://right.example/dark",
            true,
        );
        // Medium bottom-right QR
        draw_qr_onto_bgra(
            &mut bgra,
            w,
            1250,
            810,
            4,
            "https://bottom.example/phone",
            false,
        );

        // Verify pure-Rust multi-pass rqrr finds every single QR code.
        let luma = bgra_to_luma(&bgra, w, h);
        let rqrr_only = dedup_and_sort_qr(scan_luma_rqrr_multi(&luma, w, h));
        let mut rqrr_texts: Vec<&str> = rqrr_only.iter().map(|m| m.text.as_str()).collect();
        rqrr_texts.sort_unstable();
        let mut expected = vec![
            "https://bottom.example/phone",
            "https://center.example/large",
            "https://chip.example/small",
            "https://colored.example/magenta",
            "https://left.example/large",
            "https://right.example/dark",
        ];
        expected.sort_unstable();
        assert_eq!(rqrr_texts, expected);

        // Verify full scan_bgra_qr (rqrr) also returns all 6 cleanly deduplicated.
        let full = scan_bgra_qr(&bgra, w, h);
        let mut full_texts: Vec<&str> = full.iter().map(|m| m.text.as_str()).collect();
        full_texts.sort_unstable();
        assert_eq!(full_texts, expected);
    }

    #[test]
    fn dedup_and_sort_preserves_distinct_same_payload_and_handles_mixed_heights() {
        let matches = vec![
            QrCodeMatch {
                text: "https://same.test".into(),
                rect: Rect::new(1260, 830, 100, 100),
            },
            QrCodeMatch {
                text: "https://tall.test".into(),
                rect: Rect::new(60, 590, 300, 300),
            },
            QrCodeMatch {
                text: "https://same.test".into(),
                rect: Rect::new(1360, 460, 80, 80),
            },
            // Overlapping duplicate of the top-right same.test QR code
            QrCodeMatch {
                text: "https://same.test".into(),
                rect: Rect::new(1362, 462, 78, 78),
            },
            QrCodeMatch {
                text: "https://mid.test".into(),
                rect: Rect::new(430, 430, 290, 290),
            },
        ];

        let out = dedup_and_sort_qr(matches);
        assert_eq!(out.len(), 4);
        let same_count = out.iter().filter(|m| m.text == "https://same.test").count();
        assert_eq!(same_count, 2);
    }
}
