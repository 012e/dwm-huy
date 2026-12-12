//! Neural PP-OCRv6 (`oar-ocr` / ONNX Runtime) and dual-pass Tesseract OCR backends.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;

use image::RgbImage;
use oar_ocr::domain::TextRegion;
use oar_ocr::domain::tasks::TextDetectionConfig;
use oar_ocr::oarocr::{OAROCR, OAROCRBuilder};
use oar_ocr::processors::BoundingBox;

const HF_PPOCRV6_BASE: &str = "https://huggingface.co/42ailab/PaddleOCR-ONNX/resolve/main";
const MS_OAR_BASE: &str = "https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master";

/// Axis-aligned integer rectangle in screen pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
        let min_x = x0.min(x1);
        let min_y = y0.min(y1);
        let max_x = x0.max(x1);
        let max_y = y0.max(y1);
        Self {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0),
            h: (max_y - min_y).max(0),
        }
    }

    #[inline]
    pub const fn x2(self) -> i32 {
        self.x + self.w
    }

    #[inline]
    pub const fn y2(self) -> i32 {
        self.y + self.h
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub const fn area(self) -> i64 {
        if self.w <= 0 || self.h <= 0 {
            0
        } else {
            self.w as i64 * self.h as i64
        }
    }

    #[inline]
    pub fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x2() && py >= self.y && py < self.y2()
    }

    #[inline]
    pub fn contains_padded(self, px: i32, py: i32, pad_x: i32, pad_y: i32) -> bool {
        px >= self.x - pad_x
            && px < self.x2() + pad_x
            && py >= self.y - pad_y
            && py < self.y2() + pad_y
    }

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.x2()
            && self.x2() > other.x
            && self.y < other.y2()
            && self.y2() > other.y
    }

    #[inline]
    pub fn intersection_area(self, other: Self) -> i64 {
        let ix = (self.x2().min(other.x2()) - self.x.max(other.x)).max(0) as i64;
        let iy = (self.y2().min(other.y2()) - self.y.max(other.y)).max(0) as i64;
        ix * iy
    }

    #[inline]
    pub fn iou(self, other: Self) -> f32 {
        let inter = self.intersection_area(other);
        if inter == 0 {
            return 0.0;
        }
        let union = self.area() + other.area() - inter;
        if union <= 0 {
            0.0
        } else {
            inter as f32 / union as f32
        }
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = self.x2().max(other.x2());
        let max_y = self.y2().max(other.y2());
        Self {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }

    #[inline]
    pub fn clamp(self, max_w: i32, max_h: i32) -> Self {
        let x0 = self.x.clamp(0, max_w);
        let y0 = self.y.clamp(0, max_h);
        let x1 = self.x2().clamp(0, max_w);
        let y1 = self.y2().clamp(0, max_h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }

    #[inline]
    pub fn expand(self, pad: i32) -> Self {
        Self {
            x: self.x - pad,
            y: self.y - pad,
            w: self.w + pad * 2,
            h: self.h + pad * 2,
        }
    }
}

/// Single OCR-detected word with its screen-space bounding box.
#[derive(Debug, Clone, PartialEq)]
pub struct WordBox {
    pub rect: Rect,
    pub text: String,
    pub conf: f32,
    pub char_count: usize,
}

impl WordBox {
    pub fn new(rect: Rect, text: String, conf: f32) -> Self {
        let char_count = text.chars().count();
        Self {
            rect,
            text,
            conf,
            char_count,
        }
    }

    /// Map a screen X coordinate to a character boundary index `0..=char_count`.
    pub fn char_index_at_x(&self, px: i32) -> usize {
        if self.char_count == 0 || self.rect.w <= 0 {
            return 0;
        }
        if px <= self.rect.x {
            return 0;
        }
        if px >= self.rect.x2() {
            return self.char_count;
        }
        let rel = (px - self.rect.x) as f32 / self.rect.w as f32;
        ((rel * self.char_count as f32).round() as usize).clamp(0, self.char_count)
    }

    /// Screen rectangle covering characters `[start_char, end_char)` within this word.
    pub fn char_range_rect(&self, start_char: usize, end_char: usize) -> Rect {
        let s = start_char.min(self.char_count);
        let e = end_char.min(self.char_count);
        if s >= e || self.char_count == 0 {
            return Rect::default();
        }
        if s == 0 && e == self.char_count {
            return self.rect;
        }
        let x0 = self.rect.x
            + ((self.rect.w as f32) * (s as f32 / self.char_count as f32)).floor() as i32;
        let x1 = self.rect.x
            + ((self.rect.w as f32) * (e as f32 / self.char_count as f32)).ceil() as i32;
        Rect::new(x0, self.rect.y, (x1 - x0).max(1), self.rect.h)
    }

    /// Extract the UTF-8 substring covering characters `[start_char, end_char)`.
    pub fn slice_chars(&self, start_char: usize, end_char: usize) -> &str {
        let s = start_char.min(self.char_count);
        let e = end_char.min(self.char_count);
        if s >= e {
            return "";
        }
        let start_byte = self
            .text
            .char_indices()
            .nth(s)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        let end_byte = self
            .text
            .char_indices()
            .nth(e)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        &self.text[start_byte..end_byte]
    }
}

/// Selectable OCR model / engine backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OcrModel {
    /// PP-OCRv6 Tiny (~6.2 MB total): fastest neural OCR on CPU.
    PpOcrV6Tiny,
    /// PP-OCRv6 Small (~30 MB total): balanced speed & accuracy on dark & light UIs.
    #[default]
    PpOcrV6Small,
    /// PP-OCRv6 Medium (~138 MB total): highest-accuracy neural OCR under 200 MB.
    PpOcrV6Medium,
    /// System Tesseract CLI (dual-pass light+dark, supports full `vie+eng`).
    Tesseract,
}

