//! Shared pure-Rust font specification parsing, direct filename discovery,
//! Fontconfig `fc-match` queries, `fontdb` fallback buckets, and `swash` glyph rasterization.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::Arc;

#[cfg(feature = "fontdb")]
use fontdb::{Database, ID as FontId, Style as FontdbStyle, Weight as FontdbWeight};
use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::Image as GlyphImage;
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef, StringId};

/// Default point size when a font spec omits `:size=` and `:pixelsize=`.
pub const DEFAULT_PT_SIZE: f32 = 12.0;
/// Standard X11/CSS DPI used to convert points to pixels.
pub const DEFAULT_DPI: f32 = 96.0;

/// Font weight (CSS/OpenType 100..=900 numeric scale).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontWeight(pub u16);

impl FontWeight {
    pub const LIGHT: Self = Self(300);
    pub const NORMAL: Self = Self(400);
    pub const MEDIUM: Self = Self(500);
    pub const BOLD: Self = Self(700);

    #[cfg(feature = "fontdb")]
    #[inline]
    pub const fn to_fontdb(self) -> FontdbWeight {
        FontdbWeight(self.0)
    }
}

/// Font slant/style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStyle {
    Normal,
    Italic,
    Oblique,
}

impl FontStyle {
    #[cfg(feature = "fontdb")]
    #[inline]
    pub const fn to_fontdb(self) -> FontdbStyle {
        match self {
            Self::Normal => FontdbStyle::Normal,
            Self::Italic => FontdbStyle::Italic,
            Self::Oblique => FontdbStyle::Oblique,
        }
    }
}

/// Parsed font specification supporting Fontconfig and legacy `Family-14` syntax:
/// e.g. `"Iosevka Nerd Font:size=20"`, `"monospace:pixelsize=18:bold:italic"`, `"Terminus-14"`.
#[derive(Debug, Clone, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub px_size: f32,
    pub weight: FontWeight,
    pub style: FontStyle,
}

impl FontSpec {
    /// Parse a font specification using [`DEFAULT_PT_SIZE`] (12 pt) as the fallback size.
    pub fn parse(raw: &str) -> Self {
        Self::parse_with_default_pt(raw, DEFAULT_PT_SIZE)
    }

    /// Parse a font specification using `default_pt` (in points at 96 DPI) when no size is given.
    pub fn parse_with_default_pt(raw: &str, default_pt: f32) -> Self {
        let trimmed = raw.trim().trim_end_matches('\0');
        let mut parts = trimmed.split(':');
        let head = parts.next().unwrap_or("").trim();

        let mut family = head.to_owned();
        let mut pt_size: Option<f32> = None;
        let mut px_size: Option<f32> = None;
        let mut weight = FontWeight::NORMAL;
        let mut style = FontStyle::Normal;

        // Support legacy "Family-14" suffix syntax.
        if let Some(dash) = head.rfind('-')
            && let Ok(sz) = head[dash + 1..].trim().parse::<f32>()
            && sz.is_finite()
            && sz > 0.0
            && sz < 400.0
        {
            family = head[..dash].trim().to_owned();
            pt_size = Some(sz);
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
                        if let Ok(s) = val.parse::<f32>()
                            && s.is_finite()
                            && s > 0.0
                        {
                            pt_size = Some(s);
                        }
                    }
                    "pixelsize" => {
                        if let Ok(s) = val.parse::<f32>()
                            && s.is_finite()
                            && s > 0.0
                        {
                            px_size = Some(s);
                        }
                    }
                    "weight" => match val.to_ascii_lowercase().as_str() {
                        "bold" | "200" | "700" => weight = FontWeight::BOLD,
                        "medium" | "100" | "500" => weight = FontWeight::MEDIUM,
                        "light" | "50" | "300" => weight = FontWeight::LIGHT,
                        _ => {}
                    },
                    "slant" | "style" => {
                        let vl = val.to_ascii_lowercase();
                        if vl.contains("italic") {
                            style = FontStyle::Italic;
                        } else if vl.contains("oblique") {
                            style = FontStyle::Oblique;
                        }
                        if vl.contains("bold") {
                            weight = FontWeight::BOLD;
                        }
                    }
                    _ => {}
                }
            } else {
                match opt.to_ascii_lowercase().as_str() {
                    "bold" => weight = FontWeight::BOLD,
                    "italic" => style = FontStyle::Italic,
                    "oblique" => style = FontStyle::Oblique,
                    "medium" => weight = FontWeight::MEDIUM,
                    "light" => weight = FontWeight::LIGHT,
                    _ => {}
                }
            }
        }

        let resolved_px = px_size
            .or_else(|| pt_size.map(|pt| pt * (DEFAULT_DPI / 72.0)))
            .unwrap_or(default_pt * (DEFAULT_DPI / 72.0));

        Self {
            family,
            px_size: resolved_px.max(6.0),
            weight,
            style,
        }
    }
}

