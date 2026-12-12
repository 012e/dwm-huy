//! Pure-ONNX OCR backends for `ocr-select`:
//! - Default `VieSvtr`: PP-OCRv6 DBNet++ text detection + VieSVTR v7 CTC recognition
//!   (full Vietnamese + English + ASCII code punctuation, zero external CLI dependencies).
//! - Pure `PP-OCRv6` (`Tiny`, `Small`, `Medium`) via `oar-ocr` / ONNX Runtime.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};

use image::imageops::{FilterType, resize};
use image::{Rgb, RgbImage};
use oar_ocr::core::{ModelSource, load_session};
use oar_ocr::domain::TextRegion;
use oar_ocr::domain::tasks::TextDetectionConfig;
use oar_ocr::oarocr::{OAROCR, OAROCRBuilder};
use oar_ocr::predictors::TextDetectionPredictor;
use oar_ocr::processors::BoundingBox;
use ort::session::Session;
use ort::value::Tensor;

const HF_PPOCRV6_BASE: &str = "https://huggingface.co/42ailab/PaddleOCR-ONNX/resolve/main";
const MS_OAR_BASE: &str = "https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master";
const HF_VIESVTR_BASE: &str = "https://huggingface.co/ngocthua830/viesvtr/resolve/main/weights";

const VIESVTR_DET_FILE: &str = "pp-ocrv6_small_det.onnx";
const VIESVTR_REC_FILE: &str = "viesvtr_v7.onnx";

mod bundled {
    include!(concat!(env!("OUT_DIR"), "/bundled_models.rs"));
}

/// Byte sizes `(det_bytes, rec_bytes)` of the VieSVTR v7 ONNX models embedded at build time.
pub fn bundled_viesvtr_sizes() -> (usize, usize) {
    (
        bundled::BUNDLED_VIESVTR_DET.len(),
        bundled::BUNDLED_VIESVTR_REC.len(),
    )
}

const VIESVTR_HEIGHT: usize = 64;
const VIESVTR_WIDTH_STRIDE: usize = 4;
const VIESVTR_MIN_WIDTH: usize = 32;
const VIESVTR_MAX_WIDTH: usize = 1600;
const VIESVTR_MAX_BATCH: usize = 8;

/// Exact 229-character VietOCR / VieSVTR v7 output vocabulary (CTC class 0 is blank; class `i`
/// maps to `VIESVTR_VOCAB[i - 1]`). Covers all 134 Vietnamese accented letters + `đ/Đ`, full
/// ASCII `a-z`/`A-Z`/`0-9`, space, and all 33 printable ASCII punctuation symbols.
const VIESVTR_VOCAB_STR: &str = concat!(
    "aAàÀảẢãÃáÁạẠăĂằẰẳẲẵẴắẮặẶâÂầẦẩẨẫẪấẤậẬbBcCdDđĐeEèÈẻẺẽẼéÉẹẸêÊềỀểỂễỄếẾệỆ",
    "fFgGhHiIìÌỉỈĩĨíÍịỊjJkKlLmMnNoOòÒỏỎõÕóÓọỌôÔồỒổỔỗỖốỐộỘơƠờỜởỞỡỠớỚợỢpPqQrR",
    "sStTuUùÙủỦũŨúÚụỤưƯừỪửỬữỮứỨựỰvVwWxXyYỳỲỷỶỹỸýÝỵỴzZ0123456789",
    "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~ "
);

static VIESVTR_VOCAB: LazyLock<Vec<char>> = LazyLock::new(|| VIESVTR_VOCAB_STR.chars().collect());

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