impl OcrModel {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "tiny" | "v6-tiny" | "ppocrv6-tiny" | "pp-ocrv6-tiny" => Ok(Self::PpOcrV6Tiny),
            "small" | "v6-small" | "ppocrv6-small" | "pp-ocrv6-small" => Ok(Self::PpOcrV6Small),
            "medium" | "v6-medium" | "ppocrv6-medium" | "pp-ocrv6-medium" => {
                Ok(Self::PpOcrV6Medium)
            }
            "tesseract" | "tess" => Ok(Self::Tesseract),
            other => Err(format!(
                "unknown --model '{other}' (expected: tiny, small, medium, or tesseract)"
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PpOcrV6Tiny => "PP-OCRv6 Tiny",
            Self::PpOcrV6Small => "PP-OCRv6 Small",
            Self::PpOcrV6Medium => "PP-OCRv6 Medium",
            Self::Tesseract => "Tesseract",
        }
    }

    fn model_files(self) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        match self {
            Self::PpOcrV6Tiny => Some((
                MS_OAR_BASE,
                "pp-ocrv6_tiny_det.onnx",
                "pp-ocrv6_tiny_rec.onnx",
                "ppocrv6_tiny_dict.txt",
            )),
            Self::PpOcrV6Small => Some((
                HF_PPOCRV6_BASE,
                "pp-ocrv6_small_det.onnx",
                "pp-ocrv6_small_rec.onnx",
                "ppocrv6_dict.txt",
            )),
            Self::PpOcrV6Medium => Some((
                HF_PPOCRV6_BASE,
                "pp-ocrv6_medium_det.onnx",
                "pp-ocrv6_medium_rec.onnx",
                "ppocrv6_dict.txt",
            )),
            Self::Tesseract => None,
        }
    }
}

