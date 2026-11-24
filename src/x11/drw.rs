//! Pure-Rust X11 (`x11rb`) + `fontdb` + `swash` drawing engine (`drw.c` / `Dwm/Drw.lean` port).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use fontdb::{Database, Family, ID as FontId, Query, Source as FontSource, Style, Weight};
use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::{Content, Image as GlyphImage};
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontDataRef, FontRef, StringId};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    CapStyle, ChangeGCAux, ConnectionExt, CoordMode, CreateGCAux, ImageFormat, ImageOrder,
    JoinStyle, LineStyle, Point, PolyShape, Rectangle, VisualClass,
};
use x11rb::rust_connection::RustConnection;

use crate::pure::scale_polygon;
use crate::util::utf8_decode;
use crate::x11::{Pixel, Window, X11Error};

/// Resolved RGB color and X11 pixel value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub pixel: Pixel,
}

/// Allocated color triplet (foreground, background, border).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorScheme {
    pub fg: RgbColor,
    pub bg: RgbColor,
    pub border: RgbColor,
    pub fg_pixel: Pixel,
    pub bg_pixel: Pixel,
    pub border_pixel: Pixel,
}

/// Loaded TrueType/OpenType font face backed by owned bytes with per-codepoint metric
/// and rasterized glyph caches.
pub struct Fnt {
    data: Arc<Vec<u8>>,
    offset: u32,
    key: CacheKey,
    charmap_proxy: CharmapProxy,
    metrics_proxy: MetricsProxy,
    px_size: f32,
    pub h: i32,
    pub ascent: i32,
    /// Cache: Unicode codepoint -> `(glyph_id, advance_width)`. `glyph_id == 0` means missing.
    charmap_cache: HashMap<u32, (u16, f32)>,
    /// Cache: `glyph_id` -> rasterized glyph bitmap/alpha mask.
    glyph_cache: HashMap<u16, Option<GlyphImage>>,
}

impl Fnt {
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

/// Visual pixel encoding metadata queried from the X11 screen setup.
#[derive(Debug, Clone, Copy)]
struct VisualFormat {
    depth: u8,
    bits_per_pixel: u8,
    byte_order: ImageOrder,
    is_true_color: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
}

impl VisualFormat {
    fn from_connection(conn: &RustConnection, screen_num: usize) -> Self {
        let setup = conn.setup();
        let screen = &setup.roots[screen_num];
        let depth = screen.root_depth;
        let bits_per_pixel = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map_or(32, |f| f.bits_per_pixel);

        let mut is_true_color = false;
        let mut red_mask = 0x00FF_0000;
        let mut green_mask = 0x0000_FF00;
        let mut blue_mask = 0x0000_00FF;

        'outer: for d in &screen.allowed_depths {
            if d.depth == depth {
                for v in &d.visuals {
                    if v.visual_id == screen.root_visual {
                        is_true_color = matches!(
                            v.class,
                            VisualClass::TRUE_COLOR | VisualClass::DIRECT_COLOR
                        );
                        red_mask = v.red_mask;
                        green_mask = v.green_mask;
                        blue_mask = v.blue_mask;
                        break 'outer;
                    }
                }
            }
        }

        Self {
            depth,
            bits_per_pixel,
            byte_order: setup.image_byte_order,
            is_true_color,
            red_mask,
            green_mask,
            blue_mask,
        }
    }

    #[inline]
    fn scale_channel(val: u8, mask: u32) -> u32 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max_v = mask >> shift;
        let scaled = ((u32::from(val) * max_v + 127) / 255) & max_v;
        scaled << shift
    }

    #[inline]
    fn encode_rgb(&self, r: u8, g: u8, b: u8) -> u32 {
        let mut px = Self::scale_channel(r, self.red_mask)
            | Self::scale_channel(g, self.green_mask)
            | Self::scale_channel(b, self.blue_mask);
        // Match dwm `drw.c`: ensure opaque alpha channel for 32-bit/composited visuals.
        let rgb_masks = self.red_mask | self.green_mask | self.blue_mask;
        if (rgb_masks & 0xFF00_0000) == 0 && self.bits_per_pixel >= 24 {
            px |= 0xFF00_0000;
        }
        px
    }

    #[inline]
    fn bytes_per_pixel(&self) -> usize {
        (usize::from(self.bits_per_pixel) / 8).max(1)
    }

    #[inline]
    fn write_pixel(&self, dst: &mut [u8], pixel: u32) {
        match (self.bytes_per_pixel(), self.byte_order) {
            (4, ImageOrder::LSB_FIRST) => dst[..4].copy_from_slice(&pixel.to_le_bytes()),
            (4, _) => dst[..4].copy_from_slice(&pixel.to_be_bytes()),
            (3, ImageOrder::LSB_FIRST) => {
                let b = pixel.to_le_bytes();
                dst[..3].copy_from_slice(&b[..3]);
            }
            (3, _) => {
                let b = pixel.to_be_bytes();
                dst[..3].copy_from_slice(&b[1..4]);
            }
            (2, ImageOrder::LSB_FIRST) => dst[..2].copy_from_slice(&(pixel as u16).to_le_bytes()),
            (2, _) => dst[..2].copy_from_slice(&(pixel as u16).to_be_bytes()),
            (1, _) => dst[0] = pixel as u8,
            _ => dst[..4].copy_from_slice(&pixel.to_le_bytes()),
        }
    }
}

/// Software RGB canvas for antialiased glyph blending before a single `put_image` upload.
struct TextCanvas {
    origin_x: i32,
    origin_y: i32,
    width: usize,
    height: usize,
    pixels: Vec<[u8; 3]>,
    dirty_min_x: usize,
    dirty_max_x: usize,
}

impl TextCanvas {
    fn new(origin_x: i32, origin_y: i32, width: usize, height: usize, bg: RgbColor) -> Self {
        Self {
            origin_x,
            origin_y,
            width,
            height,
            pixels: vec![[bg.r, bg.g, bg.b]; width.saturating_mul(height)],
            dirty_min_x: width,
            dirty_max_x: 0,
        }
    }

