//! Pure-Rust font discovery, fallback, shaping metrics, and glyph rasterization
//! powered by `swash` + lazy `fontdb` (zero Xft / fontconfig C linking on Windows or Linux).
//!
//! Startup fast path:
//! 1. Scan only filenames in standard system font directories (`find_font_direct`) and verify
//!    matching candidates by memory-mapping only the matched font file(s) (`mmap` on Unix).
//! 2. On Unix, fall back to `fc-match` (backed by Fontconfig's pre-built binary cache) for
//!    generic families (`monospace`, `sans-serif`, `serif`) or aliased/unusual filenames.
//! 3. Only initialize `fontdb::Database::load_system_fonts()` lazily as a last resort.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use dwm_font::FontSpec;
#[cfg(unix)]
use dwm_font::{fc_match_query, fc_pattern_for_spec};
use dwm_font::{find_font_direct_with, FontFace, DEFAULT_DPI, DEFAULT_PT_SIZE};
use fontdb::{Database, Family, Query, Source as FontSource, Style, Weight, ID as FontId};
use swash::scale::image::Content;
use swash::scale::ScaleContext;

use crate::core::config::RgbColor;
use crate::core::layout::TextMeasurer;
use crate::core::result::{CompResult, Die};
use crate::render::Canvas;

/// Read-only backing storage for font files.
///
/// On Unix, files are memory-mapped with `MAP_PRIVATE` so the kernel demand-pages only the
/// tables/glyphs actually touched (typically <1 MB of a 14 MB Nerd Font) as shared clean file
/// pages rather than copying the entire file into private anonymous heap memory.
enum FontBytes {
    #[cfg(unix)]
    Mmap {
        ptr: *const u8,
        len: usize,
    },
    Owned(Vec<u8>),
}

// SAFETY: `Mmap` holds an immutable read-only mapping (`PROT_READ | MAP_PRIVATE`) that remains
// valid for the entire lifetime of `FontBytes` and is unmapped only in `Drop`.
unsafe impl Send for FontBytes {}
unsafe impl Sync for FontBytes {}

impl FontBytes {
    fn from_path(path: &Path) -> Option<Arc<Self>> {
        #[cfg(unix)]
        {
            if let Some(mapped) = Self::mmap_file(path) {
                return Some(Arc::new(mapped));
            }
        }
        fs::read(path).ok().map(|v| Arc::new(Self::Owned(v)))
    }

    #[cfg(unix)]
    fn mmap_file(path: &Path) -> Option<Self> {
        use std::os::unix::io::AsRawFd;

        let file = File::open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if len == 0 {
            return None;
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return None;
        }
        Some(Self::Mmap {
            ptr: ptr as *const u8,
            len,
        })
    }
}

impl Deref for FontBytes {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            #[cfg(unix)]
            Self::Mmap { ptr, len } => unsafe { std::slice::from_raw_parts(*ptr, *len) },
            Self::Owned(v) => v.as_slice(),
        }
    }
}

impl AsRef<[u8]> for FontBytes {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Drop for FontBytes {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Self::Mmap { ptr, len } = *self {
            unsafe {
                libc::munmap(ptr as *mut libc::c_void, len);
            }
        }
    }
}

type LoadedFont = FontFace<FontBytes>;

/// Cross-platform pure-Rust font engine managing primary + fallback faces and glyph caching.
pub struct FontEngine {
    db: Option<Database>,
    fonts: Vec<LoadedFont>,
    loaded_ids: HashSet<FontId>,
    loaded_files: HashSet<(PathBuf, u32)>,
    fallback_candidates: Vec<FontId>,
    fallback_built: bool,
    fallback_cursor: usize,
    base_px_size: f32,
    scale_ctx: ScaleContext,
    /// Fast O(1) lookup table for ASCII codepoints `0..128`.
    ascii_cache: [Option<(usize, u16, f32)>; 128],
    /// Cache: non-ASCII Unicode codepoint -> `(font_idx, glyph_id, advance_width)`.
    cp_cache: HashMap<u32, (usize, u16, f32)>,
}