/// Configuration for running OCR.
#[derive(Debug, Clone)]
pub struct OcrConfig {
    /// Selected OCR model/engine (default: PP-OCRv6 Small).
    pub model: OcrModel,
    /// Optional override directory containing ONNX model files.
    pub model_dir: Option<PathBuf>,
    /// Minimum word confidence `[0..100]` to keep.
    pub min_conf: f32,
    /// Tesseract language string passed to `-l` (e.g. `"vie+eng"`). Empty = auto-detect.
    pub lang: Option<String>,
    /// Tesseract Page Segmentation Mode (`--psm`). Default: 11 (sparse text for UIs).
    pub psm: u32,
    /// Tesseract only: run normal + inverted passes in parallel for light and dark UIs.
    pub dual_pass: bool,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            model: OcrModel::PpOcrV6Small,
            model_dir: None,
            min_conf: 40.0,
            lang: None,
            psm: 11,
            dual_pass: true,
        }
    }
}

/// Default local cache directory for downloaded ONNX models (`$XDG_DATA_HOME/ocr-select/models`).
pub fn default_model_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("ocr-select").join("models");
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("ocr-select")
            .join("models");
    }
    PathBuf::from(".ocr-select-models")
}

fn download_file(url: &str, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension("part");
    let status = Command::new("curl")
        .args(["-fSL", "--retry", "2", "-o"])
        .arg(&tmp)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to run curl: {e}"))?;
    if !status.status.success() {
        let _ = fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&status.stderr);
        return Err(format!("download failed for {url}: {}", stderr.trim()));
    }
    fs::rename(&tmp, dest).map_err(|e| format!("failed to finalize {}: {e}", dest.display()))?;
    Ok(())
}

/// Ensure all required ONNX files for `model` exist on disk, downloading them once if absent.
pub fn ensure_model_files(
    model: OcrModel,
    model_dir: Option<&Path>,
) -> Result<Option<(PathBuf, PathBuf, PathBuf)>, String> {
    let Some((base_url, det_name, rec_name, dict_name)) = model.model_files() else {
        return Ok(None);
    };
    let dir = model_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_model_dir);

    let det = dir.join(det_name);
    let rec = dir.join(rec_name);
    let dict = dir.join(dict_name);

    for (name, path) in [(det_name, &det), (rec_name, &rec), (dict_name, &dict)] {
        let exists_nonempty = fs::metadata(path).is_ok_and(|m| m.len() > 0);
        if !exists_nonempty {
            let url = format!("{base_url}/{name}");
            download_file(&url, path)?;
        }
    }

    Ok(Some((det, rec, dict)))
}

/// Reusable OCR engine holding a lazily initialized ONNX Runtime session.
pub struct OcrEngine {
    cfg: OcrConfig,
    oar: Mutex<Option<OAROCR>>,
}

impl OcrEngine {
    pub fn new(cfg: OcrConfig) -> Self {
        Self {
            cfg,
            oar: Mutex::new(None),
        }
    }

    pub fn run(
        &self,
        bgra: &[u8],
        frame_w: usize,
        frame_h: usize,
        crop: Rect,
    ) -> Result<Vec<WordBox>, String> {
        let crop = crop.clamp(frame_w as i32, frame_h as i32);
        if crop.is_empty() {
            return Ok(Vec::new());
        }
        match self.cfg.model {
            OcrModel::Tesseract => run_tesseract(bgra, frame_w, frame_h, crop, &self.cfg),
            OcrModel::PpOcrV6Tiny | OcrModel::PpOcrV6Small | OcrModel::PpOcrV6Medium => {
                self.run_ppocrv6(bgra, frame_w, frame_h, crop)
            }
        }
    }