    #[inline]
    fn blend_pixel(&mut self, px: i32, py: i32, r: u8, g: u8, b: u8, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let lx = px - self.origin_x;
        let ly = py - self.origin_y;
        if lx < 0 || ly < 0 {
            return;
        }
        let (lx, ly) = (lx as usize, ly as usize);
        if lx >= self.width || ly >= self.height {
            return;
        }
        if lx < self.dirty_min_x {
            self.dirty_min_x = lx;
        }
        if lx + 1 > self.dirty_max_x {
            self.dirty_max_x = lx + 1;
        }
        let idx = ly * self.width + lx;
        let dst = &mut self.pixels[idx];
        if alpha == 255 {
            *dst = [r, g, b];
        } else {
            let a = u16::from(alpha);
            let inv = 255 - a;
            dst[0] = ((u16::from(r) * a + u16::from(dst[0]) * inv + 127) / 255) as u8;
            dst[1] = ((u16::from(g) * a + u16::from(dst[1]) * inv + 127) / 255) as u8;
            dst[2] = ((u16::from(b) * a + u16::from(dst[2]) * inv + 127) / 255) as u8;
        }
    }
}

/// Parsed Xft/Fontconfig-style font specification (e.g. `"Iosevka Nerd Font:size=13.5:bold"`).
struct ParsedFontSpec<'a> {
    family: &'a str,
    px_size: f32,
    weight: Weight,
    style: Style,
}

fn parse_font_spec(spec: &str) -> ParsedFontSpec<'_> {
    let mut parts = spec.split(':');
    let family = parts.next().unwrap_or("").trim();
    let mut px_size = 12.0 * 96.0 / 72.0;
    let mut weight = Weight::NORMAL;
    let mut style = Style::Normal;

    for attr in parts {
        let attr = attr.trim();
        if let Some((k, v)) = attr.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("size") {
                if let Ok(pt) = v.parse::<f32>()
                    && pt.is_finite()
                    && pt > 0.0
                {
                    px_size = pt * 96.0 / 72.0;
                }
            } else if k.eq_ignore_ascii_case("pixelsize") {
                if let Ok(px) = v.parse::<f32>()
                    && px.is_finite()
                    && px > 0.0
                {
                    px_size = px;
                }
            } else if k.eq_ignore_ascii_case("weight") {
                if v.eq_ignore_ascii_case("bold") {
                    weight = Weight::BOLD;
                } else if v.eq_ignore_ascii_case("medium") {
                    weight = Weight::MEDIUM;
                } else if v.eq_ignore_ascii_case("light") {
                    weight = Weight::LIGHT;
                }
            } else if k.eq_ignore_ascii_case("slant") {
                if v.eq_ignore_ascii_case("italic") {
                    style = Style::Italic;
                } else if v.eq_ignore_ascii_case("oblique") {
                    style = Style::Oblique;
                }
            }
        } else if attr.eq_ignore_ascii_case("bold") {
            weight = Weight::BOLD;
        } else if attr.eq_ignore_ascii_case("italic") {
            style = Style::Italic;
        } else if attr.eq_ignore_ascii_case("oblique") {
            style = Style::Oblique;
        }
    }

    ParsedFontSpec {
        family,
        px_size,
        weight,
        style,
    }
}

