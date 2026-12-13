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
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::Arc;

use fontdb::{Database, Family, Query, Source as FontSource, Style, Weight, ID as FontId};
use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::{Content, Image as GlyphImage};
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef, StringId};

use crate::core::config::RgbColor;
use crate::core::layout::TextMeasurer;
use crate::core::result::{CompResult, Die};
use crate::render::Canvas;

const DEFAULT_PT_SIZE: f32 = 12.0;
const DEFAULT_DPI: f32 = 96.0;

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

struct LoadedFont {
    data: Arc<FontBytes>,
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
    fn from_bytes(data: Arc<FontBytes>, face_index: u32, px_size: f32) -> Option<Self> {
        let data_ref = FontDataRef::new(&data)?;
        let font_ref = data_ref.get(face_index as usize)?;
        let offset = font_ref.offset;
        let key = font_ref.key;
        let charmap_proxy = CharmapProxy::from_font(&font_ref);
        let metrics_proxy = MetricsProxy::from_font(&font_ref);
        let metrics = metrics_proxy
            .materialize_metrics(&font_ref, &[])
            .scale(px_size);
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
            let mut scaler = scale_ctx.builder(fr).size(self.px_size).hint(true).build();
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
                        "bold" | "200" | "700" => weight = Weight::BOLD,
                        "medium" | "100" | "500" => weight = Weight::MEDIUM,
                        "light" | "50" | "300" => weight = Weight::LIGHT,
                        _ => {}
                    },
                    "slant" | "style" => {
                        let vl = val.to_ascii_lowercase();
                        if vl.contains("italic") {
                            style = Style::Italic;
                        } else if vl.contains("oblique") {
                            style = Style::Oblique;
                        }
                        if vl.contains("bold") {
                            weight = Weight::BOLD;
                        }
                    }
                    _ => {}
                }
            } else {
                match opt.to_ascii_lowercase().as_str() {
                    "bold" => weight = Weight::BOLD,
                    "italic" => style = Style::Italic,
                    "oblique" => style = Style::Oblique,
                    "medium" => weight = Weight::MEDIUM,
                    "light" => weight = Weight::LIGHT,
                    _ => {}
                }
            }
        }

        let resolved_px = px_size
            .or_else(|| pt_size.map(|pt| pt * (DEFAULT_DPI / 72.0)))
            .unwrap_or(DEFAULT_PT_SIZE * (DEFAULT_DPI / 72.0));

        Self {
            family,
            px_size: resolved_px.max(6.0),
            weight,
            style,
        }
    }
}

fn is_generic_family(fam: &str) -> bool {
    matches!(
        fam.to_ascii_lowercase().as_str(),
        "" | "monospace"
            | "mono"
            | "sans"
            | "sans-serif"
            | "sans serif"
            | "serif"
            | "cursive"
            | "fantasy"
    )
}

fn normalize_font_token(s: &str) -> String {
    s.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

fn is_font_file_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("ttf")
                || ext.eq_ignore_ascii_case("otf")
                || ext.eq_ignore_ascii_case("ttc")
                || ext.eq_ignore_ascii_case("otc")
        })
}

fn font_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(4);
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            if !local.is_empty() {
                dirs.push(PathBuf::from(local).join("Microsoft\\Windows\\Fonts"));
            }
        }
        if let Ok(windir) = std::env::var("WINDIR") {
            if !windir.is_empty() {
                dirs.push(PathBuf::from(windir).join("Fonts"));
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                dirs.push(PathBuf::from(xdg).join("fonts"));
            }
        } else if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                dirs.push(PathBuf::from(home).join(".fonts"));
            }
        }
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        dirs.push(PathBuf::from("/usr/share/fonts"));
    }
    dirs
}