    fn run_ppocrv6(
        &self,
        bgra: &[u8],
        frame_w: usize,
        frame_h: usize,
        crop: Rect,
    ) -> Result<Vec<WordBox>, String> {
        let mut guard = self
            .oar
            .lock()
            .map_err(|_| "OCR engine mutex poisoned".to_string())?;

        if guard.is_none() {
            let (det, rec, dict) =
                ensure_model_files(self.cfg.model, self.cfg.model_dir.as_deref())?
                    .ok_or_else(|| "missing ONNX model spec".to_string())?;

            // Official PP-OCRv6 DBNet++ thresholds (matches oar-ocr's pp_ocrv6_detection_config).
            let det_cfg = TextDetectionConfig {
                score_threshold: 0.2,
                box_threshold: if self.cfg.model == OcrModel::PpOcrV6Tiny {
                    0.4
                } else {
                    0.45
                },
                unclip_ratio: 1.4,
                max_candidates: 3000,
                ..TextDetectionConfig::default()
            };

            let pipeline = OAROCRBuilder::new(det, rec, dict)
                .text_detection_config(det_cfg)
                .return_word_box(true)
                .build()
                .map_err(|e| format!("failed to initialize PP-OCRv6: {e}"))?;
            *guard = Some(pipeline);
        }

        let pipeline = guard.as_ref().unwrap();
        let scale = if (crop.w as i64) * (crop.h as i64) <= 640 * 480 {
            2
        } else {
            1
        };
        let rgb_img = bgra_to_rgb_image(bgra, frame_w, frame_h, crop, scale);

        let pages = pipeline
            .predict(vec![rgb_img])
            .map_err(|e| format!("PP-OCRv6 inference failed: {e}"))?;

        let mut words = Vec::new();
        if let Some(page) = pages.first() {
            for region in &page.text_regions {
                split_region_into_words(
                    region,
                    crop.x,
                    crop.y,
                    scale,
                    self.cfg.min_conf,
                    &mut words,
                );
            }
        }
        Ok(words)
    }
}

fn bbox_to_rect(bbox: &BoundingBox, offset_x: i32, offset_y: i32, scale: usize) -> Rect {
    let s = scale.max(1) as f32;
    let x0 = (bbox.x_min() / s).floor() as i32;
    let y0 = (bbox.y_min() / s).floor() as i32;
    let x1 = (bbox.x_max() / s).ceil() as i32;
    let y1 = (bbox.y_max() / s).ceil() as i32;
    Rect::new(
        offset_x + x0,
        offset_y + y0,
        (x1 - x0).max(1),
        (y1 - y0).max(1),
    )
}

/// Convert a neural OCR [`TextRegion`] into space-delimited [`WordBox`]es using exact CTC
/// character bounding boxes when available, falling back to proportional horizontal slicing.
pub fn split_region_into_words(
    region: &TextRegion,
    offset_x: i32,
    offset_y: i32,
    scale: usize,
    min_conf_pct: f32,
    out: &mut Vec<WordBox>,
) {
    let Some(ref raw_text) = region.text else {
        return;
    };
    let conf_pct = region.confidence.unwrap_or(1.0) * 100.0;
    if conf_pct < min_conf_pct {
        return;
    }

    let chars: Vec<char> = raw_text.chars().collect();
    if chars.is_empty() {
        return;
    }

    let line_rect = bbox_to_rect(&region.bounding_box, offset_x, offset_y, scale);
    if line_rect.is_empty() {
        return;
    }

    let char_boxes = region
        .word_boxes
        .as_deref()
        .filter(|boxes| boxes.len() == chars.len());

    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let end = i;

        let word_text: String = chars[start..end].iter().collect();
        let word_rect = if let Some(boxes) = char_boxes {
            let mut r = Rect::default();
            for b in &boxes[start..end] {
                r = r.union(bbox_to_rect(b, offset_x, offset_y, scale));
            }
            if r.is_empty() { line_rect } else { r }
        } else {
            let total = chars.len() as f32;
            let x0 = line_rect.x + ((line_rect.w as f32) * (start as f32 / total)).floor() as i32;
            let x1 = line_rect.x + ((line_rect.w as f32) * (end as f32 / total)).ceil() as i32;
            Rect::new(x0, line_rect.y, (x1 - x0).max(1), line_rect.h)
        };

        out.push(WordBox::new(word_rect, word_text, conf_pct));
    }
}