fn is_generic_family(fam: &str) -> bool {
    matches!(
        fam.to_ascii_lowercase().as_str(),
        "monospace" | "mono" | "sans" | "sans-serif" | "serif" | "cursive" | "fantasy"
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

fn swash_face_matches(fr: &FontRef<'_>, parsed: &ParsedFontSpec<'_>) -> bool {
    let family_match = fr.localized_strings().any(|s| {
        matches!(
            s.id(),
            StringId::Family | StringId::TypographicFamily | StringId::WwsFamily
        ) && swash_str_eq_ignore_ascii_case(s, parsed.family)
    });
    if !family_match {
        return false;
    }
    let attrs = fr.attributes();
    let style_ok = matches!(
        (parsed.style, attrs.style()),
        (Style::Normal, swash::Style::Normal)
            | (Style::Italic, swash::Style::Italic)
            | (Style::Oblique, swash::Style::Oblique(_))
    );
    if !style_ok {
        return false;
    }
    (i32::from(attrs.weight().0) - i32::from(parsed.weight.0)).abs() <= 50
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
/// and verifying candidate faces with `swash` without scanning all system fonts.
fn find_font_direct(parsed: &ParsedFontSpec<'_>) -> Option<(PathBuf, u32, Arc<Vec<u8>>)> {
    let norm_family = normalize_font_token(parsed.family);
    if norm_family.is_empty() {
        return None;
    }
    let norm_bytes = norm_family.as_bytes();
    let mut candidates = Vec::new();
    for dir in font_search_dirs() {
        candidates.clear();
        collect_font_candidates(&dir, norm_bytes, parsed.weight, parsed.style, &mut candidates);
        if candidates.is_empty() {
            continue;
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for (_, _, path) in candidates.iter().take(8) {
            let Ok(raw) = fs::read(path) else {
                continue;
            };
            let data = Arc::new(raw);
            let Some(fdr) = FontDataRef::new(&data) else {
                continue;
            };
            for (idx, fr) in fdr.fonts().enumerate() {
                if swash_face_matches(&fr, parsed) {
                    return Some((path.clone(), idx as u32, data));
                }
            }
        }
    }
    None
}

fn fc_pattern_for_spec(parsed: &ParsedFontSpec<'_>) -> String {
    let mut pat = parsed.family.to_string();
    match parsed.weight {
        Weight::BOLD => pat.push_str(":weight=bold"),
        Weight::MEDIUM => pat.push_str(":weight=medium"),
        Weight::LIGHT => pat.push_str(":weight=light"),
        _ => {}
    }
    match parsed.style {
        Style::Italic => pat.push_str(":slant=italic"),
        Style::Oblique => pat.push_str(":slant=oblique"),
        Style::Normal => {}
    }
    pat
}

/// Resolve a Fontconfig pattern using `fc-match` (backed by Fontconfig's binary cache).
/// Returns `Some((families_csv, file_path, face_index))` if `fc-match` succeeded.
fn fc_match_query(pattern: &str) -> Option<(String, PathBuf, u32)> {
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
    let index = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    if file.is_empty() {
        return None;
    }
    Some((families, PathBuf::from(file), index))
}

fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.strip_prefix('#')?;
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some((r * 17, g * 17, b * 17))
        }
        _ => None,
    }
}

/// Script-bucketed fallback face IDs for fast per-codepoint glyph fallback.
struct FallbackBuckets {
    common: Vec<FontId>,
    emoji: Vec<FontId>,
    cjk: Vec<FontId>,
    other: Vec<FontId>,
}

impl FallbackBuckets {
    fn from_db(db: &Database) -> Self {
        let mut common = Vec::new();
        let mut emoji = Vec::new();
        let mut cjk = Vec::new();
        let mut other_regular = Vec::new();
        let mut other_styled = Vec::new();

        for face in db.faces() {
            let fam = face
                .families
                .first()
                .map_or("", |(name, _)| name.as_str());
            let is_regular = face.weight == Weight::NORMAL && face.style == Style::Normal;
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

    fn first_any(&self) -> Option<FontId> {
        self.common
            .first()
            .or_else(|| self.other.first())
            .or_else(|| self.cjk.first())
            .or_else(|| self.emoji.first())
            .copied()
    }
}

/// Off-screen pixmap & pure-Rust text/shape drawing context.
pub struct Drw {
    conn: Arc<RustConnection>,
    screen_num: usize,
    root: u32,
    w: i32,
    h: i32,
    visual: VisualFormat,
    drawable: u32,
    gc: u32,
    fontdb: Option<Database>,
    loaded_faces: HashSet<(PathBuf, u32)>,
    loaded_face_ids: HashSet<FontId>,
    fallback: Option<FallbackBuckets>,
    primary_px_size: f32,
    scale_ctx: ScaleContext,
    fonts: Vec<Fnt>,
    nomatches: [u32; 128],
    ellipsis_width: Option<u32>,
    invalid_width: Option<u32>,
}

impl Drw {
    /// Create a new drawing surface of size `(w.max(1), h.max(1))`.
    pub fn create(
        conn: Arc<RustConnection>,
        screen_num: usize,
        root: Window,
        w: i32,
        h: i32,
    ) -> Self {
        let cw = w.max(1);
        let ch = h.max(1);
        let root_u32 = root as u32;
        let visual = VisualFormat::from_connection(&conn, screen_num);

        let drawable = conn.generate_id().unwrap_or(0);
        if drawable != 0 {
            let _ = conn.create_pixmap(visual.depth, drawable, root_u32, cw as u16, ch as u16);
        }

        let gc = conn.generate_id().unwrap_or(0);
        if gc != 0 {
            let gc_aux = CreateGCAux::new()
                .line_width(1)
                .line_style(LineStyle::SOLID)
                .cap_style(CapStyle::BUTT)
                .join_style(JoinStyle::MITER);
            let _ = conn.create_gc(gc, root_u32, &gc_aux);
        }

        Self {
            conn,
            screen_num,
            root: root_u32,
            w: cw,
            h: ch,
            visual,
            drawable,
            gc,
            fontdb: None,
            loaded_faces: HashSet::new(),
            loaded_face_ids: HashSet::new(),
            fallback: None,
            primary_px_size: 16.0,
            scale_ctx: ScaleContext::new(),
            fonts: Vec::new(),
            nomatches: [0; 128],
            ellipsis_width: None,
            invalid_width: None,
        }
    }

    fn ensure_fontdb(&mut self) {
        if self.fontdb.is_none() {
            let mut db = Database::new();
            db.load_system_fonts();
            let fb = FallbackBuckets::from_db(&db);
            self.fontdb = Some(db);
            self.fallback = Some(fb);
        }
    }

    pub fn width(&self) -> i32 {
        self.w
    }

    pub fn height(&self) -> i32 {
        self.h
    }

    pub fn gc(&self) -> u32 {
        self.gc
    }

    pub fn primary_font_height(&self) -> i32 {
        self.fonts.first().map_or(1, |f| f.h)
    }

    pub fn has_fonts(&self) -> bool {
        !self.fonts.is_empty()
    }

    /// Resize the off-screen pixmap, clamping dimensions to `>= 1`.
    pub fn resize(&mut self, w: i32, h: i32) {
        let cw = w.max(1);
        let ch = h.max(1);
        self.w = cw;
        self.h = ch;
        if self.drawable != 0 {
            let _ = self.conn.free_pixmap(self.drawable);
        }
        self.drawable = self.conn.generate_id().unwrap_or(0);
        if self.drawable != 0 {
            let _ = self.conn.create_pixmap(
                self.visual.depth,
                self.drawable,
                self.root,
                cw as u16,
                ch as u16,
            );
        }
    }

    fn read_face_bytes(&self, id: FontId) -> Option<(Arc<Vec<u8>>, u32, Option<PathBuf>)> {
        let face = self.fontdb.as_ref()?.face(id)?;
        let index = face.index;
        let (bytes, path) = match &face.source {
            FontSource::Binary(data) => (Arc::new(data.as_ref().as_ref().to_vec()), None),
            FontSource::File(path) => (Arc::new(fs::read(path).ok()?), Some(path.clone())),
        };
        Some((bytes, index, path))
    }

    fn fnt_from_bytes(data: Arc<Vec<u8>>, index: u32, px_size: f32) -> Option<Fnt> {
        let font_ref = FontRef::from_index(&data, index as usize)?;
        let offset = font_ref.offset;
        let key = font_ref.key;
        let charmap_proxy = CharmapProxy::from_font(&font_ref);
        let metrics_proxy = MetricsProxy::from_font(&font_ref);
        let metrics = metrics_proxy.materialize_metrics(&font_ref, &[]).scale(px_size);
        let ascent = metrics.ascent.ceil().max(1.0) as i32;
        let descent = metrics.descent.ceil().max(0.0) as i32;
        let h = (ascent + descent).max(1);
        Some(Fnt {
            data,
            offset,
            key,
            charmap_proxy,
            metrics_proxy,
            px_size,
            h,
            ascent,
            charmap_cache: HashMap::new(),
            glyph_cache: HashMap::new(),
        })
    }

    fn build_fnt(&self, id: FontId, px_size: f32) -> Option<(Fnt, Option<(PathBuf, u32)>)> {
        let (data, index, path) = self.read_face_bytes(id)?;
        let fnt = Self::fnt_from_bytes(data, index, px_size)?;
        Some((fnt, path.map(|p| (p, index))))
    }

    fn query_font_spec(&self, parsed: &ParsedFontSpec<'_>) -> Option<FontId> {
        let db = self.fontdb.as_ref()?;
        let fam = parsed.family;
        if fam.is_empty() {
            return None;
        }
        let family_enum = match fam.to_ascii_lowercase().as_str() {
            "monospace" | "mono" => Family::Monospace,
            "sans" | "sans-serif" => Family::SansSerif,
            "serif" => Family::Serif,
            "cursive" => Family::Cursive,
            "fantasy" => Family::Fantasy,
            _ => Family::Name(fam),
        };
        let query = Query {
            families: &[family_enum],
            weight: parsed.weight,
            style: parsed.style,
            ..Query::default()
        };
        if let Some(id) = db.query(&query) {
            return Some(id);
        }
        // Fallback: try case-insensitive family match among installed faces.
        let lower = fam.to_ascii_lowercase();
        db.faces()
            .find(|face| {
                face.families
                    .iter()
                    .any(|(name, _)| name.to_ascii_lowercase() == lower)
            })
            .map(|face| face.id)
    }

    fn load_font_spec(&mut self, parsed: &ParsedFontSpec<'_>) -> Option<Fnt> {
        if parsed.family.is_empty() {
            return None;
        }
        let generic = is_generic_family(parsed.family);

        // Tier 1: Pure-Rust direct filename lookup + swash verification (zero subprocesses,
        // avoids scanning all system fonts).
        if !generic
            && let Some((path, index, data)) = find_font_direct(parsed)
            && let Some(fnt) = Self::fnt_from_bytes(data, index, parsed.px_size)
        {
            self.loaded_faces.insert((path, index));
            return Some(fnt);
        }

        // Tier 2: Fontconfig binary cache query via `fc-match` (fast for generic families,
        // Fontconfig aliases, and fonts whose filename differs from their family name).
        let fc_pat = fc_pattern_for_spec(parsed);
        if let Some((fams, path, index)) = fc_match_query(&fc_pat) {
            let exact_match = generic
                || fams
                    .split(',')
                    .any(|f| f.trim().eq_ignore_ascii_case(parsed.family));
            if exact_match
                && let Ok(raw) = fs::read(&path)
                && let Some(fnt) = Self::fnt_from_bytes(Arc::new(raw), index, parsed.px_size)
            {
                self.loaded_faces.insert((path, index));
                return Some(fnt);
            }
            // `fc-match` succeeded and confirmed the named family is absent; don't scan all fonts.
            return None;
        }

        // Tier 3: Lazy `fontdb` scan fallback if `fc-match` is unavailable.
        self.ensure_fontdb();
        let id = self.query_font_spec(parsed)?;
        let (fnt, face_key) = self.build_fnt(id, parsed.px_size)?;
        self.loaded_face_ids.insert(id);
        if let Some(fk) = face_key {
            self.loaded_faces.insert(fk);
        }
        Some(fnt)
    }

    /// Load a set of fonts, clearing any previously loaded fonts and resetting caches.
    pub fn fontset_create(&mut self, font_names: &[String]) -> usize {
        self.fonts.clear();
        self.loaded_faces.clear();
        self.loaded_face_ids.clear();
        let mut first_px_size: Option<f32> = None;

        for name in font_names {
            let parsed = parse_font_spec(name);
            if first_px_size.is_none() {
                first_px_size = Some(parsed.px_size);
            }
            if let Some(fnt) = self.load_font_spec(&parsed) {
                if self.fonts.is_empty() {
                    self.primary_px_size = parsed.px_size;
                }
                self.fonts.push(fnt);
            }
        }

        // If names were supplied but none matched directly (e.g. custom font absent on CI),
        // fall back to system monospace/sans-serif like Fontconfig does.
        if self.fonts.is_empty() && !font_names.is_empty() {
            let px_size = first_px_size.unwrap_or(16.0);
            let mut loaded_fallback = false;
            for generic_pat in ["monospace", "sans-serif", "serif"] {
                if let Some((_, path, index)) = fc_match_query(generic_pat)
                    && let Ok(raw) = fs::read(&path)
                    && let Some(fnt) = Self::fnt_from_bytes(Arc::new(raw), index, px_size)
                {
                    self.primary_px_size = px_size;
                    self.loaded_faces.insert((path, index));
                    self.fonts.push(fnt);
                    loaded_fallback = true;
                    break;
                }
            }
            if !loaded_fallback {
                self.ensure_fontdb();
                let fallback_id = self
                    .fontdb
                    .as_ref()
                    .and_then(|db| {
                        db.query(&Query {
                            families: &[Family::Monospace, Family::SansSerif, Family::Serif],
                            ..Query::default()
                        })
                    })
                    .or_else(|| self.fallback.as_ref().and_then(FallbackBuckets::first_any));
                if let Some(id) = fallback_id
                    && let Some((fnt, face_key)) = self.build_fnt(id, px_size)
                {
                    self.primary_px_size = px_size;
                    self.loaded_face_ids.insert(id);
                    if let Some(fk) = face_key {
                        self.loaded_faces.insert(fk);
                    }
                    self.fonts.push(fnt);
                }
            }
        }

        self.nomatches = [0; 128];
        self.ellipsis_width = None;
        self.invalid_width = None;
        self.fonts.len()
    }

    /// Allocate a single color by `#RRGGBB` / `#RGB` or X11 named color.
    pub fn clr_create(&self, clrname: &str) -> Result<(RgbColor, Pixel), X11Error> {
        if let Some((r, g, b)) = parse_hex_color(clrname) {
            let pixel = if self.visual.is_true_color {
                u64::from(self.visual.encode_rgb(r, g, b))
            } else {
                let cmap = self.conn.setup().roots[self.screen_num].default_colormap;
                let r16 = u16::from(r) * 257;
                let g16 = u16::from(g) * 257;
                let b16 = u16::from(b) * 257;
                let reply = self
                    .conn
                    .alloc_color(cmap, r16, g16, b16)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .ok_or_else(|| X11Error::ColorAllocFailed(clrname.to_string()))?;
                u64::from(reply.pixel) | (0xFF_u64 << 24)
            };
            let clr = RgbColor { r, g, b, pixel };
            return Ok((clr, pixel));
        }

        let cmap = self.conn.setup().roots[self.screen_num].default_colormap;
        let reply = self
            .conn
            .alloc_named_color(cmap, clrname.as_bytes())
            .ok()
            .and_then(|c| c.reply().ok())
            .ok_or_else(|| X11Error::ColorAllocFailed(clrname.to_string()))?;
        let r = (reply.exact_red >> 8) as u8;
        let g = (reply.exact_green >> 8) as u8;
        let b = (reply.exact_blue >> 8) as u8;
        let pixel = if self.visual.is_true_color {
            u64::from(self.visual.encode_rgb(r, g, b))
        } else {
            u64::from(reply.pixel) | (0xFF_u64 << 24)
        };
        Ok((RgbColor { r, g, b, pixel }, pixel))
    }

    /// Allocate a 3-color scheme `(fg, bg, border)`.
    pub fn scm_create(
        &self,
        fg: &str,
        bg: &str,
        border: &str,
    ) -> Result<ColorScheme, X11Error> {
        let (c_fg, p_fg) = self.clr_create(fg)?;
        let (c_bg, p_bg) = self.clr_create(bg)?;
        let (c_bd, p_bd) = self.clr_create(border)?;
        Ok(ColorScheme {
            fg: c_fg,
            bg: c_bg,
            border: c_bd,
            fg_pixel: p_fg,
            bg_pixel: p_bg,
            border_pixel: p_bd,
        })
    }

    /// Free a [`ColorScheme`] (no-op for pure-Rust color values; kept for API compatibility).
    pub fn scm_free(&self, _scm: ColorScheme) {}

    /// Draw a filled or outlined rectangle onto the off-screen pixmap.
    #[allow(clippy::too_many_arguments)]
    pub fn rect(
        &self,
        scm: &ColorScheme,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        filled: bool,
        invert: bool,
    ) {
        let pixel = if invert { scm.bg_pixel } else { scm.fg_pixel };
        let _ = self
            .conn
            .change_gc(self.gc, &ChangeGCAux::new().foreground(pixel as u32));
        if filled {
            let rect = Rectangle {
                x: x as i16,
                y: y as i16,
                width: w.max(0) as u16,
                height: h.max(0) as u16,
            };
            let _ = self.conn.poly_fill_rectangle(self.drawable, self.gc, &[rect]);
        } else {
            let rect = Rectangle {
                x: x as i16,
                y: y as i16,
                width: (w - 1).max(0) as u16,
                height: (h - 1).max(0) as u16,
            };
            let _ = self.conn.poly_rectangle(self.drawable, self.gc, &[rect]);
        }
    }

    /// Draw a scaled filled polygon or polyline onto the off-screen pixmap.
    #[allow(clippy::too_many_arguments)]
    pub fn polygon(
        &self,
        scm: &ColorScheme,
        x: i32,
        y: i32,
        ow: i32,
        oh: i32,
        sw: i32,
        sh: i32,
        points: &[(i32, i32)],
        shape: u32,
        filled: bool,
    ) {
        if points.is_empty() {
            return;
        }
        let scaled = scale_polygon(x, y, ow, oh, sw, sh, filled, points);
        let xpts: Vec<Point> = scaled
            .into_iter()
            .map(|(px, py)| Point {
                x: px as i16,
                y: py as i16,
            })
            .collect();
        let _ = self
            .conn
            .change_gc(self.gc, &ChangeGCAux::new().foreground(scm.fg_pixel as u32));
        if filled {
            let poly_shape = match shape {
                0 => PolyShape::COMPLEX,
                1 => PolyShape::NONCONVEX,
                2 => PolyShape::CONVEX,
                _ => PolyShape::NONCONVEX,
            };
            let _ = self
                .conn
                .fill_poly(self.drawable, self.gc, poly_shape, CoordMode::ORIGIN, &xpts);
        } else {
            let _ = self
                .conn
                .poly_line(CoordMode::ORIGIN, self.drawable, self.gc, &xpts);
        }
    }

    fn font_get_exts_width(font: &mut Fnt, bytes: &[u8]) -> u32 {
        if bytes.is_empty() {
            return 0;
        }
        let mut total = 0.0f32;
        let mut pos = 0usize;
        while pos < bytes.len() {
            let (cp, step, _) = utf8_decode(bytes, pos);
            if step == 0 {
                break;
            }
            let (_, adv) = font.lookup_cp(cp);
            total += adv;
            pos += step;
        }
        if total > 0.0 {
            total.round() as u32
        } else {
            0
        }
    }

    fn char_exists(font: &mut Fnt, cp: u32) -> bool {
        font.lookup_cp(cp).0 != 0
    }

    fn probe_bucket_for_cp(&mut self, bucket: &[FontId], cp: u32) -> Option<Fnt> {
        let px_size = self.primary_px_size;
        for &id in bucket {
            if self.loaded_face_ids.contains(&id) {
                continue;
            }
            let Some((data, index, path)) = self.read_face_bytes(id) else {
                continue;
            };
            if let Some(ref p) = path
                && self.loaded_faces.contains(&(p.clone(), index))
            {
                self.loaded_face_ids.insert(id);
                continue;
            }
            let has_cp = FontRef::from_index(&data, index as usize)
                .is_some_and(|fr| fr.charmap().map(cp) != 0);
            if has_cp {
                let fnt = Self::fnt_from_bytes(data, index, px_size)?;
                self.loaded_face_ids.insert(id);
                if let Some(p) = path {
                    self.loaded_faces.insert((p, index));
                }
                return Some(fnt);
            }
        }
        None
    }

    fn match_fallback_font(&mut self, cp: u32) -> Option<Fnt> {
        // Fast path: query Fontconfig's pre-indexed charset cache via `fc-match`
        // so missing glyphs resolve in ~5ms without scanning all system fonts.
        let pat = format!(":charset={cp:x}");
        if let Some((_, path, index)) = fc_match_query(&pat) {
            if !self.loaded_faces.contains(&(path.clone(), index))
                && let Ok(raw) = fs::read(&path)
            {
                let data = Arc::new(raw);
                let has_cp = FontRef::from_index(&data, index as usize)
                    .is_some_and(|fr| fr.charmap().map(cp) != 0);
                if has_cp && let Some(fnt) = Self::fnt_from_bytes(data, index, self.primary_px_size)
                {
                    self.loaded_faces.insert((path, index));
                    return Some(fnt);
                }
            }
            // If `fc-match` already returned a loaded face or a face lacking `cp`,
            // no installed font covers `cp` in Fontconfig's index.
            return None;
        }

        // Fallback path when `fc-match` is unavailable: lazily populate `fontdb`.
        self.ensure_fontdb();
        let is_emoji_or_sym = cp >= 0x1F000 || (0x2190..=0x2BFF).contains(&cp);
        let is_cjk = (0x2E80..=0x9FFF).contains(&cp)
            || (0xAC00..=0xD7AF).contains(&cp)
            || (0xF900..=0xFAFF).contains(&cp)
            || (0xFF00..=0xFFEF).contains(&cp);

        let order: [usize; 4] = if is_emoji_or_sym {
            [1, 0, 3, 2] // emoji -> common -> other -> cjk
        } else if is_cjk {
            [2, 0, 3, 1] // cjk -> common -> other -> emoji
        } else {
            [0, 3, 1, 2] // common -> other -> emoji -> cjk
        };

        for idx in order {
            let bucket: Vec<FontId> = match (idx, self.fallback.as_ref()) {
                (0, Some(fb)) => fb.common.clone(),
                (1, Some(fb)) => fb.emoji.clone(),
                (2, Some(fb)) => fb.cjk.clone(),
                (_, Some(fb)) => fb.other.clone(),
                (_, None) => Vec::new(),
            };
            if let Some(fnt) = self.probe_bucket_for_cp(&bucket, cp) {
                return Some(fnt);
            }
        }
        None
    }

    fn render_run_to_canvas(
        scale_ctx: &mut ScaleContext,
        canvas: &mut TextCanvas,
        font: &mut Fnt,
        fg: RgbColor,
        start_x: i32,
        baseline_y: i32,
        bytes: &[u8],
    ) {
        let mut pen_x = start_x as f32;
        let mut pos = 0usize;
        while pos < bytes.len() {
            let (cp, step, _) = utf8_decode(bytes, pos);
            if step == 0 {
                break;
            }
            let (gid, adv) = font.lookup_cp(cp);
            if let Some(image) = font.render_glyph(scale_ctx, gid) {
                let gx = pen_x.round() as i32 + image.placement.left;
                let gy = baseline_y - image.placement.top;
                let gw = image.placement.width as usize;
                let gh = image.placement.height as usize;

                match image.content {
                    Content::Mask => {
                        for row in 0..gh {
                            for col in 0..gw {
                                let a = image.data[row * gw + col];
                                canvas.blend_pixel(
                                    gx + col as i32,
                                    gy + row as i32,
                                    fg.r,
                                    fg.g,
                                    fg.b,
                                    a,
                                );
                            }
                        }
                    }
                    Content::Color => {
                        for row in 0..gh {
                            for col in 0..gw {
                                let base = (row * gw + col) * 4;
                                if base + 3 < image.data.len() {
                                    canvas.blend_pixel(
                                        gx + col as i32,
                                        gy + row as i32,
                                        image.data[base],
                                        image.data[base + 1],
                                        image.data[base + 2],
                                        image.data[base + 3],
                                    );
                                }
                            }
                        }
                    }
                    Content::SubpixelMask => {
                        for row in 0..gh {
                            for col in 0..gw {
                                let base = (row * gw + col) * 4;
                                if base + 2 < image.data.len() {
                                    let a = ((u16::from(image.data[base])
                                        + u16::from(image.data[base + 1])
                                        + u16::from(image.data[base + 2]))
                                        / 3) as u8;
                                    canvas.blend_pixel(
                                        gx + col as i32,
                                        gy + row as i32,
                                        fg.r,
                                        fg.g,
                                        fg.b,
                                        a,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            pen_x += adv;
            pos += step;
        }
    }

    fn upload_canvas(&self, canvas: &TextCanvas) {
        if canvas.dirty_min_x >= canvas.dirty_max_x
            || canvas.height == 0
            || self.drawable == 0
            || self.gc == 0
        {
            return;
        }
        let dirty_x0 = canvas.dirty_min_x;
        let dirty_w = canvas.dirty_max_x - dirty_x0;
        let bpp = self.visual.bytes_per_pixel();
        let row_bytes = dirty_w * bpp;
        if row_bytes == 0 {
            return;
        }
        // Keep each PutImage request well below the X11 server's max request size.
        let max_req = self
            .conn
            .maximum_request_bytes()
            .saturating_sub(64)
            .max(row_bytes);
        let max_rows = (max_req / row_bytes).max(1);

        let mut start_row = 0usize;
        while start_row < canvas.height {
            let chunk_rows = (canvas.height - start_row).min(max_rows);
            let mut raw = vec![0u8; chunk_rows * row_bytes];
            for r in 0..chunk_rows {
                let src_row = start_row + r;
                for c in 0..dirty_w {
                    let [red, green, blue] = canvas.pixels[src_row * canvas.width + dirty_x0 + c];
                    let px = self.visual.encode_rgb(red, green, blue);
                    let off = (r * dirty_w + c) * bpp;
                    self.visual.write_pixel(&mut raw[off..off + bpp], px);
                }
            }
            let _ = self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.drawable,
                self.gc,
                dirty_w as u16,
                chunk_rows as u16,
                (canvas.origin_x + dirty_x0 as i32) as i16,
                (canvas.origin_y + start_row as i32) as i16,
                0,
                self.visual.depth,
                &raw,
            );
            start_row += chunk_rows;
        }
    }

    #[inline]
    fn nomatch_hash(cp: u32) -> (usize, usize) {
        let h0 = ((cp >> 16) ^ cp).wrapping_mul(0x21F0_AAAD);
        let h1 = ((h0 >> 15) ^ h0).wrapping_mul(0xD35A_2D97);
        let idx0 = (((h1 >> 15) ^ h1) % 128) as usize;
        let idx1 = ((h1 >> 17) % 128) as usize;
        (idx0, idx1)
    }

    #[allow(clippy::too_many_arguments)]
    fn text_bytes_inner(
        &mut self,
        scm: Option<&ColorScheme>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        bytes: &[u8],
        invert: bool,
        clamp_w: Option<u32>,
        mut canvas: Option<&mut TextCanvas>,
    ) -> i32 {
        let render = x != 0 || y != 0 || w != 0 || h != 0;
        if self.fonts.is_empty() {
            return 0;
        }
        if render && (scm.is_none() || w == 0) {
            return 0;
        }

        let mut cur_x = x;
        let mut rem_w = if render {
            w
        } else {
            clamp_w.unwrap_or(u32::MAX)
        };

        let mut owned_canvas: Option<TextCanvas> = None;
        if render {
            let Some(s) = scm else {
                return 0;
            };
            let bg_clr = if invert { s.fg } else { s.bg };
            if canvas.is_none() {
                // Fill the full background rectangle via a tiny X11 PolyFillRectangle request,
                // then upload only the glyph-touched sub-rectangle via PutImage.
                let _ = self.conn.change_gc(
                    self.gc,
                    &ChangeGCAux::new().foreground(bg_clr.pixel as u32),
                );
                let _ = self.conn.poly_fill_rectangle(
                    self.drawable,
                    self.gc,
                    &[Rectangle {
                        x: x as i16,
                        y: y as i16,
                        width: w as u16,
                        height: h as u16,
                    }],
                );
                if w < lpad || bytes.is_empty() {
                    return x + w as i32;
                }
                owned_canvas = Some(TextCanvas::new(x, y, w as usize, h as usize, bg_clr));
            } else if w < lpad {
                return x + w as i32;
            }
            cur_x += lpad as i32;
            rem_w -= lpad;
        }

        if render && self.ellipsis_width.is_none() {
            let w0 = self.text_bytes_inner(None, 0, 0, 0, 0, 0, b"...", false, None, None);
            self.ellipsis_width = Some(w0.max(0) as u32);
        }

        let ellipsis_w = self.ellipsis_width.unwrap_or(0);
        let mut invalid_w_opt = self.invalid_width;
        let mut pos = 0usize;
        let mut used_font_idx = 0usize;
        let mut overflow = false;
        let mut ellipsis_x = 0i32;
        let mut ellipsis_rem_w = 0u32;
        let mut charexists = false;

        while pos < bytes.len() && !overflow {
            let start_pos = pos;
            let mut ew = 0u32;
            let mut utf8_str_len = 0usize;
            let mut ellipsis_len = 0usize;
            let mut utf8_err = false;
            let mut err_width = 0u32;
            let mut next_font_idx: Option<usize> = None;

            while pos < bytes.len() {
                let (cp, char_len, is_err) = utf8_decode(bytes, pos);
                if is_err {
                    let iw = match invalid_w_opt {
                        Some(v) => v,
                        None => {
                            let w0 = self.text_bytes_inner(
                                None,
                                0,
                                0,
                                0,
                                0,
                                0,
                                "\u{FFFD}".as_bytes(),
                                false,
                                None,
                                None,
                            );
                            let v = w0.max(0) as u32;
                            self.invalid_width = Some(v);
                            invalid_w_opt = Some(v);
                            v
                        }
                    };
                    if ew.saturating_add(ellipsis_w) <= rem_w {
                        ellipsis_x = cur_x + ew as i32;
                        ellipsis_rem_w = rem_w - ew;
                        ellipsis_len = utf8_str_len;
                    }
                    if ew.saturating_add(iw) > rem_w {
                        overflow = true;
                        if !render {
                            cur_x = cur_x.saturating_add(iw as i32);
                        } else {
                            utf8_str_len = ellipsis_len;
                        }
                    } else {
                        utf8_err = true;
                        err_width = iw;
                        pos += char_len;
                    }
                    break;
                }

                let mut found_idx: Option<usize> = None;
                let mut tmp_w = 0u32;
                for (idx, cf) in self.fonts.iter_mut().enumerate() {
                    let ex = if charexists {
                        true
                    } else {
                        Self::char_exists(cf, cp)
                    };
                    if ex {
                        charexists = true;
                        tmp_w = Self::font_get_exts_width(cf, &bytes[pos..pos + char_len]);
                        found_idx = Some(idx);
                        break;
                    }
                }

                if charexists {
                    if ew.saturating_add(ellipsis_w) <= rem_w {
                        ellipsis_x = cur_x + ew as i32;
                        ellipsis_rem_w = rem_w - ew;
                        ellipsis_len = utf8_str_len;
                    }
                    if ew.saturating_add(tmp_w) > rem_w {
                        overflow = true;
                        if !render {
                            cur_x = cur_x.saturating_add(tmp_w as i32);
                        } else {
                            utf8_str_len = ellipsis_len;
                        }
                    } else if found_idx == Some(used_font_idx) {
                        pos += char_len;
                        utf8_str_len += char_len;
                        ew = ew.saturating_add(tmp_w);
                    } else {
                        next_font_idx = found_idx;
                    }
                }

                if overflow || !charexists || next_font_idx.is_some() {
                    break;
                } else {
                    charexists = false;
                }
            }

            if utf8_str_len > 0 {
                if render
                    && let (Some(s), Some(uf)) = (scm, self.fonts.get_mut(used_font_idx))
                {
                    let ty = y + (h as i32 - uf.h) / 2 + uf.ascent;
                    let fg = if invert { s.bg } else { s.fg };
                    let target_canvas = owned_canvas.as_mut().or(canvas.as_deref_mut());
                    if let Some(c) = target_canvas {
                        Self::render_run_to_canvas(
                            &mut self.scale_ctx,
                            c,
                            uf,
                            fg,
                            cur_x,
                            ty,
                            &bytes[start_pos..start_pos + utf8_str_len],
                        );
                    }
                }
                cur_x = cur_x.saturating_add(ew as i32);
                rem_w = rem_w.saturating_sub(ew);
            }

            if utf8_err && !overflow {
                if render && rem_w > 0 {
                    let target_canvas = owned_canvas.as_mut().or(canvas.as_deref_mut());
                    let _ = self.text_bytes_inner(
                        scm,
                        cur_x,
                        y,
                        rem_w,
                        h,
                        0,
                        "\u{FFFD}".as_bytes(),
                        invert,
                        None,
                        target_canvas,
                    );
                }
                cur_x = cur_x.saturating_add(err_width as i32);
                rem_w = rem_w.saturating_sub(err_width);
            }

            if render && overflow && ellipsis_rem_w > 0 {
                let target_canvas = owned_canvas.as_mut().or(canvas.as_deref_mut());
                let _ = self.text_bytes_inner(
                    scm,
                    ellipsis_x,
                    y,
                    ellipsis_rem_w,
                    h,
                    0,
                    b"...",
                    invert,
                    None,
                    target_canvas,
                );
            }

            if pos >= bytes.len() || overflow {
                break;
            } else if utf8_err {
                charexists = false;
            } else if let Some(ni) = next_font_idx {
                charexists = false;
                used_font_idx = ni;
            } else {
                let (cp, _, _) = utf8_decode(bytes, pos);
                let (h0, h1) = Self::nomatch_hash(cp);
                if self.nomatches[h0] == cp || self.nomatches[h1] == cp {
                    charexists = true;
                    used_font_idx = 0;
                } else if let Some(fb_font) = self.match_fallback_font(cp) {
                    let new_idx = self.fonts.len();
                    self.fonts.push(fb_font);
                    used_font_idx = new_idx;
                    charexists = false;
                } else {
                    let slot = if self.nomatches[h0] != 0 { h1 } else { h0 };
                    self.nomatches[slot] = cp;
                    charexists = true;
                    used_font_idx = 0;
                }
            }
        }

        if let Some(ref c) = owned_canvas {
            self.upload_canvas(c);
        }

        cur_x + if render { rem_w as i32 } else { 0 }
    }

    /// Measure or render UTF-8 (or raw potentially-invalid byte) text with dynamic font
    /// fallback and ellipsis truncation on overflow.
    #[allow(clippy::too_many_arguments)]
    pub fn text_bytes(
        &mut self,
        scm: Option<&ColorScheme>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        bytes: &[u8],
        invert: bool,
        clamp_w: Option<u32>,
    ) -> i32 {
        self.text_bytes_inner(scm, x, y, w, h, lpad, bytes, invert, clamp_w, None)
    }

    /// Measure or render a `&str` slice.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        scm: Option<&ColorScheme>,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        lpad: u32,
        s: &str,
        invert: bool,
    ) -> i32 {
        self.text_bytes(scm, x, y, w, h, lpad, s.as_bytes(), invert, None)
    }

    /// Measure the full pixel width of `s`.
    pub fn fontset_get_width(&mut self, s: &str) -> u32 {
        self.fontset_get_width_bytes(s.as_bytes())
    }

    /// Measure the full pixel width of raw UTF-8 (or invalid) bytes.
    pub fn fontset_get_width_bytes(&mut self, bytes: &[u8]) -> u32 {
        if self.fonts.is_empty() || bytes.is_empty() {
            return 0;
        }
        self.text_bytes(None, 0, 0, 0, 0, 0, bytes, false, None)
            .max(0) as u32
    }

    /// Measure pixel width of `s`, stopping once width exceeds `n`.
    pub fn fontset_get_width_clamp(&mut self, s: &str, n: u32) -> u32 {
        self.fontset_get_width_clamp_bytes(s.as_bytes(), n)
    }

    /// Measure pixel width of raw bytes, stopping once width exceeds `n`.
    pub fn fontset_get_width_clamp_bytes(&mut self, bytes: &[u8], n: u32) -> u32 {
        if self.fonts.is_empty() || bytes.is_empty() || n == 0 {
            return 0;
        }
        let w = self
            .text_bytes(None, 0, 0, 0, 0, 0, bytes, false, Some(n))
            .max(0) as u32;
        w.min(n)
    }

    /// Blit rectangle `(x, y, w, h)` from the off-screen pixmap onto `win`.
    pub fn map(&self, win: Window, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let _ = self.conn.copy_area(
            self.drawable,
            win as u32,
            self.gc,
            x as i16,
            y as i16,
            x as i16,
            y as i16,
            w as u16,
            h as u16,
        );
        let _ = self.conn.flush();
    }

    /// Fill a systray window background using the drawing context's GC.
    pub fn fill_window_bg(&self, win: Window, w: u32, h: u32, pixel: Pixel) {
        let _ = self
            .conn
            .change_gc(self.gc, &ChangeGCAux::new().foreground(pixel as u32));
        let _ = self.conn.poly_fill_rectangle(
            win as u32,
            self.gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: w as u16,
                height: h as u16,
            }],
        );
    }
}

impl Drop for Drw {
    fn drop(&mut self) {
        if self.drawable != 0 {
            let _ = self.conn.free_pixmap(self.drawable);
            self.drawable = 0;
        }
        if self.gc != 0 {
            let _ = self.conn.free_gc(self.gc);
            self.gc = 0;
        }
    }
}