fn score_filename_suffix(suffix: &str, weight: Weight, style: Style) -> u8 {
    let has_italic = suffix.contains("italic");
    let has_oblique = suffix.contains("oblique");
    let has_bold = suffix.contains("bold");
    let has_extra = suffix.contains("extra")
        || suffix.contains("semi")
        || suffix.contains("demi")
        || suffix.contains("ultra");
    let has_other_weight = suffix.contains("light")
        || suffix.contains("thin")
        || suffix.contains("medium")
        || suffix.contains("heavy")
        || suffix.contains("black");

    match (weight, style) {
        (Weight::NORMAL, Style::Normal) => {
            if suffix.is_empty() || suffix == "regular" || suffix == "normal" {
                0
            } else if !has_bold && !has_italic && !has_oblique && !has_other_weight && !has_extra {
                1
            } else if suffix.ends_with("regular") {
                2
            } else {
                4
            }
        }
        (Weight::BOLD, Style::Normal) => {
            if suffix == "bold" || (has_bold && !has_italic && !has_oblique && !has_extra) {
                0
            } else if has_bold && !has_italic && !has_oblique {
                2
            } else {
                4
            }
        }
        (Weight::NORMAL, Style::Italic) => {
            if suffix == "italic" || (has_italic && !has_bold && !has_other_weight) {
                0
            } else if has_italic {
                2
            } else {
                4
            }
        }
        (Weight::BOLD, Style::Italic) => {
            if suffix == "bolditalic" || (has_bold && has_italic && !has_extra) {
                0
            } else if has_bold && has_italic {
                2
            } else {
                4
            }
        }
        (_, Style::Oblique) => {
            if has_oblique {
                0
            } else {
                3
            }
        }
        _ => 2,
    }
}

fn strip_normalized_prefix<'a>(stem: &'a str, norm_prefix: &[u8]) -> Option<&'a str> {
    let bytes = stem.as_bytes();
    let mut pi = 0usize;
    let mut si = 0usize;
    while pi < norm_prefix.len() {
        while si < bytes.len() && !bytes[si].is_ascii_alphanumeric() {
            si += 1;
        }
        if si >= bytes.len() || bytes[si].to_ascii_lowercase() != norm_prefix[pi] {
            return None;
        }
        si += 1;
        pi += 1;
    }
    Some(&stem[si..])
}

fn swash_str_eq_ignore_ascii_case(s: swash::LocalizedString<'_>, target: &str) -> bool {
    let mut chars = s.chars();
    for tc in target.chars() {
        let Some(sc) = chars.next() else {
            return false;
        };
        if !sc.eq_ignore_ascii_case(&tc) {
            return false;
        }
    }
    chars.next().is_none()
}

fn swash_face_matches(fr: &FontRef<'_>, spec: &FontSpec) -> bool {
    let family_match = fr.localized_strings().any(|s| {
        matches!(
            s.id(),
            StringId::Family | StringId::TypographicFamily | StringId::WwsFamily
        ) && swash_str_eq_ignore_ascii_case(s, &spec.family)
    });
    if !family_match {
        return false;
    }
    let attrs = fr.attributes();
    let style_ok = matches!(
        (spec.style, attrs.style()),
        (Style::Normal, swash::Style::Normal)
            | (Style::Italic, swash::Style::Italic)
            | (Style::Oblique, swash::Style::Oblique(_))
    );
    if !style_ok {
        return false;
    }
    (i32::from(attrs.weight().0) - i32::from(spec.weight.0)).abs() <= 50
}

fn collect_font_candidates(
    dir: &Path,
    norm_family: &[u8],
    weight: Weight,
    style: Style,
    out: &mut Vec<(u8, usize, PathBuf)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            collect_font_candidates(&path, norm_family, weight, style, out);
        } else if (ft.is_file() || ft.is_symlink()) && is_font_file_ext(&path) {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Some(raw_suffix) = strip_normalized_prefix(stem, norm_family) {
                let norm_suffix = normalize_font_token(raw_suffix);
                let score = score_filename_suffix(&norm_suffix, weight, style);
                out.push((score, norm_family.len() + norm_suffix.len(), path));
            }
        }
    }
}