/// Convert a canonical BGRA (`[B, G, R, A]`) frame region to an [`RgbImage`] for ONNX inference.
pub fn bgra_to_rgb_image(
    bgra: &[u8],
    frame_w: usize,
    frame_h: usize,
    crop: Rect,
    scale: usize,
) -> RgbImage {
    let crop = crop.clamp(frame_w as i32, frame_h as i32);
    let cw = crop.w as usize;
    let ch = crop.h as usize;
    let scale = scale.clamp(1, 2);
    let out_w = cw * scale;
    let out_h = ch * scale;
    let mut rgb = Vec::with_capacity(out_w * out_h * 3);

    let cx = crop.x as usize;
    let cy = crop.y as usize;

    let pixel_rgb = |x: usize, y: usize| -> (u16, u16, u16) {
        let idx = (y * frame_w + x) * 4;
        (bgra[idx + 2] as u16, bgra[idx + 1] as u16, bgra[idx] as u16)
    };

    if scale == 1 {
        for row in 0..ch {
            let row_base = ((cy + row) * frame_w + cx) * 4;
            for col in 0..cw {
                let idx = row_base + col * 4;
                rgb.push(bgra[idx + 2]);
                rgb.push(bgra[idx + 1]);
                rgb.push(bgra[idx]);
            }
        }
    } else {
        for row in 0..ch {
            let y0 = cy + row;
            let y1 = (y0 + 1).min(cy + ch - 1);
            for col in 0..cw {
                let x0 = cx + col;
                let x1 = (x0 + 1).min(cx + cw - 1);
                let p00 = pixel_rgb(x0, y0);
                let p10 = pixel_rgb(x1, y0);
                rgb.push(p00.0 as u8);
                rgb.push(p00.1 as u8);
                rgb.push(p00.2 as u8);
                rgb.push(((p00.0 + p10.0) >> 1) as u8);
                rgb.push(((p00.1 + p10.1) >> 1) as u8);
                rgb.push(((p00.2 + p10.2) >> 1) as u8);
            }
            for col in 0..cw {
                let x0 = cx + col;
                let x1 = (x0 + 1).min(cx + cw - 1);
                let p00 = pixel_rgb(x0, y0);
                let p10 = pixel_rgb(x1, y0);
                let p01 = pixel_rgb(x0, y1);
                let p11 = pixel_rgb(x1, y1);
                rgb.push(((p00.0 + p01.0) >> 1) as u8);
                rgb.push(((p00.1 + p01.1) >> 1) as u8);
                rgb.push(((p00.2 + p01.2) >> 1) as u8);
                rgb.push(((p00.0 + p10.0 + p01.0 + p11.0) >> 2) as u8);
                rgb.push(((p00.1 + p10.1 + p01.1 + p11.1) >> 2) as u8);
                rgb.push(((p00.2 + p10.2 + p01.2 + p11.2) >> 2) as u8);
            }
        }
    }

    RgbImage::from_raw(out_w as u32, out_h as u32, rgb).expect("RGB buffer length matches dims")
}

// ---------------------------------------------------------------------------
// Tesseract fallback backend (dual-pass light + dark UI, full `vie+eng`)
// ---------------------------------------------------------------------------

/// Detect installed Tesseract languages and prefer `vie+eng` if available, else `eng`.
pub fn resolve_lang(requested: Option<&str>) -> String {
    if let Some(lang) = requested
        && !lang.trim().is_empty()
    {
        return lang.trim().to_string();
    }
    let Ok(out) = Command::new("tesseract").arg("--list-langs").output() else {
        return "eng".to_string();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let langs: Vec<&str> = text
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "osd")
        .collect();
    let has_vie = langs.contains(&"vie");
    let has_eng = langs.contains(&"eng");
    match (has_vie, has_eng) {
        (true, true) => "vie+eng".to_string(),
        (true, false) => "vie".to_string(),
        (false, true) => "eng".to_string(),
        (false, false) => langs.first().copied().unwrap_or("eng").to_string(),
    }
}

