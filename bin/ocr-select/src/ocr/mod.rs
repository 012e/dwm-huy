//! Pure-ONNX OCR backends for `ocr-select`:
//! - Default `VieSvtr`: PP-OCRv6 DBNet++ text detection + VieSVTR v7 CTC recognition
//!   (full Vietnamese + English + ASCII code punctuation, zero external CLI dependencies).
//! - Pure `PP-OCRv6` (`Tiny`, `Small`, `Medium`) via `oar-ocr` / ONNX Runtime.

pub mod models;
pub mod ppocr;
pub mod viesvtr;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use image::RgbImage;
use oar_ocr::oarocr::OAROCR;
use oar_ocr::predictors::TextDetectionPredictor;
use oar_ocr::processors::BoundingBox;
use ort::session::Session;
use x11_overlay::geom::Rect;

pub use self::models::{bundled_viesvtr_sizes, ensure_model_files};
#[cfg(test)]
pub use self::viesvtr::{decode_viesvtr_words, is_dark_rgb_crop, viesvtr_target_width};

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
        if px >= self.rect.right() {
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

/// Selectable ONNX OCR model backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OcrModel {
    /// PP-OCRv6 Small DBNet++ text detection (~9.5 MB) + VieSVTR v7 recognition (~29.3 MB).
    #[default]
    VieSvtr,
    /// PP-OCRv6 Tiny (~6.2 MB total): fastest neural OCR on CPU (CJK + ASCII/basic Latin).
    PpOcrV6Tiny,
    /// PP-OCRv6 Small (~30 MB total): pure neural OCR (CJK + ASCII/basic Latin).
    PpOcrV6Small,
    /// PP-OCRv6 Medium (~138 MB total): highest-accuracy CJK + ASCII neural OCR under 200 MB.
    PpOcrV6Medium,
}

impl OcrModel {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "viesvtr" | "auto" | "vi" | "vie" | "hybrid" => Ok(Self::VieSvtr),
            "tiny" | "v6-tiny" | "ppocrv6-tiny" | "pp-ocrv6-tiny" => Ok(Self::PpOcrV6Tiny),
            "small" | "v6-small" | "ppocrv6-small" | "pp-ocrv6-small" => Ok(Self::PpOcrV6Small),
            "medium" | "v6-medium" | "ppocrv6-medium" | "pp-ocrv6-medium" => {
                Ok(Self::PpOcrV6Medium)
            }
            other => Err(format!(
                "unknown --model '{other}' (expected: viesvtr, tiny, small, or medium)"
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::VieSvtr => "VieSVTR v7 (vi+en)",
            Self::PpOcrV6Tiny => "PP-OCRv6 Tiny",
            Self::PpOcrV6Small => "PP-OCRv6 Small",
            Self::PpOcrV6Medium => "PP-OCRv6 Medium",
        }
    }
}

/// Configuration for running OCR.
#[derive(Debug, Clone)]
pub struct OcrConfig {
    /// Selected OCR model/engine (default: PP-OCRv6 det + VieSVTR v7 `vi+en`).
    pub model: OcrModel,
    /// Optional override directory containing ONNX model files.
    pub model_dir: Option<PathBuf>,
    /// Minimum word confidence `[0..100]` to keep.
    pub min_conf: f32,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            model: OcrModel::VieSvtr,
            model_dir: None,
            min_conf: 40.0,
        }
    }
}

/// Reusable OCR engine holding lazily initialized ONNX Runtime sessions.
pub struct OcrEngine {
    pub(crate) cfg: OcrConfig,
    pub(crate) oar: Mutex<Option<OAROCR>>,
    pub(crate) det: Mutex<Option<TextDetectionPredictor>>,
    pub(crate) viesvtr: Mutex<Option<Session>>,
}

impl OcrEngine {
    pub fn new(cfg: OcrConfig) -> Self {
        Self {
            cfg,
            oar: Mutex::new(None),
            det: Mutex::new(None),
            viesvtr: Mutex::new(None),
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
            OcrModel::VieSvtr => self.run_viesvtr(bgra, frame_w, frame_h, crop),
            model @ (OcrModel::PpOcrV6Tiny | OcrModel::PpOcrV6Small | OcrModel::PpOcrV6Medium) => {
                self.run_ppocrv6(model, bgra, frame_w, frame_h, crop)
            }
        }
    }

    /// Load an image file from disk (PNG/JPEG) and run OCR on the full image.
    pub fn run_image_file(&self, path: &Path) -> Result<(usize, usize, Vec<WordBox>), String> {
        let rgb = image::open(path)
            .map_err(|e| format!("failed to open {}: {e}", path.display()))?
            .to_rgb8();
        let w = rgb.width() as usize;
        let h = rgb.height() as usize;
        let mut bgra = Vec::with_capacity(w * h * 4);
        for px in rgb.pixels() {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(255);
        }
        let words = self.run(&bgra, w, h, Rect::new(0, 0, w as i32, h as i32))?;
        Ok((w, h, words))
    }
}

pub(crate) fn bbox_to_rect(bbox: &BoundingBox, offset_x: i32, offset_y: i32, scale: usize) -> Rect {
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
