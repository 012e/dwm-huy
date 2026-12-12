//! Fast full-screen multi-QR code detector using pure-Rust `rqrr` (light + dark passes)
//! with an optional `zbarimg --xml` fallback for tricky / low-contrast codes.

use std::io::Write;
use std::process::{Command, Stdio};

/// Axis-aligned pixel rectangle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let lx = x0.min(x1);
        let ty = y0.min(y1);
        let rx = x0.max(x1);
        let by = y0.max(y1);
        Self::new(lx, ty, rx - lx, by - ty)
    }

    #[inline]
    pub fn union(&self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub const fn right(&self) -> i32 {
        self.x + self.w
    }

    #[inline]
    pub const fn bottom(&self) -> i32 {
        self.y + self.h
    }

    #[inline]
    pub const fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    #[inline]
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    #[inline]
    pub fn expand(&self, pad: i32) -> Self {
        if self.is_empty() {
            return *self;
        }
        Self {
            x: self.x - pad,
            y: self.y - pad,
            w: (self.w + pad * 2).max(0),
            h: (self.h + pad * 2).max(0),
        }
    }

    #[inline]
    pub fn clamp(&self, max_w: i32, max_h: i32) -> Self {
        if self.is_empty() || max_w <= 0 || max_h <= 0 {
            return Self::default();
        }
        let x0 = self.x.clamp(0, max_w);
        let y0 = self.y.clamp(0, max_h);
        let x1 = self.right().clamp(0, max_w);
        let y1 = self.bottom().clamp(0, max_h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }

    #[inline]
    pub fn iou(&self, other: Self) -> f32 {
        if self.is_empty() || other.is_empty() {
            return 0.0;
        }
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            return 0.0;
        }
        let inter = (x1 - x0) as f64 * (y1 - y0) as f64;
        let a1 = self.w as f64 * self.h as f64;
        let a2 = other.w as f64 * other.h as f64;
        let denom = a1 + a2 - inter;
        if denom <= 0.0 {
            0.0
        } else {
            (inter / denom) as f32
        }
    }
}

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

fn scan_luma_rqrr(luma: &[u8], width: usize, height: usize, invert: bool) -> Vec<QrCodeMatch> {
    if width == 0 || height == 0 || luma.len() < width * height {
        return Vec::new();
    }
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
        let v = luma[y * width + x];
        if invert { 255 - v } else { v }
    });
    let grids = img.detect_grids();
    let mut out = Vec::new();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            if content.is_empty() {
                continue;
            }
            let pts: [(i32, i32); 4] = grid.bounds.map(|p| (p.x, p.y));
            let rect = rect_from_points(&pts, width as i32, height as i32);
            if !rect.is_empty() {
                out.push(QrCodeMatch {
                    text: content,
                    rect,
                });
            }
        }
    }
    out
}

/// Deduplicate overlapping QR detections (e.g. from normal + inverted passes) and sort in
/// natural reading order (top-to-bottom row bands, left-to-right within a band).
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

    // Sort top-to-bottom, grouping QR codes on roughly the same horizontal row.
    kept.sort_by(|a, b| {
        let (ax, ay) = a.rect.center();
        let (bx, by) = b.rect.center();
        let row_tol = a.rect.h.min(b.rect.h) / 2;
        if (ay - by).abs() <= row_tol {
            ax.cmp(&bx).then_with(|| ay.cmp(&by))
        } else {
            ay.cmp(&by).then_with(|| ax.cmp(&bx))
        }
    });
    kept
}

/// Detect all QR codes in a canonical BGRA framebuffer using `rqrr` (normal + inverted passes),
/// falling back to `zbarimg --xml` when `rqrr` finds no codes and `zbarimg` is installed.
pub fn scan_bgra_qr(bgra: &[u8], width: usize, height: usize) -> Vec<QrCodeMatch> {
    let luma = bgra_to_luma(bgra, width, height);
    let mut found = scan_luma_rqrr(&luma, width, height, false);
    found.extend(scan_luma_rqrr(&luma, width, height, true));
    let deduped = dedup_and_sort_qr(found);
    if !deduped.is_empty() {
        return deduped;
    }

    // Fallback: try `zbarimg --xml` on an in-memory PGM if installed.
    if let Some(zbar_matches) = scan_luma_zbarimg(&luma, width, height) {
        return dedup_and_sort_qr(zbar_matches);
    }
    Vec::new()
}