/// Convert a canonical BGRA (`[B, G, R, A]`) frame region to a `P5` grayscale PGM byte buffer.
pub fn bgra_to_pgm(
    bgra: &[u8],
    frame_w: usize,
    frame_h: usize,
    crop: Rect,
    invert: bool,
    scale: usize,
) -> Vec<u8> {
    let crop = crop.clamp(frame_w as i32, frame_h as i32);
    let cw = crop.w as usize;
    let ch = crop.h as usize;
    let scale = scale.clamp(1, 2);
    let out_w = cw * scale;
    let out_h = ch * scale;

    let header = format!("P5\n{out_w} {out_h}\n255\n");
    let mut buf = Vec::with_capacity(header.len() + out_w * out_h);
    buf.extend_from_slice(header.as_bytes());

    if cw == 0 || ch == 0 {
        return buf;
    }

    let cx = crop.x as usize;
    let cy = crop.y as usize;

    let luma_at = |x: usize, y: usize| -> u8 {
        let idx = (y * frame_w + x) * 4;
        let b = bgra[idx] as u32;
        let g = bgra[idx + 1] as u32;
        let r = bgra[idx + 2] as u32;
        let l = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
        if invert { 255 - l } else { l }
    };

    if scale == 1 {
        for row in 0..ch {
            let sy = cy + row;
            let row_base = (sy * frame_w + cx) * 4;
            for col in 0..cw {
                let idx = row_base + col * 4;
                let b = bgra[idx] as u32;
                let g = bgra[idx + 1] as u32;
                let r = bgra[idx + 2] as u32;
                let l = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
                buf.push(if invert { 255 - l } else { l });
            }
        }
    } else {
        for row in 0..ch {
            let y0 = cy + row;
            let y1 = (y0 + 1).min(cy + ch - 1);
            for col in 0..cw {
                let x0 = cx + col;
                let x1 = (x0 + 1).min(cx + cw - 1);
                let p00 = luma_at(x0, y0) as u16;
                let p10 = luma_at(x1, y0) as u16;
                buf.push(p00 as u8);
                buf.push(((p00 + p10) >> 1) as u8);
            }
            for col in 0..cw {
                let x0 = cx + col;
                let x1 = (x0 + 1).min(cx + cw - 1);
                let p00 = luma_at(x0, y0) as u16;
                let p10 = luma_at(x1, y0) as u16;
                let p01 = luma_at(x0, y1) as u16;
                let p11 = luma_at(x1, y1) as u16;
                buf.push(((p00 + p01) >> 1) as u8);
                buf.push(((p00 + p10 + p01 + p11) >> 2) as u8);
            }
        }
    }

    buf
}

/// Parse Tesseract `tsv` output into screen-space [`WordBox`] entries.
pub fn parse_tesseract_tsv(
    tsv: &str,
    offset_x: i32,
    offset_y: i32,
    scale: usize,
    min_conf: f32,
) -> Vec<WordBox> {
    let scale = scale.max(1) as i32;
    let mut words = Vec::new();

    for (line_idx, line) in tsv.lines().enumerate() {
        if line_idx == 0 && line.starts_with("level\t") {
            continue;
        }
        let mut cols = line.splitn(12, '\t');
        let Some(level) = cols.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if level != 5 {
            continue;
        }
        let _ = cols.next();
        let _ = cols.next();
        let _ = cols.next();
        let _ = cols.next();
        let _ = cols.next();

        let (Some(left), Some(top), Some(width), Some(height), Some(conf), Some(raw_text)) = (
            cols.next().and_then(|s| s.parse::<i32>().ok()),
            cols.next().and_then(|s| s.parse::<i32>().ok()),
            cols.next().and_then(|s| s.parse::<i32>().ok()),
            cols.next().and_then(|s| s.parse::<i32>().ok()),
            cols.next().and_then(|s| s.parse::<f32>().ok()),
            cols.next(),
        ) else {
            continue;
        };

        let text = raw_text.trim();
        if text.is_empty() || conf < min_conf || width <= 0 || height <= 0 {
            continue;
        }
        let sw = (width / scale).max(1);
        let sh = (height / scale).max(1);
        if sh > 220 && text.chars().count() <= 2 {
            continue;
        }

        let rect = Rect::new(offset_x + left / scale, offset_y + top / scale, sw, sh);
        words.push(WordBox::new(rect, text.to_string(), conf));
    }

    words
}