impl FontEngine {
    pub fn new(fontstrings: &[String]) -> CompResult<Self> {
        let mut engine = Self {
            db: None,
            fonts: Vec::new(),
            loaded_ids: HashSet::new(),
            loaded_files: HashSet::new(),
            fallback_candidates: Vec::new(),
            fallback_built: false,
            fallback_cursor: 0,
            base_px_size: DEFAULT_PT_SIZE * (DEFAULT_DPI / 72.0),
            scale_ctx: ScaleContext::new(),
            ascii_cache: [None; 128],
            cp_cache: HashMap::new(),
        };

        for (idx, raw) in fontstrings.iter().enumerate() {
            let spec = FontSpec::parse(raw);
            if idx == 0 {
                engine.base_px_size = spec.px_size;
            }
            engine.load_spec(&spec);
        }

        // If none of the requested fonts matched via fast path, try generic fontconfig/fontdb.
        if engine.fonts.is_empty() {
            #[cfg(unix)]
            {
                for fam in ["monospace", "sans-serif", "serif"] {
                    if let Some((_, path, index)) = fc_match_query(fam) {
                        if engine.load_path(&path, index, engine.base_px_size) {
                            break;
                        }
                    }
                }
            }
        }

        if engine.fonts.is_empty() {
            engine.ensure_fontdb();
            let defaults = [Family::Monospace, Family::SansSerif, Family::Serif];
            for fam in defaults {
                let id = engine.db.as_ref().and_then(|db| {
                    db.query(&Query {
                        families: &[fam],
                        weight: Weight::NORMAL,
                        style: Style::Normal,
                        ..Query::default()
                    })
                });
                if let Some(id) = id {
                    if engine.load_face(id, engine.base_px_size) {
                        break;
                    }
                }
            }
        }

        // Last resort: load any regular face present in the system font database.
        if engine.fonts.is_empty() {
            engine.ensure_fontdb();
            let any_id = engine.db.as_ref().and_then(|db| {
                db.faces()
                    .find(|f| f.style == Style::Normal && f.weight == Weight::NORMAL)
                    .or_else(|| db.faces().next())
                    .map(|f| f.id)
            });
            if let Some(id) = any_id {
                engine.load_face(id, engine.base_px_size);
            }
        }

        if engine.fonts.is_empty() {
            return Die::stderr("error, cannot load any system font".to_owned());
        }

        Ok(engine)
    }

    fn load_spec(&mut self, spec: &FontSpec) -> bool {
        // 1. Zero-fork direct filename lookup + mmap (~0.2 ms)
        if let Some((path, index, data)) = find_font_direct_with(spec, FontBytes::from_path) {
            if self.loaded_files.contains(&(path.clone(), index))
                || self.load_bytes_for_path(path, index, data, spec.px_size)
            {
                return true;
            }
        }

        // 2. Unix Fontconfig binary-cache query via `fc-match` (~5-10 ms, handles generics/aliases)
        #[cfg(unix)]
        {
            let pat = fc_pattern_for_spec(spec);
            if let Some((_, path, index)) = fc_match_query(&pat) {
                if self.loaded_files.contains(&(path.clone(), index))
                    || self.load_path(&path, index, spec.px_size)
                {
                    return true;
                }
            }
        }

        // 3. Lazy full `fontdb` scan fallback (handles non-standard names / Windows / no fc-match)
        self.ensure_fontdb();
        if let Some(id) = self.query_face(spec) {
            return self.loaded_ids.contains(&id) || self.load_face(id, spec.px_size);
        }
        false
    }

    fn ensure_fontdb(&mut self) {
        if self.db.is_none() {
            let mut db = Database::new();
            db.load_system_fonts();
            self.db = Some(db);
        }
    }