/// Optional upper bounds for per-face charmap and rasterized glyph caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLimits {
    pub max_charmap: Option<usize>,
    pub max_glyph: Option<usize>,
}

impl CacheLimits {
    pub const UNBOUNDED: Self = Self {
        max_charmap: None,
        max_glyph: None,
    };
}

/// Loaded TrueType/OpenType font face backed by shared bytes `Arc<B>` with per-codepoint
/// metric and rasterized glyph caches.
pub struct FontFace<B: AsRef<[u8]> = Vec<u8>> {
    data: Arc<B>,
    face_index: u32,
    offset: u32,
    key: CacheKey,
    charmap_proxy: CharmapProxy,
    metrics_proxy: MetricsProxy,
    px_size: f32,
    pub height: i32,
    pub ascent: i32,
    limits: CacheLimits,
    /// Cache: Unicode codepoint -> `(glyph_id, advance_width)`. `glyph_id == 0` means missing.
    charmap_cache: HashMap<u32, (u16, f32)>,
    /// Cache: `glyph_id` -> rasterized glyph bitmap/alpha mask.
    glyph_cache: HashMap<u16, Option<GlyphImage>>,
}

impl<B: AsRef<[u8]>> FontFace<B> {
    /// Construct a `FontFace` with unbounded caches.
    pub fn from_bytes(data: Arc<B>, face_index: u32, px_size: f32) -> Option<Self> {
        Self::from_bytes_with_limits(data, face_index, px_size, CacheLimits::UNBOUNDED)
    }

    /// Construct a `FontFace` with explicit cache bounds.
    pub fn from_bytes_with_limits(
        data: Arc<B>,
        face_index: u32,
        px_size: f32,
        limits: CacheLimits,
    ) -> Option<Self> {
        let (offset, key, charmap_proxy, metrics_proxy, ascent, height) = {
            let data_ref = FontDataRef::new(data.as_ref().as_ref())?;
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
            let height = (ascent + descent).max(1);
            (offset, key, charmap_proxy, metrics_proxy, ascent, height)
        };
        Some(Self {
            data,
            face_index,
            offset,
            key,
            charmap_proxy,
            metrics_proxy,
            px_size,
            height,
            ascent,
            limits,
            charmap_cache: HashMap::new(),
            glyph_cache: HashMap::new(),
        })
    }

    /// Create a resized variant sharing the same backing `Arc<B>` bytes without re-reading disk.
    pub fn with_px_size(&self, px_size: f32) -> Option<Self> {
        Self::from_bytes_with_limits(
            Arc::clone(&self.data),
            self.face_index,
            px_size,
            self.limits,
        )
    }

    #[inline]
    pub fn data(&self) -> &Arc<B> {
        &self.data
    }

    #[inline]
    pub fn px_size(&self) -> f32 {
        self.px_size
    }