/// Merge words from normal (light-UI) and inverted (dark-UI) passes, keeping the highest
/// confidence detection whenever boxes substantially overlap.
pub fn merge_dual_pass(mut light: Vec<WordBox>, mut dark: Vec<WordBox>) -> Vec<WordBox> {
    light.append(&mut dark);
    light.sort_by(|a, b| {
        b.conf
            .total_cmp(&a.conf)
            .then_with(|| b.char_count.cmp(&a.char_count))
            .then_with(|| b.rect.area().cmp(&a.rect.area()))
    });

    let mut kept: Vec<WordBox> = Vec::with_capacity(light.len());
    for candidate in light {
        let mut duplicate = false;
        let cand_area = candidate.rect.area();
        for existing in &kept {
            if !candidate.rect.intersects(existing.rect) {
                continue;
            }
            let inter = candidate.rect.intersection_area(existing.rect);
            let min_area = cand_area.min(existing.rect.area()).max(1);
            let containment = inter as f32 / min_area as f32;
            let iou = candidate.rect.iou(existing.rect);
            if iou > 0.35 || containment > 0.65 {
                duplicate = true;
                break;
            }
        }
        if !duplicate {
            kept.push(candidate);
        }
    }
    kept
}

fn run_single_tesseract_pass(
    pgm: &[u8],
    lang: &str,
    psm: u32,
    offset_x: i32,
    offset_y: i32,
    scale: usize,
    min_conf: f32,
) -> Result<Vec<WordBox>, String> {
    let mut child = Command::new("tesseract")
        .args([
            "stdin",
            "stdout",
            "-l",
            lang,
            "--psm",
            &psm.to_string(),
            "tsv",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to launch tesseract: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(pgm);
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting for tesseract: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "tesseract failed ({}): {}",
            output.status,
            stderr.trim()
        ));
    }

    let tsv = String::from_utf8_lossy(&output.stdout);
    Ok(parse_tesseract_tsv(
        &tsv, offset_x, offset_y, scale, min_conf,
    ))
}

fn run_tesseract(
    bgra: &[u8],
    frame_w: usize,
    frame_h: usize,
    crop: Rect,
    cfg: &OcrConfig,
) -> Result<Vec<WordBox>, String> {
    let lang = resolve_lang(cfg.lang.as_deref());
    let scale = if (crop.w as i64) * (crop.h as i64) <= 700 * 500 {
        2
    } else {
        1
    };

    if !cfg.dual_pass {
        let pgm = bgra_to_pgm(bgra, frame_w, frame_h, crop, false, scale);
        return run_single_tesseract_pass(
            &pgm,
            &lang,
            cfg.psm,
            crop.x,
            crop.y,
            scale,
            cfg.min_conf,
        );
    }

    let pgm_light = bgra_to_pgm(bgra, frame_w, frame_h, crop, false, scale);
    let pgm_dark = bgra_to_pgm(bgra, frame_w, frame_h, crop, true, scale);

    thread::scope(|s| {
        let t_light = s.spawn(|| {
            run_single_tesseract_pass(
                &pgm_light,
                &lang,
                cfg.psm,
                crop.x,
                crop.y,
                scale,
                cfg.min_conf,
            )
        });
        let t_dark = s.spawn(|| {
            run_single_tesseract_pass(
                &pgm_dark,
                &lang,
                cfg.psm,
                crop.x,
                crop.y,
                scale,
                cfg.min_conf,
            )
        });

        let light = t_light
            .join()
            .map_err(|_| "light OCR thread panicked".to_string())??;
        let dark = t_dark
            .join()
            .map_err(|_| "dark OCR thread panicked".to_string())??;
        Ok(merge_dual_pass(light, dark))
    })
}
