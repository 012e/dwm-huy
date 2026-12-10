//! Pure-Rust font discovery, fallback, shaping metrics, and glyph rasterization
//! powered by `fontdb` + `swash` (zero Xft / fontconfig C linking on Windows or Linux).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::Arc;

use fontdb::{Database, Family, ID as FontId, Query, Source as FontSource, Style, Weight};
use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::{Content, Image as GlyphImage};
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef};

use crate::core::config::RgbColor;
use crate::core::layout::TextMeasurer;
use crate::core::result::{CompResult, Die};
use crate::render::Canvas;

const DEFAULT_PT_SIZE: f32 = 12.0;
const DEFAULT_DPI: f32 = 96.0;

struct LoadedFont {
    data: Arc<Vec<u8>>,
    offset: u32,
    key: CacheKey,
    charmap_proxy: CharmapProxy,
    metrics_proxy: MetricsProxy,
    px_size: f32,
    height: u32,
    ascent: i32,
    charmap_cache: HashMap<u32, (u16, f32)>,
    glyph_cache: HashMap<u16, Option<GlyphImage>>,
}

impl LoadedFont {
    fn from_bytes(data: Arc<Vec<u8>>, face_index: u32, px_size: f32) -> Option<Self> {
        let data_ref = FontDataRef::new(&data)?;
        let font_ref = data_ref.get(face_index as usize)?;
        let offset = font_ref.offset;
        let key = font_ref.key;
        let charmap_proxy = CharmapProxy::from_font(&font_ref);
        let metrics_proxy = MetricsProxy::from_font(&font_ref);
        let metrics = metrics_proxy.materialize_metrics(&font_ref, &[]).scale(px_size);
        let ascent = metrics.ascent.ceil().max(1.0) as i32;
        let descent = metrics.descent.ceil().max(0.0) as i32;
        let height = (ascent + descent).max(1) as u32;

        Some(Self {
            data,
            offset,
            key,
            charmap_proxy,
            metrics_proxy,
            px_size,
            height,
            ascent,
            charmap_cache: HashMap::new(),
            glyph_cache: HashMap::new(),
        })
    }

    #[inline]
    fn font_ref(&self) -> FontRef<'_> {
        FontRef {
            data: &self.data,
            offset: self.offset,
            key: self.key,
        }
    }

    fn lookup_cp(&mut self, cp: u32) -> (u16, f32) {
        if let Some(&entry) = self.charmap_cache.get(&cp) {
            return entry;
        }
        let fr = self.font_ref();
        let gid = self.charmap_proxy.materialize(&fr).map(cp);
        let adv = self
            .metrics_proxy
            .materialize_glyph_metrics(&fr, &[])
            .scale(self.px_size)
            .advance_width(gid);
        let entry = (gid, adv);
        self.charmap_cache.insert(cp, entry);
        entry
    }

    fn render_glyph(&mut self, scale_ctx: &mut ScaleContext, gid: u16) -> Option<&GlyphImage> {
        if !self.glyph_cache.contains_key(&gid) {
            let fr = self.font_ref();
            let mut scaler = scale_ctx
                .builder(fr)
                .size(self.px_size)
                .hint(true)
                .build();
            let renderer = Render::new(&[
                SwashSource::ColorOutline(0),
                SwashSource::ColorBitmap(StrikeWith::BestFit),
                SwashSource::Outline,
            ]);
            let rendered = renderer.render(&mut scaler, gid);
            self.glyph_cache.insert(gid, rendered);
        }
        self.glyph_cache.get(&gid).and_then(Option::as_ref)
    }
}

/// Parsed font specification supporting dmenu/fontconfig strings like:
/// `"Iosevka Nerd Font:size=20"`, `"monospace:pixelsize=18:bold"`, `"Segoe UI-16"`.
#[derive(Debug, Clone, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub px_size: f32,
    pub weight: Weight,
    pub style: Style,
}

impl FontSpec {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim().trim_end_matches('\0');
        let mut parts = trimmed.split(':');
        let head = parts.next().unwrap_or("").trim();

        let mut family = head.to_owned();
        let mut pt_size: Option<f32> = None;
        let mut px_size: Option<f32> = None;
        let mut weight = Weight::NORMAL;
        let mut style = Style::Normal;