/// Selectable ONNX OCR model backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OcrModel {
    /// PP-OCRv6 Small DBNet++ text detection (~9.5 MB) + VieSVTR v7 recognition (~29.3 MB).
    /// Pure ONNX Runtime with full Vietnamese + English + ASCII symbol accuracy and no external
    /// CLI dependencies.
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

    fn ppocrv6_files(self) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        match self {
            Self::VieSvtr => None,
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

fn ensure_cached_file(url: &str, dest: &Path) -> Result<(), String> {
    let exists_nonempty = fs::metadata(dest).is_ok_and(|m| m.len() > 0);
    if !exists_nonempty {
        download_file(url, dest)?;
    }
    Ok(())
}

/// Ensure all required ONNX files for `model` exist on disk, downloading them once if absent.
/// Returns `(det_path, rec_path, optional_dict_path)`.
pub fn ensure_model_files(
    model: OcrModel,
    model_dir: Option<&Path>,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let dir = model_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_model_dir);

    if model == OcrModel::VieSvtr {
        let det = dir.join(VIESVTR_DET_FILE);
        let rec = dir.join(VIESVTR_REC_FILE);
        ensure_cached_file(&format!("{HF_PPOCRV6_BASE}/{VIESVTR_DET_FILE}"), &det)?;
        ensure_cached_file(&format!("{HF_VIESVTR_BASE}/{VIESVTR_REC_FILE}"), &rec)?;
        return Ok((det, rec, None));
    }

    let (base_url, det_name, rec_name, dict_name) = model
        .ppocrv6_files()
        .ok_or_else(|| "missing ONNX model spec".to_string())?;
    let det = dir.join(det_name);
    let rec = dir.join(rec_name);
    let dict = dir.join(dict_name);

    for (name, path) in [(det_name, &det), (rec_name, &rec), (dict_name, &dict)] {
        ensure_cached_file(&format!("{base_url}/{name}"), path)?;
    }

    Ok((det, rec, Some(dict)))
}

/// Reusable OCR engine holding lazily initialized ONNX Runtime sessions.
pub struct OcrEngine {
    cfg: OcrConfig,
    oar: Mutex<Option<OAROCR>>,
    det: Mutex<Option<TextDetectionPredictor>>,
    viesvtr: Mutex<Option<Session>>,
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

    fn run_viesvtr(
        &self,
        bgra: &[u8],
        frame_w: usize,
        frame_h: usize,
        crop: Rect,
    ) -> Result<Vec<WordBox>, String> {
        let custom_paths = if let Some(dir) = self.cfg.model_dir.as_deref() {
            let (det_path, rec_path, _) = ensure_model_files(OcrModel::VieSvtr, Some(dir))?;
            Some((det_path, rec_path))
        } else {
            None
        };

        let det_boxes = {
            let mut guard = self
                .det
                .lock()
                .map_err(|_| "OCR detector mutex poisoned".to_string())?;
            if guard.is_none() {
                let det_source = match &custom_paths {
                    Some((det_path, _)) => ModelSource::Path(det_path.clone()),
                    None => ModelSource::Memory(Arc::from(bundled::BUNDLED_VIESVTR_DET)),
                };
                let det_cfg = TextDetectionConfig {
                    score_threshold: 0.2,
                    box_threshold: 0.45,
                    unclip_ratio: 1.5,
                    max_candidates: 3000,
                    limit_side_len: Some(1280),
                    ..TextDetectionConfig::default()
                };
                let predictor = TextDetectionPredictor::builder()
                    .with_config(det_cfg)
                    .build(det_source)
                    .map_err(|e| format!("failed to initialize PP-OCRv6 detector: {e}"))?;
                *guard = Some(predictor);
            }
            let predictor = guard.as_ref().unwrap();
            let det_scale = if (crop.w as i64) * (crop.h as i64) <= 640 * 480 {
                2
            } else {
                1
            };
            let rgb_img = bgra_to_rgb_image(bgra, frame_w, frame_h, crop, det_scale);
            let out = predictor
                .predict(vec![rgb_img])
                .map_err(|e| format!("PP-OCRv6 detection failed: {e}"))?;

            let mut boxes = Vec::new();
            if let Some(detections) = out.detections.first() {
                for d in detections {
                    let raw = bbox_to_rect(&d.bbox, crop.x, crop.y, det_scale);
                    if raw.w < 4 || raw.h < 6 {
                        continue;
                    }
                    // Modest padding preserves stacked Vietnamese diacritics without bleeding
                    // into adjacent lines.
                    let pad_x = (raw.h / 6).clamp(2, 6);
                    let pad_y = (raw.h / 8).clamp(2, 5);
                    let padded = Rect::new(
                        raw.x - pad_x,
                        raw.y - pad_y,
                        raw.w + pad_x * 2,
                        raw.h + pad_y * 2,
                    )
                    .clamp(frame_w as i32, frame_h as i32);
                    if padded.w >= 4 && padded.h >= 6 {
                        boxes.push(padded);
                    }
                }
            }
            dedup_line_rects(boxes)
        };

        let target_boxes = if det_boxes.is_empty() {
            let is_subregion = crop.w < frame_w as i32 || crop.h < frame_h as i32;
            if is_subregion && crop.w <= 960 && crop.h <= 180 {
                vec![crop]
            } else {
                return Ok(Vec::new());
            }
        } else {
            det_boxes
        };

        let mut sess_guard = self
            .viesvtr
            .lock()
            .map_err(|_| "VieSVTR recognizer mutex poisoned".to_string())?;
        if sess_guard.is_none() {
            let rec_source = match &custom_paths {
                Some((_, rec_path)) => ModelSource::Path(rec_path.clone()),
                None => ModelSource::Memory(Arc::from(bundled::BUNDLED_VIESVTR_REC)),
            };
            let session = load_session(rec_source)
                .map_err(|e| format!("failed to initialize VieSVTR v7 session: {e}"))?;
            *sess_guard = Some(session);
        }
        let session = sess_guard.as_mut().unwrap();

        recognize_lines_viesvtr(
            session,
            bgra,
            frame_w,
            frame_h,
            &target_boxes,
            self.cfg.min_conf,
        )
    }