    fn ensure_fallback_candidates(&mut self) {
        if self.fallback_built {
            return;
        }
        self.ensure_fontdb();
        if let Some(ref db) = self.db {
            let mut regular = Vec::new();
            let mut other = Vec::new();
            for face in db.faces() {
                if self.loaded_ids.contains(&face.id) {
                    continue;
                }
                if let FontSource::File(ref path) = face.source {
                    if self.loaded_files.contains(&(path.clone(), face.index)) {
                        self.loaded_ids.insert(face.id);
                        continue;
                    }
                }
                if face.style == Style::Normal && face.weight == Weight::NORMAL {
                    regular.push(face.id);
                } else {
                    other.push(face.id);
                }
            }
            regular.extend(other);
            self.fallback_candidates = regular;
        }
        self.fallback_built = true;
    }

    fn query_face(&self, spec: &FontSpec) -> Option<FontId> {
        let db = self.db.as_ref()?;
        let fam_lower = spec.family.to_ascii_lowercase();
        let families: Vec<Family<'_>> = match fam_lower.as_str() {
            "" | "monospace" | "mono" => vec![Family::Monospace],
            "sans" | "sans-serif" | "sans serif" => vec![Family::SansSerif],
            "serif" => vec![Family::Serif],
            _ => vec![Family::Name(&spec.family)],
        };

        let query = Query {
            families: &families,
            weight: spec.weight.to_fontdb(),
            style: spec.style.to_fontdb(),
            ..Query::default()
        };
        if let Some(id) = db.query(&query) {
            return Some(id);
        }