        // Support legacy "Family-14" suffix syntax
        if let Some(dash) = head.rfind('-') {
            if let Ok(sz) = head[dash + 1..].trim().parse::<f32>() {
                if sz > 0.0 && sz < 400.0 {
                    family = head[..dash].trim().to_owned();
                    pt_size = Some(sz);
                }
            }
        }

        for opt in parts {
            let opt = opt.trim();
            if opt.is_empty() {
                continue;
            }
            if let Some((k, v)) = opt.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "size" => {
                        if let Ok(s) = val.parse::<f32>() {
                            if s > 0.0 {
                                pt_size = Some(s);
                            }
                        }
                    }
                    "pixelsize" => {
                        if let Ok(s) = val.parse::<f32>() {
                            if s > 0.0 {
                                px_size = Some(s);
                            }
                        }
                    }
                    "weight" => match val.to_ascii_lowercase().as_str() {
                        "bold" | "700" => weight = Weight::BOLD,
                        "semibold" | "demibold" | "600" => weight = Weight::SEMIBOLD,
                        "medium" | "500" => weight = Weight::MEDIUM,
                        "light" | "300" => weight = Weight::LIGHT,
                        _ => {}
                    },
                    "style" | "slant" => {
                        let lower = val.to_ascii_lowercase();
                        if lower.contains("bold") {
                            weight = Weight::BOLD;
                        }
                        if lower.contains("italic") {
                            style = Style::Italic;
                        } else if lower.contains("oblique") {
                            style = Style::Oblique;
                        }
                    }
                    _ => {}
                }
            } else {
                match opt.to_ascii_lowercase().as_str() {
                    "bold" => weight = Weight::BOLD,
                    "italic" => style = Style::Italic,
                    "oblique" => style = Style::Oblique,
                    _ => {}
                }
            }
        }

        let resolved_px = px_size
            .unwrap_or_else(|| pt_size.unwrap_or(DEFAULT_PT_SIZE) * (DEFAULT_DPI / 72.0));

        Self {
            family,
            px_size: resolved_px.max(6.0),
            weight,
            style,
        }
    }
}

/// Cross-platform pure-Rust font engine managing primary + fallback faces and glyph caching.
pub struct FontEngine {
    db: Database,
    fonts: Vec<LoadedFont>,
    loaded_ids: HashSet<FontId>,
    fallback_candidates: Vec<FontId>,
    fallback_cursor: usize,
    base_px_size: f32,
    scale_ctx: ScaleContext,
    /// Cache: Unicode codepoint -> `(font_idx, glyph_id, advance_width)`.
    cp_cache: HashMap<u32, (usize, u16, f32)>,
}

impl FontEngine {
    pub fn new(fontstrings: &[String]) -> CompResult<Self> {
        let mut db = Database::new();
        db.load_system_fonts();

        let mut engine = Self {
            db,
            fonts: Vec::new(),
            loaded_ids: HashSet::new(),
            fallback_candidates: Vec::new(),
            fallback_cursor: 0,
            base_px_size: DEFAULT_PT_SIZE * (DEFAULT_DPI / 72.0),
            scale_ctx: ScaleContext::new(),
            cp_cache: HashMap::new(),
        };

        for (idx, raw) in fontstrings.iter().enumerate() {
            let spec = FontSpec::parse(raw);
            if idx == 0 {
                engine.base_px_size = spec.px_size;
            }
            if let Some(id) = engine.query_face(&spec) {
                let _ = engine.load_face(id, spec.px_size);
            }
        }

        // If none of the requested fonts matched on this machine, fall back to common generic families.
        if engine.fonts.is_empty() {
            let defaults = [
                Family::Monospace,
                Family::SansSerif,
                Family::Serif,
            ];
            for fam in defaults {
                let query = Query {
                    families: &[fam],
                    weight: Weight::NORMAL,
                    style: Style::Normal,
                    ..Query::default()
                };
                if let Some(id) = engine.db.query(&query) {
                    if engine.load_face(id, engine.base_px_size) {
                        break;
                    }
                }
            }
        }

        // Last resort: load any regular face present in the system font database.
        if engine.fonts.is_empty() {
            let any_id = engine
                .db
                .faces()
                .find(|f| f.style == Style::Normal && f.weight == Weight::NORMAL)
                .or_else(|| engine.db.faces().next())
                .map(|f| f.id);
            if let Some(id) = any_id {
                engine.load_face(id, engine.base_px_size);
            }
        }

        if engine.fonts.is_empty() {
            return Die::stderr("error, cannot load any system font".to_owned());
        }

        // Build ordered fallback candidate list (regular faces first for fast glyph lookup).
        let mut regular = Vec::new();
        let mut other = Vec::new();
        for face in engine.db.faces() {
            if engine.loaded_ids.contains(&face.id) {
                continue;
            }
            if face.style == Style::Normal && face.weight == Weight::NORMAL {
                regular.push(face.id);
            } else {
                other.push(face.id);
            }
        }
        regular.extend(other);
        engine.fallback_candidates = regular;

        Ok(engine)
    }

