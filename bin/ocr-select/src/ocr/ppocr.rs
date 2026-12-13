//! PP-OCRv6 (`Tiny`, `Small`, `Medium`) pipeline via `oar-ocr`.

use oar_ocr::domain::TextRegion;
use oar_ocr::domain::tasks::TextDetectionConfig;
use oar_ocr::oarocr::OAROCRBuilder;
use x11_overlay::geom::Rect;

use super::models::ensure_model_files;
use super::{OcrEngine, OcrModel, WordBox, bbox_to_rect, bgra_to_rgb_image};

impl OcrEngine {
    pub(crate) fn run_ppocrv6(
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