        // Fuzzy prefix/substring match on family name (helpful for e.g. "Iosevka Nerd Font" vs "Iosevka NF").
        if !spec.family.is_empty() {
            let needle = fam_lower;
            let want_style = spec.style.to_fontdb();
            let best = db
                .faces()
                .filter(|f| {
                    f.families
                        .iter()
                        .any(|(name, _)| name.to_ascii_lowercase().contains(&needle))
                })
                .min_by_key(|f| {
                    let style_pen = if f.style == want_style { 0 } else { 1 };
                    let weight_pen = (f.weight.0 as i32 - spec.weight.0 as i32).abs();
                    (style_pen, weight_pen)
                });
            if let Some(face) = best {
                return Some(face.id);
            }
        }
        None
    }

    fn load_bytes_for_path(
        &mut self,
        path: PathBuf,
        index: u32,
        data: Arc<FontBytes>,
        px_size: f32,
    ) -> bool {
        let key = (path, index);
        if self.loaded_files.contains(&key) {
            return false;
        }
        let Some(loaded) = LoadedFont::from_bytes(data, index, px_size) else {
            return false;
        };
        self.loaded_files.insert(key);
        self.fonts.push(loaded);
        true
    }

    fn load_path(&mut self, path: &Path, index: u32, px_size: f32) -> bool {
        let key = (path.to_path_buf(), index);
        if self.loaded_files.contains(&key) {
            return false;
        }
        let Some(data) = FontBytes::from_path(path) else {
            return false;
        };
        self.load_bytes_for_path(key.0, index, data, px_size)
    }

    fn load_face(&mut self, id: FontId, px_size: f32) -> bool {
        if self.loaded_ids.contains(&id) {
            return false;
        }
        let (index, file_path, bytes_opt) = {
            let Some(face) = self.db.as_ref().and_then(|db| db.face(id)) else {
                return false;
            };
            let index = face.index;
            match &face.source {
                FontSource::File(path) => {
                    if self.loaded_files.contains(&(path.clone(), index)) {
                        self.loaded_ids.insert(id);
                        return false;
                    }
                    (index, Some(path.clone()), FontBytes::from_path(path))
                }
                FontSource::Binary(bin) => (
                    index,
                    None,
                    Some(Arc::new(FontBytes::Owned(bin.as_ref().as_ref().to_vec()))),
                ),
            }
        };
        let Some(bytes) = bytes_opt else {
            return false;
        };
        let Some(loaded) = LoadedFont::from_bytes(bytes, index, px_size) else {
            return false;
        };
        self.loaded_ids.insert(id);
        if let Some(path) = file_path {
            self.loaded_files.insert((path, index));
        }
        self.fonts.push(loaded);
        true
    }

    /// Height of the primary configured font (stable even when fallback fonts are lazily loaded).
    pub fn primary_font_height(&self) -> u32 {
        self.fonts.first().map(|f| f.height as u32).unwrap_or(16)
    }

    #[allow(dead_code)]
    pub fn max_font_height(&self) -> u32 {
        self.fonts
            .iter()
            .map(|f| f.height as u32)
            .max()
            .unwrap_or(16)
    }

    #[inline]
    fn cache_cp(&mut self, cp: u32, entry: (usize, u16, f32)) {
        if cp < 128 {
            self.ascii_cache[cp as usize] = Some(entry);
        } else {
            self.cp_cache.insert(cp, entry);
        }
    }

    /// Resolve a Unicode codepoint to `(font_idx, glyph_id, advance)`.
    /// Searches loaded fonts first, then lazily probes system fallback fonts.
    fn resolve_cp(&mut self, cp: u32) -> (usize, u16, f32) {
        if cp < 128 {
            if let Some(cached) = self.ascii_cache[cp as usize] {
                return cached;
            }
        } else if let Some(&cached) = self.cp_cache.get(&cp) {
            return cached;
        }

        for idx in 0..self.fonts.len() {
            let (gid, adv) = self.fonts[idx].lookup_cp(cp);
            if gid != 0 {
                let entry = (idx, gid, adv);
                self.cache_cp(cp, entry);
                return entry;
            }
        }

        // Fast Unix charset fallback via `fc-match :charset=<hex>` before scanning all fonts.
        #[cfg(unix)]
        if !self.fallback_built {
            let pat = format!(":charset={:x}", cp);
            if let Some((_, path, index)) = fc_match_query(&pat) {
                if self.load_path(&path, index, self.base_px_size) {
                    let idx = self.fonts.len() - 1;
                    let (gid, adv) = self.fonts[idx].lookup_cp(cp);
                    if gid != 0 {
                        let entry = (idx, gid, adv);
                        self.cache_cp(cp, entry);
                        return entry;
                    }
                }
            }
        }

        // Lazily scan fallback system fonts until we find one containing this glyph.
        self.ensure_fallback_candidates();
        while self.fallback_cursor < self.fallback_candidates.len() {
            let id = self.fallback_candidates[self.fallback_cursor];
            self.fallback_cursor += 1;
            if self.load_face(id, self.base_px_size) {
                let idx = self.fonts.len() - 1;
                let (gid, adv) = self.fonts[idx].lookup_cp(cp);
                if gid != 0 {
                    let entry = (idx, gid, adv);
                    self.cache_cp(cp, entry);
                    return entry;
                }
            }
        }

        // Not found anywhere: render the missing-glyph box from primary font.
        let (_, adv) = self.fonts[0].lookup_cp(cp);
        let entry = (0, 0, adv);
        self.cache_cp(cp, entry);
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
        self.draw_text_spans(canvas, x, y, w, h, lpad, rpad, &[(text, fg)], bg)
    }

    /// Draw multiple colored text spans in a single continuous floating-point `pen_x` pass so
    /// adjacent spans (e.g. typed input + dimmed ghost suffix, or completion token + description)
    /// never jitter by fractional-advance rounding between spans.
    ///
    /// Returns `(end_x, first_span_truncated_width_before_ellipsis)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_spans(
        &mut self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        rpad: u32,
        spans: &[(&str, RgbColor)],
        bg: RgbColor,
    ) -> (i32, Option<i32>) {
        canvas.fill_rect(x, y, w, h, bg);
        if w == 0 || h == 0 || spans.iter().all(|(s, _)| s.is_empty()) {
            return (x + w as i32, None);
        }

        let start_x = x + lpad as i32;
        let avail_w = w.saturating_sub(lpad).saturating_sub(rpad) as f32;

        // Collect resolved glyph runs across all spans with their foreground colors.
        let total_chars: usize = spans.iter().map(|(s, _)| s.len()).sum();
        let mut glyphs: Vec<(usize, u16, f32, RgbColor)> = Vec::with_capacity(total_chars);
        let mut total_w = 0.0f32;
        let mut first_span_len = 0usize;
        for (span_idx, &(text, fg)) in spans.iter().enumerate() {
            for ch in text.chars() {
                let (font_idx, gid, adv) = self.resolve_cp(ch as u32);
                total_w += adv;
                glyphs.push((font_idx, gid, adv, fg));
            }
            if span_idx == 0 {
                first_span_len = glyphs.len();
            }
        }

        let mut first_span_truncated_w: Option<i32> = None;
        if total_w > avail_w && avail_w > 0.0 {
            let dot = self.resolve_cp('.' as u32);
            let elip_w = dot.2 * 3.0;
            let mut prefix_w = total_w;
            let mut elip_fg = glyphs.last().map(|g| g.3).unwrap_or(spans[0].1);
            while !glyphs.is_empty() && prefix_w + elip_w > avail_w {
                if let Some(popped) = glyphs.pop() {
                    prefix_w -= popped.2;
                    elip_fg = popped.3;
                }
            }
            if glyphs.len() < first_span_len {
                first_span_truncated_w = Some(prefix_w.round() as i32);
            }
            if elip_w <= avail_w {
                glyphs.push((dot.0, dot.1, dot.2, elip_fg));
                glyphs.push((dot.0, dot.1, dot.2, elip_fg));
                glyphs.push((dot.0, dot.1, dot.2, elip_fg));
            }
        }

        let clip_x0 = x;
        let clip_y0 = y;
        let clip_x1 = x + w as i32;
        let clip_y1 = y + h as i32;

        // Use the primary font's vertical metrics so fallback glyphs stay on the same baseline.
        let primary_h = self.fonts[0].height;
        let primary_ascent = self.fonts[0].ascent;
        let baseline_y = y + (h as i32 - primary_h) / 2 + primary_ascent;

        let mut pen_x = start_x as f32;
        for (font_idx, gid, adv, fg) in glyphs {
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
                        let alpha: Vec<u8> = img
                            .data
                            .as_chunks::<3>()
                            .0
                            .iter()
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

        (x + w as i32, first_span_truncated_w)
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
        self.primary_font_height()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_font_spec_does_not_trigger_full_fontdb_scan() {
        let first_spec = FontSpec::parse("Iosevka Nerd Font:size=20");
        if find_font_direct_with(&first_spec, FontBytes::from_path).is_none() {
            return;
        }
        let engine = FontEngine::new(&[
            "Iosevka Nerd Font:size=20".to_owned(),
            "Iosevka Nerd Font:size=20".to_owned(),
            "Iosevka Nerd Font:size=14".to_owned(),
        ])
        .expect("font engine should load Iosevka Nerd Font");
        assert!(
            engine.db.is_none(),
            "duplicate font specs must not fall through to full fontdb scan"
        );
        assert_eq!(engine.fonts.len(), 1);
    }

    #[test]
    fn draw_text_spans_keeps_glyph_positions_identical_across_split_points() {
        let mut engine =
            FontEngine::new(&["monospace:size=20".to_owned()]).expect("should load monospace font");
        let fg = RgbColor::new(0xee, 0xee, 0xee);
        let bg = RgbColor::new(0x22, 0x22, 0x22);

        let mut c1 = Canvas::new(400, 48);
        let mut c2 = Canvas::new(400, 48);
        let mut c3 = Canvas::new(400, 48);

        // Drawing the same string split at different input/ghost boundaries with identical color
        // must produce pixel-for-pixel identical output (zero fractional-advance jitter).
        engine.draw_text_spans(
            &mut c1,
            0,
            0,
            400,
            48,
            5,
            5,
            &[("f", fg), ("irefox --private", fg)],
            bg,
        );
        engine.draw_text_spans(
            &mut c2,
            0,
            0,
            400,
            48,
            5,
            5,
            &[("fi", fg), ("refox --private", fg)],
            bg,
        );
        engine.draw_text_spans(
            &mut c3,
            0,
            0,
            400,
            48,
            5,
            5,
            &[("firefox", fg), (" --private", fg)],
            bg,
        );

        assert_eq!(c1.pixels(), c2.pixels());
        assert_eq!(c2.pixels(), c3.pixels());
    }
}