    #[inline]
    fn font_ref(&self) -> FontRef<'_> {
        FontRef {
            data: self.data.as_ref().as_ref(),
            offset: self.offset,
            key: self.key,
        }
    }

    /// Look up `(glyph_id, advance_width)` for a Unicode codepoint, caching the result.
    pub fn lookup_cp(&mut self, cp: u32) -> (u16, f32) {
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
        if let Some(max) = self.limits.max_charmap
            && self.charmap_cache.len() >= max
        {
            self.charmap_cache.clear();
        }
        self.charmap_cache.insert(cp, entry);
        entry
    }

    /// Rasterize and cache a glyph bitmap/alpha mask using `scale_ctx`.
    pub fn render_glyph(&mut self, scale_ctx: &mut ScaleContext, gid: u16) -> Option<&GlyphImage> {
        if !self.glyph_cache.contains_key(&gid) {
            let fr = self.font_ref();
            let mut scaler = scale_ctx.builder(fr).size(self.px_size).hint(true).build();
            let renderer = Render::new(&[
                SwashSource::ColorOutline(0),
                SwashSource::ColorBitmap(StrikeWith::BestFit),
                SwashSource::Outline,
            ]);
            let rendered = renderer.render(&mut scaler, gid);
            if let Some(max) = self.limits.max_glyph
                && self.glyph_cache.len() >= max
            {
                self.glyph_cache.clear();
            }
            self.glyph_cache.insert(gid, rendered);
        }
        self.glyph_cache.get(&gid).and_then(Option::as_ref)
    }
}

/// Returns `true` for empty or CSS/Fontconfig generic family aliases.
pub fn is_generic_family(fam: &str) -> bool {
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

pub fn normalize_font_token(s: &str) -> String {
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
        if let Ok(local) = std::env::var("LOCALAPPDATA")
            && !local.is_empty()
        {
            dirs.push(PathBuf::from(local).join("Microsoft\\Windows\\Fonts"));
        }
        if let Ok(windir) = std::env::var("WINDIR")
            && !windir.is_empty()
        {
            dirs.push(PathBuf::from(windir).join("Fonts"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            dirs.push(PathBuf::from(xdg).join("fonts"));
        } else if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            dirs.push(PathBuf::from(home).join(".fonts"));
        }
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        dirs.push(PathBuf::from("/usr/share/fonts"));
    }
    dirs
}

pub fn score_filename_suffix(suffix: &str, weight: FontWeight, style: FontStyle) -> u8 {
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
        (FontWeight::NORMAL, FontStyle::Normal) => {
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
        (FontWeight::BOLD, FontStyle::Normal) => {
            if suffix == "bold" || (has_bold && !has_italic && !has_oblique && !has_extra) {
                0
            } else if has_bold && !has_italic && !has_oblique {
                2
            } else {
                4
            }
        }
        (FontWeight::NORMAL, FontStyle::Italic) => {
            if suffix == "italic" || (has_italic && !has_bold && !has_other_weight) {
                0
            } else if has_italic {
                2
            } else {
                4
            }
        }
        (FontWeight::BOLD, FontStyle::Italic) => {
            if suffix == "bolditalic" || (has_bold && has_italic && !has_extra) {
                0
            } else if has_bold && has_italic {
                2
            } else {
                4
            }
        }
        (_, FontStyle::Oblique) => {
            if has_oblique {
                0
            } else {
                3
            }
        }
        _ => 2,
    }
}

pub fn strip_normalized_prefix<'a>(stem: &'a str, norm_prefix: &[u8]) -> Option<&'a str> {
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
        (FontStyle::Normal, swash::Style::Normal)
            | (FontStyle::Italic, swash::Style::Italic)
            | (FontStyle::Oblique, swash::Style::Oblique(_))
    );
    if !style_ok {
        return false;
    }
    (i32::from(attrs.weight().0) - i32::from(spec.weight.0)).abs() <= 50
}