    fn query_face(&self, spec: &FontSpec) -> Option<FontId> {
        let fam_lower = spec.family.to_ascii_lowercase();
        let families: Vec<Family<'_>> = match fam_lower.as_str() {
            "" | "monospace" | "mono" => vec![Family::Monospace],
            "sans" | "sans-serif" | "sans serif" => vec![Family::SansSerif],
            "serif" => vec![Family::Serif],
            _ => vec![Family::Name(&spec.family)],
        };

        let query = Query {
            families: &families,
            weight: spec.weight,
            style: spec.style,
            ..Query::default()
        };
        if let Some(id) = self.db.query(&query) {
            return Some(id);
        }

        // Fuzzy prefix match on family name (helpful for e.g. "Iosevka Nerd Font" vs "Iosevka NF").
        if !spec.family.is_empty() {
            let needle = fam_lower;
            let best = self
                .db
                .faces()
                .filter(|f| {
                    f.families
                        .iter()
                        .any(|(name, _)| name.to_ascii_lowercase().contains(&needle))
                })
                .min_by_key(|f| {
                    let style_pen = if f.style == spec.style { 0 } else { 1 };
                    let weight_pen = (f.weight.0 as i32 - spec.weight.0 as i32).abs();
                    (style_pen, weight_pen)
                });
            if let Some(face) = best {
                return Some(face.id);
            }
        }
        None
    }

    fn load_face(&mut self, id: FontId, px_size: f32) -> bool {
        if self.loaded_ids.contains(&id) {
            return false;
        }
        let Some(face) = self.db.face(id) else {
            return false;
        };
        let index = face.index;
        let bytes_opt: Option<Arc<Vec<u8>>> = match &face.source {
            FontSource::File(path) => fs::read(path).ok().map(Arc::new),
            FontSource::Binary(bin) => Some(Arc::new(bin.as_ref().as_ref().to_vec())),
        };
        let Some(bytes) = bytes_opt else {
            return false;
        };
        let Some(loaded) = LoadedFont::from_bytes(bytes, index, px_size) else {
            return false;
        };
        self.loaded_ids.insert(id);
        self.fonts.push(loaded);
        true
    }

    pub fn max_font_height(&self) -> u32 {
        self.fonts.iter().map(|f| f.height).max().unwrap_or(16)
    }

    /// Resolve a Unicode codepoint to `(font_idx, glyph_id, advance)`.
    /// Searches loaded fonts first, then lazily probes system fallback fonts.
    fn resolve_cp(&mut self, cp: u32) -> (usize, u16, f32) {
        if let Some(&cached) = self.cp_cache.get(&cp) {
            return cached;
        }

        for idx in 0..self.fonts.len() {
            let (gid, adv) = self.fonts[idx].lookup_cp(cp);
            if gid != 0 {
                let entry = (idx, gid, adv);
                self.cp_cache.insert(cp, entry);
                return entry;
            }
        }

        // Lazily scan fallback system fonts until we find one containing this glyph.
        while self.fallback_cursor < self.fallback_candidates.len() {
            let id = self.fallback_candidates[self.fallback_cursor];
            self.fallback_cursor += 1;
            if self.load_face(id, self.base_px_size) {
                let idx = self.fonts.len() - 1;
                let (gid, adv) = self.fonts[idx].lookup_cp(cp);
                if gid != 0 {
                    let entry = (idx, gid, adv);
                    self.cp_cache.insert(cp, entry);
                    return entry;
                }
            }
        }

        // Not found anywhere: render the missing-glyph box from primary font.
        let (_, adv) = self.fonts[0].lookup_cp(cp);
        let entry = (0, 0, adv);
        self.cp_cache.insert(cp, entry);
        entry
    }

    /// Draw `text` inside `[x, x + w) x [y, y + h)` with background fill `bg`, left padding `lpad`,
    /// right padding `rpad`, and automatic `...` truncation when it overflows.
    ///
    /// Returns `(end_x, truncated_text_width_before_ellipsis)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        rpad: u32,
        text: &str,
        fg: RgbColor,
        bg: RgbColor,
    ) -> (i32, Option<i32>) {
        canvas.fill_rect(x, y, w, h, bg);
        if text.is_empty() || w == 0 || h == 0 {
            return (x + w as i32, None);
        }

        let start_x = x + lpad as i32;
        let avail_w = w.saturating_sub(lpad).saturating_sub(rpad) as f32;

        // Collect resolved glyph runs.
        let mut glyphs: Vec<(usize, u16, f32)> = Vec::with_capacity(text.len());
        let mut total_w = 0.0f32;
        for ch in text.chars() {
            let g = self.resolve_cp(ch as u32);
            total_w += g.2;
            glyphs.push(g);
        }

        let mut truncated_prefix_w: Option<i32> = None;
        if total_w > avail_w && avail_w > 0.0 {
            let dot = self.resolve_cp('.' as u32);
            let elip_w = dot.2 * 3.0;
            let mut prefix_w = total_w;
            while !glyphs.is_empty() && prefix_w + elip_w > avail_w {
                if let Some(popped) = glyphs.pop() {
                    prefix_w -= popped.2;
                }
            }
            truncated_prefix_w = Some(prefix_w.round() as i32);
            if elip_w <= avail_w {
                glyphs.push(dot);
                glyphs.push(dot);
                glyphs.push(dot);
            }
        }

        let clip_x0 = x;
        let clip_y0 = y;
        let clip_x1 = x + w as i32;
        let clip_y1 = y + h as i32;

        let mut pen_x = start_x as f32;
        for (font_idx, gid, adv) in glyphs {
            let font_h = self.fonts[font_idx].height as i32;
            let ascent = self.fonts[font_idx].ascent;
            let baseline_y = y + (h as i32 - font_h) / 2 + ascent;

            if let Some(img) = self.fonts[font_idx].render_glyph(&mut self.scale_ctx, gid) {
                let gx = pen_x.round() as i32 + img.placement.left;
                let gy = baseline_y - img.placement.top;
                let gw = img.placement.width;
                let gh = img.placement.height;
                match img.content {
                    Content::Mask => {
                        canvas.blend_mask(
                            gx, gy, gw, gh, &img.data, fg, clip_x0, clip_y0, clip_x1, clip_y1,
                        );
                    }
                    Content::Color => {
                        canvas.blend_rgba(
                            gx, gy, gw, gh, &img.data, clip_x0, clip_y0, clip_x1, clip_y1,
                        );
                    }
                    Content::SubpixelMask => {
                        // Convert RGB subpixel mask to average alpha coverage.
                        let alpha: Vec<u8> = img
                            .data
                            .chunks_exact(3)
                            .map(|c| ((c[0] as u16 + c[1] as u16 + c[2] as u16) / 3) as u8)
                            .collect();
                        canvas.blend_mask(
                            gx, gy, gw, gh, &alpha, fg, clip_x0, clip_y0, clip_x1, clip_y1,
                        );
                    }
                }
            }
            pen_x += adv;
        }

        (x + w as i32, truncated_prefix_w)
    }
}

impl TextMeasurer for FontEngine {
    fn measure_text(&mut self, text: &str) -> i32 {
        let mut total = 0.0f32;
        for ch in text.chars() {
            let (_, _, adv) = self.resolve_cp(ch as u32);
            total += adv;
        }
        total.round() as i32
    }

    fn font_height(&self) -> u32 {
        self.max_font_height()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fontconfig_and_legacy_font_specs() {
        let s1 = FontSpec::parse("Iosevka Nerd Font:size=20");
        assert_eq!(s1.family, "Iosevka Nerd Font");
        assert!((s1.px_size - 20.0 * (96.0 / 72.0)).abs() < 0.01);
        assert_eq!(s1.weight, Weight::NORMAL);

        let s2 = FontSpec::parse("monospace:pixelsize=18:bold:italic");
        assert_eq!(s2.family, "monospace");
        assert!((s2.px_size - 18.0).abs() < 0.01);
        assert_eq!(s2.weight, Weight::BOLD);
        assert_eq!(s2.style, Style::Italic);

        let s3 = FontSpec::parse("Terminus-14");
        assert_eq!(s3.family, "Terminus");
        assert!((s3.px_size - 14.0 * (96.0 / 72.0)).abs() < 0.01);
    }
}