    fn run_ppocrv6(
        &self,
        model: OcrModel,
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
            let (det, rec, Some(dict)) = ensure_model_files(model, self.cfg.model_dir.as_deref())?
            else {
                return Err("missing ONNX recognition dictionary".to_string());
            };

            let det_cfg = TextDetectionConfig {
                score_threshold: 0.2,
                box_threshold: if model == OcrModel::PpOcrV6Tiny {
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
// VieSVTR v7 recognition backend (PP-OCRv6 det + batched CTC ONNX recognizer)
// ---------------------------------------------------------------------------

fn dedup_line_rects(mut rects: Vec<Rect>) -> Vec<Rect> {
    rects.sort_by(|a, b| a.y.cmp(&b.y).then_with(|| a.x.cmp(&b.x)));
    let mut kept: Vec<Rect> = Vec::with_capacity(rects.len());
    for cand in rects {
        let cand_area = cand.area().max(1);
        let dup = kept.iter().any(|existing| {
            if !cand.intersects(*existing) {
                return false;
            }
            let inter = cand.intersection_area(*existing);
            let min_area = cand_area.min(existing.area().max(1));
            let containment = inter as f32 / min_area as f32;
            cand.iou(*existing) > 0.5 || containment > 0.85
        });
        if !dup {
            kept.push(cand);
        }
    }
    kept
}

/// Compute VieSVTR's target resized width for a line crop of size `(w, h)` (fixed height 64,
/// width rounded up to a multiple of 4 and clamped to `32..=1600`).
pub fn viesvtr_target_width(w: usize, h: usize) -> usize {
    let scaled = ((VIESVTR_HEIGHT as f64 * w as f64) / h.max(1) as f64).ceil() as usize;
    let aligned = scaled.div_ceil(VIESVTR_WIDTH_STRIDE) * VIESVTR_WIDTH_STRIDE;
    aligned.clamp(VIESVTR_MIN_WIDTH, VIESVTR_MAX_WIDTH)
}

/// Detect whether a cropped RGB text line is light text on a dark UI background (e.g., terminal
/// or dark-theme editor). Inverting clearly dark-background crops raises VieSVTR's confidence
/// while leaving normal light/colored documents untouched.
pub fn is_dark_rgb_crop(crop: &RgbImage) -> bool {
    let w = crop.width() as usize;
    let h = crop.height() as usize;
    if w == 0 || h == 0 {
        return false;
    }

    let luma_of = |p: &Rgb<u8>| -> u8 {
        ((77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8) as u8
    };

    let mut border = Vec::with_capacity(w * 2 + h * 2);
    for x in 0..w {
        border.push(luma_of(crop.get_pixel(x as u32, 0)));
        if h > 1 {
            border.push(luma_of(crop.get_pixel(x as u32, (h - 1) as u32)));
        }
    }
    for y in 1..h.saturating_sub(1) {
        border.push(luma_of(crop.get_pixel(0, y as u32)));
        if w > 1 {
            border.push(luma_of(crop.get_pixel((w - 1) as u32, y as u32)));
        }
    }
    border.sort_unstable();
    let bg = border.get(border.len() / 2).copied().unwrap_or(255);
    if bg >= 112 {
        return false;
    }

    let mut hist = [0usize; 256];
    for p in crop.pixels() {
        hist[luma_of(p) as usize] += 1;
    }
    let total = w * h;
    let p_count = (total / 50).max(1);

    let mut acc = 0usize;
    let mut p2 = 0u8;
    for (v, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if acc >= p_count {
            p2 = v as u8;
            break;
        }
    }
    acc = 0;
    let mut p98 = 255u8;
    for (v, &cnt) in hist.iter().enumerate().rev() {
        acc += cnt;
        if acc >= p_count {
            p98 = v as u8;
            break;
        }
    }

    let dark_dist = bg.saturating_sub(p2);
    let light_dist = p98.saturating_sub(bg);
    light_dist > dark_dist.saturating_add(24)
}

struct PreparedLine {
    src_rect: Rect,
    resized: RgbImage,
    tw: usize,
    pad_rgb: [f32; 3],
}

fn prepare_viesvtr_line(bgra: &[u8], frame_w: usize, frame_h: usize, rect: Rect) -> PreparedLine {
    let mut crop = bgra_to_rgb_image(bgra, frame_w, frame_h, rect, 1);
    if is_dark_rgb_crop(&crop) {
        for p in crop.pixels_mut() {
            *p = Rgb([255 - p[0], 255 - p[1], 255 - p[2]]);
        }
    }

    let cw = crop.width() as usize;
    let ch = crop.height() as usize;
    let tw = viesvtr_target_width(cw, ch);
    let filter = if ch > VIESVTR_HEIGHT {
        FilterType::CatmullRom
    } else {
        FilterType::Triangle
    };
    let resized = resize(&crop, tw as u32, VIESVTR_HEIGHT as u32, filter);

    // Estimate right-edge background color so batch right-padding doesn't create an artificial
    // high-contrast seam at `x = tw`.
    let mut rs = [0u8; VIESVTR_HEIGHT];
    let mut gs = [0u8; VIESVTR_HEIGHT];
    let mut bs = [0u8; VIESVTR_HEIGHT];
    let rx = (tw - 1) as u32;
    for y in 0..VIESVTR_HEIGHT {
        let p = resized.get_pixel(rx, y as u32);
        rs[y] = p[0];
        gs[y] = p[1];
        bs[y] = p[2];
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = VIESVTR_HEIGHT / 2;
    let pad_rgb = [
        (rs[mid] as f32 / 255.0 - 0.5) / 0.5,
        (gs[mid] as f32 / 255.0 - 0.5) / 0.5,
        (bs[mid] as f32 / 255.0 - 0.5) / 0.5,
    ];

    PreparedLine {
        src_rect: rect,
        resized,
        tw,
        pad_rgb,
    }
}

/// Greedy-decode one VieSVTR CTC logit slice (`steps x n_cls`) into space-delimited [`WordBox`]es
/// with exact horizontal CTC timestep spans projected back onto `src_rect`.
pub fn decode_viesvtr_words(
    logits: &[f32],
    valid_steps: usize,
    n_cls: usize,
    src_rect: Rect,
    min_conf_pct: f32,
    out: &mut Vec<WordBox>,
) {
    if valid_steps == 0 || n_cls <= 1 || src_rect.is_empty() {
        return;
    }
    let vocab = VIESVTR_VOCAB.as_slice();

    struct EmittedChar {
        ch: char,
        start_t: usize,
        end_t: usize,
        prob: f32,
    }

    let mut chars: Vec<EmittedChar> = Vec::new();
    let mut prev_id = 0usize;

    for t in 0..valid_steps {
        let row = &logits[t * n_cls..(t + 1) * n_cls];
        let mut best_id = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_id = i;
            }
        }

        if best_id != 0 && best_id - 1 < vocab.len() {
            let sum_exp: f32 = row.iter().map(|&v| (v - best_val).exp()).sum();
            let prob = 1.0 / sum_exp;
            if best_id == prev_id {
                if let Some(last) = chars.last_mut() {
                    last.end_t = t;
                    if prob > last.prob {
                        last.prob = prob;
                    }
                }
            } else {
                chars.push(EmittedChar {
                    ch: vocab[best_id - 1],
                    start_t: t,
                    end_t: t,
                    prob,
                });
            }
        }
        prev_id = best_id;
    }

    if chars.is_empty() {
        return;
    }

    // Group non-whitespace runs into words.
    let mut words_tmp: Vec<WordBox> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].ch.is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        while i < chars.len() && !chars[i].ch.is_whitespace() {
            i += 1;
        }
        let end = i;

        let mut text = String::with_capacity(end - start);
        let mut prob_sum = 0.0f32;
        for ec in &chars[start..end] {
            text.push(ec.ch);
            prob_sum += ec.prob;
        }
        let conf_pct = (prob_sum / (end - start) as f32) * 100.0;
        if conf_pct < min_conf_pct {
            continue;
        }

        let t0 = chars[start].start_t;
        let t1 = chars[end - 1].end_t + 1;
        let steps_f = valid_steps as f32;
        let x0 = src_rect.x + ((t0 as f32 / steps_f) * src_rect.w as f32).floor() as i32;
        let x1 = src_rect.x + ((t1 as f32 / steps_f) * src_rect.w as f32).ceil() as i32;
        let clamped_x0 = x0.clamp(src_rect.x, src_rect.x2().saturating_sub(1));
        let clamped_x1 = x1.clamp(clamped_x0 + 1, src_rect.x2().max(clamped_x0 + 1));
        let word_rect = Rect::new(clamped_x0, src_rect.y, clamped_x1 - clamped_x0, src_rect.h);
        words_tmp.push(WordBox::new(word_rect, text, conf_pct));
    }

    // Filter obvious standalone UI-icon false positives (tiny near-square crops whose entire
    // output is 1-2 low-confidence punctuation/symbol glyphs).
    if words_tmp.len() == 1 {
        let w = &words_tmp[0];
        let has_alnum = w.text.chars().any(char::is_alphanumeric);
        let is_small_icon = src_rect.w * 10 <= src_rect.h * 16 && src_rect.h <= 46;
        if !has_alnum && w.char_count <= 2 && w.conf < 80.0 {
            return;
        }
        if is_small_icon && w.char_count <= 2 && w.conf < 65.0 {
            return;
        }
    }

    out.extend(words_tmp);
}

fn recognize_lines_viesvtr(
    session: &mut Session,
    bgra: &[u8],
    frame_w: usize,
    frame_h: usize,
    rects: &[Rect],
    min_conf_pct: f32,
) -> Result<Vec<WordBox>, String> {
    let mut prepared: Vec<PreparedLine> = rects
        .iter()
        .map(|&r| prepare_viesvtr_line(bgra, frame_w, frame_h, r))
        .collect();

    // Sort by width so batches group similar-width lines with minimal right-padding waste.
    prepared.sort_by_key(|p| p.tw);

    let mut words = Vec::new();
    let mut idx = 0usize;
    while idx < prepared.len() {
        let min_tw = prepared[idx].tw;
        let max_allowed_tw = (min_tw * 3 / 2 + 64).min(VIESVTR_MAX_WIDTH);
        let mut end = idx + 1;
        while end < prepared.len()
            && end - idx < VIESVTR_MAX_BATCH
            && prepared[end].tw <= max_allowed_tw
        {
            end += 1;
        }

        let batch = &prepared[idx..end];
        let bsz = batch.len();
        let batch_w = batch.last().unwrap().tw;
        let plane = VIESVTR_HEIGHT * batch_w;
        let mut data = vec![0.0f32; bsz * 3 * plane];

        for (bi, item) in batch.iter().enumerate() {
            let base = bi * 3 * plane;
            for y in 0..VIESVTR_HEIGHT {
                let row_off = y * batch_w;
                for x in 0..item.tw {
                    let p = item.resized.get_pixel(x as u32, y as u32);
                    let pos = row_off + x;
                    data[base + pos] = (p[0] as f32 / 255.0 - 0.5) / 0.5;
                    data[base + plane + pos] = (p[1] as f32 / 255.0 - 0.5) / 0.5;
                    data[base + 2 * plane + pos] = (p[2] as f32 / 255.0 - 0.5) / 0.5;
                }
                for x in item.tw..batch_w {
                    let pos = row_off + x;
                    data[base + pos] = item.pad_rgb[0];
                    data[base + plane + pos] = item.pad_rgb[1];
                    data[base + 2 * plane + pos] = item.pad_rgb[2];
                }
            }
        }

        let tensor = Tensor::from_array(([bsz, 3, VIESVTR_HEIGHT, batch_w], data))
            .map_err(|e| format!("VieSVTR input tensor failed: {e}"))?;
        let outputs = session
            .run(ort::inputs![tensor])
            .map_err(|e| format!("VieSVTR inference failed: {e}"))?;
        let (shape, logits) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("VieSVTR output extract failed: {e}"))?;

        if shape.len() != 3 || shape[0] as usize != bsz {
            return Err(format!("unexpected VieSVTR output shape: {shape:?}"));
        }
        let total_steps = shape[1] as usize;
        let n_cls = shape[2] as usize;
        let item_stride = total_steps * n_cls;

        for (bi, item) in batch.iter().enumerate() {
            let valid_steps = (item.tw / VIESVTR_WIDTH_STRIDE).min(total_steps);
            let slice = &logits[bi * item_stride..(bi + 1) * item_stride];
            decode_viesvtr_words(
                slice,
                valid_steps,
                n_cls,
                item.src_rect,
                min_conf_pct,
                &mut words,
            );
        }

        idx = end;
    }

    Ok(words)
}