fn collect_font_candidates(
    dir: &Path,
    norm_family: &[u8],
    weight: FontWeight,
    style: FontStyle,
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
/// and verifying top candidate faces with `swash` without scanning all system fonts.
pub fn find_font_direct(spec: &FontSpec) -> Option<(PathBuf, u32, Arc<Vec<u8>>)> {
    find_font_direct_with(spec, |path| fs::read(path).ok().map(Arc::new))
}

/// Same as [`find_font_direct`], allowing callers to supply a custom byte loader (e.g. `mmap`).
pub fn find_font_direct_with<B: AsRef<[u8]>>(
    spec: &FontSpec,
    load_bytes: impl Fn(&Path) -> Option<Arc<B>>,
) -> Option<(PathBuf, u32, Arc<B>)> {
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
            let Some(data) = load_bytes(path) else {
                continue;
            };
            let Some(fdr) = FontDataRef::new(data.as_ref().as_ref()) else {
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

/// Build an `fc-match` pattern string for `spec`.
#[cfg(unix)]
pub fn fc_pattern_for_spec(spec: &FontSpec) -> String {
    let mut pat = if spec.family.is_empty() {
        "monospace".to_owned()
    } else {
        spec.family.clone()
    };
    match spec.weight {
        FontWeight::BOLD => pat.push_str(":weight=bold"),
        FontWeight::MEDIUM => pat.push_str(":weight=medium"),
        FontWeight::LIGHT => pat.push_str(":weight=light"),
        _ => {}
    }
    match spec.style {
        FontStyle::Italic => pat.push_str(":slant=italic"),
        FontStyle::Oblique => pat.push_str(":slant=oblique"),
        FontStyle::Normal => {}
    }
    pat
}

/// Resolve a Fontconfig pattern using `fc-match` (backed by Fontconfig's binary cache).
/// Returns `Some((families_csv, file_path, face_index))` if `fc-match` succeeded.
#[cfg(unix)]
pub fn fc_match_query(pattern: &str) -> Option<(String, PathBuf, u32)> {
    let output = Command::new("fc-match")
        .args(["-f", "%{family}\t%{file}\t%{index}\n", pattern])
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
    let families = parts.next()?.to_string();
    let file = parts.next()?;
    let index = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    if file.is_empty() {
        return None;
    }
    Some((families, PathBuf::from(file), index))
}

/// Script-bucketed fallback face IDs for fast per-codepoint glyph fallback.
#[cfg(feature = "fontdb")]
pub struct FallbackBuckets {
    pub common: Vec<FontId>,
    pub emoji: Vec<FontId>,
    pub cjk: Vec<FontId>,
    pub other: Vec<FontId>,
}

#[cfg(feature = "fontdb")]
impl FallbackBuckets {
    pub fn from_db(db: &Database) -> Self {
        let mut common = Vec::new();
        let mut emoji = Vec::new();
        let mut cjk = Vec::new();
        let mut other_regular = Vec::new();
        let mut other_styled = Vec::new();

        for face in db.faces() {
            let fam = face.families.first().map_or("", |(name, _)| name.as_str());
            let is_regular =
                face.weight == FontdbWeight::NORMAL && face.style == FontdbStyle::Normal;
            if matches!(
                fam,
                "DejaVu Sans" | "DejaVu Sans Mono" | "Noto Sans" | "Liberation Sans" | "FreeSans"
            ) && is_regular
            {
                common.push(face.id);
            } else if fam.contains("Emoji") || fam.contains("Symbol") {
                if is_regular {
                    emoji.push(face.id);
                } else {
                    other_styled.push(face.id);
                }
            } else if fam.contains("CJK") {
                if is_regular {
                    cjk.push(face.id);
                } else {
                    other_styled.push(face.id);
                }
            } else if is_regular {
                other_regular.push(face.id);
            } else {
                other_styled.push(face.id);
            }
        }
        other_regular.extend(other_styled);
        Self {
            common,
            emoji,
            cjk,
            other: other_regular,
        }
    }

    pub fn first_any(&self) -> Option<FontId> {
        self.common
            .first()
            .or_else(|| self.other.first())
            .or_else(|| self.cjk.first())
            .or_else(|| self.emoji.first())
            .copied()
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
        assert_eq!(s1.weight, FontWeight::NORMAL);

        let s2 = FontSpec::parse("monospace:pixelsize=18:bold:italic");
        assert_eq!(s2.family, "monospace");
        assert!((s2.px_size - 18.0).abs() < 0.01);
        assert_eq!(s2.weight, FontWeight::BOLD);
        assert_eq!(s2.style, FontStyle::Italic);

        let s3 = FontSpec::parse("Terminus-14");
        assert_eq!(s3.family, "Terminus");
        assert!((s3.px_size - 14.0 * (96.0 / 72.0)).abs() < 0.01);

        let s4 = FontSpec::parse_with_default_pt("monospace", 13.5);
        assert!((s4.px_size - 13.5 * (96.0 / 72.0)).abs() < 0.01);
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
            score_filename_suffix("regular", FontWeight::NORMAL, FontStyle::Normal),
            0
        );
        assert!(
            score_filename_suffix("regular", FontWeight::NORMAL, FontStyle::Normal)
                < score_filename_suffix("bold", FontWeight::NORMAL, FontStyle::Normal)
        );
    }
}
