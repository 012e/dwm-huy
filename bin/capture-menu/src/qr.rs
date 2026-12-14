//! Full-screen multi-QR code detector using pure-Rust `zedbar` (a port of ZBar). Handles
//! inverted codes, stylised (dot-module / logo) codes, and multiple codes per frame in one pass.

use std::thread;

use x11_overlay::geom::Rect;

/// Fixed luma threshold for the binarised pass (modules darker than this become black).
const FIXED_LIGHT_THRESH: u8 = 160;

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

/// Run one `zedbar` QR pass over an 8-bit luma plane.
fn scan_luma_zedbar_once(luma: &[u8], width: usize, height: usize, out: &mut Vec<QrCodeMatch>) {
    let (Ok(w32), Ok(h32)) = (u32::try_from(width), u32::try_from(height)) else {
        return;
    };
    let Ok(mut img) = zedbar::Image::from_gray(luma, w32, h32) else {
        return;
    };
    let config = zedbar::DecoderConfig::new().enable(zedbar::config::QrCode);
    let mut scanner = zedbar::Scanner::with_config(config);
    let (max_w, max_h) = (width as i32, height as i32);
    for sym in scanner.scan(&mut img) {
        let Some(text) = sym.data_string() else {
            continue;
        };
        let pts: Vec<(i32, i32)> = sym.points().iter().map(|p| (p.x, p.y)).collect();
        let rect = rect_from_points(&pts, max_w, max_h);
        if !text.is_empty() && !rect.is_empty() {
            out.push(QrCodeMatch {
                text: text.to_string(),
                rect,
            });
        }
    }
}

/// Scan an 8-bit luma plane with `zedbar` (QR only): a normal pass (dark-on-light) and a
/// pass over the inverted plane (light-on-dark). `zedbar`'s built-in inverted mode drops
/// inverted codes when normal ones are also present, so inversion is done explicitly.
fn scan_luma_zedbar(luma: &[u8], width: usize, height: usize) -> Vec<QrCodeMatch> {
    if width == 0 || height == 0 || luma.len() < width * height {
        return Vec::new();
    }
    let luma = &luma[..width * height];
    // Plane variants: raw, inverted (light-on-dark), and a fixed-threshold binarisation that
    // rescues coloured codes (e.g. magenta) whose modules sit mid-luma next to dark UI.
    let inverted: Vec<u8> = luma.iter().map(|&v| 255 - v).collect();
    let binarized: Vec<u8> = luma
        .iter()
        .map(|&v| if v < FIXED_LIGHT_THRESH { 0 } else { 255 })
        .collect();
    let planes = [luma, inverted.as_slice(), binarized.as_slice()];
    thread::scope(|s| {
        let handles: Vec<_> = planes
            .iter()
            .map(|&plane| {
                s.spawn(move || {
                    let mut out = Vec::new();
                    scan_luma_zedbar_once(plane, width, height, &mut out);
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

/// Detect all QR codes in a canonical BGRA framebuffer by scanning with `zedbar`
/// then deduplicating and sorting the hits.
pub fn scan_bgra_qr(bgra: &[u8], width: usize, height: usize) -> Vec<QrCodeMatch> {
    if width == 0 || height == 0 || bgra.len() < width * height * 4 {
        return Vec::new();
    }
    let luma = bgra_to_luma(bgra, width, height);
    dedup_and_sort_qr(scan_luma_zedbar(&luma, width, height))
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

        // Large left card QR (previously missed when full-frame scans paired capstones across QRs)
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

        // Verify pure-Rust zedbar finds every single QR code.
        let luma = bgra_to_luma(&bgra, w, h);
        let zb_only = dedup_and_sort_qr(scan_luma_zedbar(&luma, w, h));
        let mut zb_texts: Vec<&str> = zb_only.iter().map(|m| m.text.as_str()).collect();
        zb_texts.sort_unstable();
        let mut expected = vec![
            "https://bottom.example/phone",
            "https://center.example/large",
            "https://chip.example/small",
            "https://colored.example/magenta",
            "https://left.example/large",
            "https://right.example/dark",
        ];
        expected.sort_unstable();
        assert_eq!(zb_texts, expected);

        // Verify full scan_bgra_qr also returns all 6 cleanly deduplicated.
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