fn scan_luma_zbarimg(luma: &[u8], width: usize, height: usize) -> Option<Vec<QrCodeMatch>> {
    if width == 0 || height == 0 || luma.len() < width * height {
        return None;
    }
    let mut child = Command::new("zbarimg")
        .args([
            "--xml",
            "--quiet",
            "--nodbus",
            "--set",
            "disable",
            "--set",
            "qrcode.enable",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let header = format!("P5\n{width} {height}\n255\n");
    if let Some(mut stdin) = child.stdin.take()
        && (stdin.write_all(header.as_bytes()).is_err()
            || stdin.write_all(&luma[..width * height]).is_err())
    {
        let _ = child.wait();
        return None;
    }
    let output = child.wait_with_output().ok()?;
    let xml = String::from_utf8_lossy(&output.stdout);
    Some(parse_zbar_xml(&xml, width as i32, height as i32))
}

/// Parse `zbarimg --xml` output into [`QrCodeMatch`] entries with bounding boxes.
pub fn parse_zbar_xml(xml: &str, max_w: i32, max_h: i32) -> Vec<QrCodeMatch> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(sym_start) = rest.find("<symbol ") {
        let after_sym = &rest[sym_start..];
        let Some(sym_end) = after_sym.find("</symbol>") else {
            break;
        };
        let block = &after_sym[..sym_end];
        rest = &after_sym[sym_end + "</symbol>".len()..];

        // Extract polygon points: points='x1,y1 x2,y2 ...'
        let mut pts = Vec::new();
        if let Some(poly_pos) = block.find("<polygon ") {
            let poly = &block[poly_pos..];
            if let Some(pts_str) = extract_xml_attr(poly, "points") {
                for pair in pts_str.split_whitespace() {
                    if let Some((xs, ys)) = pair.split_once(',')
                        && let (Ok(x), Ok(y)) = (xs.parse::<i32>(), ys.parse::<i32>())
                    {
                        pts.push((x, y));
                    }
                }
            }
        }

        // Extract <data ...>...</data>
        let Some(data_pos) = block.find("<data") else {
            continue;
        };
        let data_slice = &block[data_pos..];
        let Some(gt) = data_slice.find('>') else {
            continue;
        };
        let data_tag = &data_slice[..gt];
        if data_tag.contains("format='base64'") || data_tag.contains("format=\"base64\"") {
            // Skip binary non-UTF8 base64 payloads for now unless plain text.
            continue;
        }
        let body = &data_slice[gt + 1..];
        let Some(end_data) = body.find("</data>") else {
            continue;
        };
        let raw_payload = &body[..end_data];
        let text = if let Some(inner) = raw_payload
            .strip_prefix("<![CDATA[")
            .and_then(|s| s.strip_suffix("]]>"))
        {
            inner.to_string()
        } else {
            unescape_xml(raw_payload)
        };
        if text.is_empty() {
            continue;
        }

        let rect = if pts.is_empty() {
            Rect::new(0, 0, max_w.max(1), max_h.max(1))
        } else {
            rect_from_points(&pts, max_w, max_h)
        };
        if !rect.is_empty() {
            out.push(QrCodeMatch { text, rect });
        }
    }
    out
}

fn extract_xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let single = format!("{attr}='");
    if let Some(i) = tag.find(&single) {
        let s = &tag[i + single.len()..];
        let end = s.find('\'')?;
        return Some(&s[..end]);
    }
    let double = format!("{attr}=\"");
    if let Some(i) = tag.find(&double) {
        let s = &tag[i + double.len()..];
        let end = s.find('"')?;
        return Some(&s[..end]);
    }
    None
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::QrCode;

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
        let code = QrCode::new(payload.as_bytes()).expect("valid QR payload");
        let quiet = 4usize;
        let dim = code.width();
        let total = dim + quiet * 2;
        let bg = if invert { 20u8 } else { 250u8 };
        let fg = if invert { 245u8 } else { 10u8 };

        for my in 0..total {
            for mx in 0..total {
                let is_dark = mx >= quiet
                    && my >= quiet
                    && mx < quiet + dim
                    && my < quiet + dim
                    && matches!(code[(mx - quiet, my - quiet)], qrcode::Color::Dark);
                let px_val = if is_dark { fg } else { bg };
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = ox + mx * scale + dx;
                        let y = oy + my * scale + dy;
                        let idx = (y * canvas_w + x) * 4;
                        buf[idx] = px_val;
                        buf[idx + 1] = px_val;
                        buf[idx + 2] = px_val;
                        buf[idx + 3] = 255;
                    }
                }
            }
        }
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
    fn zbar_xml_parser_extracts_polygon_and_cdata() {
        let xml = r#"<barcodes xmlns='http://zbar.sourceforge.net/2008/barcode'>
<source href='-'>
<index num='0'>
<symbol type='QR-Code' quality='1' orientation='UP'><polygon points='20,30 20,130 120,130 120,30'/><data><![CDATA[https://a.test/?x=1&y=2]]></data></symbol>
<symbol type='QR-Code' quality='1' orientation='UP'><polygon points='300,40 400,40 400,140 300,140'/><data>hello &amp; world</data></symbol>
</index>
</source>
</barcodes>"#;
        let parsed = parse_zbar_xml(xml, 1920, 1080);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].text, "https://a.test/?x=1&y=2");
        assert_eq!(parsed[0].rect, Rect::new(20, 30, 100, 100));
        assert_eq!(parsed[1].text, "hello & world");
        assert_eq!(parsed[1].rect, Rect::new(300, 40, 100, 100));
    }
}
