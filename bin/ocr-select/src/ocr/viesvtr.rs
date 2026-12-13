//! VieSVTR v7 recognition backend (PP-OCRv6 DBNet++ detection + batched CTC ONNX recognizer).

use std::sync::{Arc, LazyLock};

use image::imageops::{FilterType, resize};
use image::{Rgb, RgbImage};
use oar_ocr::core::{ModelSource, load_session};
use oar_ocr::domain::tasks::TextDetectionConfig;
use oar_ocr::predictors::TextDetectionPredictor;
use ort::session::Session;
use ort::value::Tensor;
use x11_overlay::geom::Rect;

use super::models::{bundled, ensure_model_files};
use super::{OcrEngine, OcrModel, WordBox, bbox_to_rect, bgra_to_rgb_image};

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

impl OcrEngine {
    pub(crate) fn run_viesvtr(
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
}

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
        let clamped_x0 = x0.clamp(src_rect.x, src_rect.right().saturating_sub(1));
        let clamped_x1 = x1.clamp(clamped_x0 + 1, src_rect.right().max(clamped_x0 + 1));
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