/// Pure-Rust fast font lookup scanning only filenames in standard font directories
/// and verifying top candidate faces via `mmap` + `swash` without scanning all system fonts.
fn find_font_direct(spec: &FontSpec) -> Option<(PathBuf, u32, Arc<FontBytes>)> {
    if is_generic_family(&spec.family) {
        return None;
    }
    let norm_family = normalize_font_token(&spec.family);
    if norm_family.is_empty() {
        return None;
    }
    let norm_bytes = norm_family.as_bytes();
    let mut candidates = Vec::new();
    for dir in font_search_dirs() {
        candidates.clear();
        collect_font_candidates(&dir, norm_bytes, spec.weight, spec.style, &mut candidates);
        if candidates.is_empty() {
            continue;
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for (_, _, path) in candidates.iter().take(8) {
            let Some(data) = FontBytes::from_path(path) else {
                continue;
            };
            let Some(fdr) = FontDataRef::new(&data) else {
                continue;
            };
            for (idx, fr) in fdr.fonts().enumerate() {
                if swash_face_matches(&fr, spec) {
                    return Some((path.clone(), idx as u32, data));
                }
            }
        }
    }
    None
}

#[cfg(unix)]
fn fc_pattern_for_spec(spec: &FontSpec) -> String {
    let mut pat = if spec.family.is_empty() {
        "monospace".to_owned()
    } else {
        spec.family.clone()
    };
    match spec.weight {
        Weight::BOLD => pat.push_str(":weight=bold"),
        Weight::MEDIUM => pat.push_str(":weight=medium"),
        Weight::LIGHT => pat.push_str(":weight=light"),
        _ => {}
    }
    match spec.style {
        Style::Italic => pat.push_str(":slant=italic"),
        Style::Oblique => pat.push_str(":slant=oblique"),
        Style::Normal => {}
    }
    pat
}

#[cfg(unix)]
fn fc_match_query(pattern: &str) -> Option<(PathBuf, u32)> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}\t%{index}\n", pattern])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let line = String::from_utf8(output.stdout).ok()?;
    let line = line.trim_end_matches(['\r', '\n']);
    let mut parts = line.split('\t');
    let file = parts.next()?;
    let index = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    if file.is_empty() {
        return None;
    }
    Some((PathBuf::from(file), index))
}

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
                    if let Some((path, index)) = fc_match_query(fam) {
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
        if let Some((path, index, data)) = find_font_direct(spec) {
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
            if let Some((path, index)) = fc_match_query(&pat) {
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
            weight: spec.weight,
            style: spec.style,
            ..Query::default()
        };
        if let Some(id) = db.query(&query) {
            return Some(id);
        }

        // Fuzzy prefix/substring match on family name (helpful for e.g. "Iosevka Nerd Font" vs "Iosevka NF").
        if !spec.family.is_empty() {
            let needle = fam_lower;
            let best = db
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
        self.fonts.first().map(|f| f.height).unwrap_or(16)
    }

    #[allow(dead_code)]
    pub fn max_font_height(&self) -> u32 {
        self.fonts.iter().map(|f| f.height).max().unwrap_or(16)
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
            if let Some((path, index)) = fc_match_query(&pat) {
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
        let primary_h = self.fonts[0].height as i32;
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

    #[test]
    fn normalizes_and_matches_font_filename_prefixes() {
        let norm = normalize_font_token("Iosevka Nerd Font");
        assert_eq!(norm, "iosevkanerdfont");
        assert_eq!(
            strip_normalized_prefix("IosevkaNerdFont-Regular", norm.as_bytes()),
            Some("-Regular")
        );
        assert_eq!(
            strip_normalized_prefix("IosevkaNerdFont-BoldItalic", norm.as_bytes()),
            Some("-BoldItalic")
        );
        assert_eq!(
            strip_normalized_prefix("DejaVuSansMono", norm.as_bytes()),
            None
        );
        assert_eq!(
            score_filename_suffix("regular", Weight::NORMAL, Style::Normal),
            0
        );
        assert!(
            score_filename_suffix("regular", Weight::NORMAL, Style::Normal)
                < score_filename_suffix("bold", Weight::NORMAL, Style::Normal)
        );
    }

    #[test]
    fn duplicate_font_spec_does_not_trigger_full_fontdb_scan() {
        let first_spec = FontSpec::parse("Iosevka Nerd Font:size=20");
        if find_font_direct(&first_spec).is_none() {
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
