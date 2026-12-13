//! Pure-Rust X11 (`x11rb`) + `fontdb` + `swash` drawing engine.

mod canvas;
mod font_discovery;
mod visual;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use fontdb::{Database, Family, ID as FontId, Query, Source as FontSource};
use swash::proxy::{CharmapProxy, MetricsProxy};
use swash::scale::image::Image as GlyphImage;
use swash::scale::{Render, ScaleContext, Source as SwashSource, StrikeWith};
use swash::{CacheKey, FontRef};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    CapStyle, ChangeGCAux, ConnectionExt, CoordMode, CreateGCAux, JoinStyle, LineStyle, Point,
    PolyShape, Rectangle,
};
use x11rb::rust_connection::RustConnection;

use self::canvas::TextCanvas;
use self::font_discovery::{
    FallbackBuckets, ParsedFontSpec, fc_match_query, fc_pattern_for_spec, find_font_direct,
    is_generic_family, parse_font_spec,
};
use self::visual::{VisualFormat, parse_hex_color};
use crate::pure::scale_polygon;
use crate::util::utf8_decode;
use crate::x11::{Pixel, Window, X11Error};

/// Maximum cached codepoint-to-glyph entries per font face.
const MAX_CHARMAP_CACHE: usize = 4096;
/// Maximum cached rasterized glyph bitmaps per font face.
const MAX_GLYPH_CACHE: usize = 1024;
/// Maximum total loaded font faces (primary + fallback) to bound memory in long sessions.
const MAX_FALLBACK_FONTS: usize = 32;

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

/// Loaded TrueType/OpenType font face backed by owned bytes with bounded per-codepoint
/// metric and rasterized glyph caches.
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

    pub(super) fn lookup_cp(&mut self, cp: u32) -> (u16, f32) {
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
        if self.charmap_cache.len() >= MAX_CHARMAP_CACHE {
            self.charmap_cache.clear();
        }
        self.charmap_cache.insert(cp, entry);
        entry
    }

    pub(super) fn render_glyph(
        &mut self,
        scale_ctx: &mut ScaleContext,
        gid: u16,
    ) -> Option<&GlyphImage> {
        if !self.glyph_cache.contains_key(&gid) {
            let fr = self.font_ref();
            let mut scaler = scale_ctx.builder(fr).size(self.px_size).hint(true).build();
            let renderer = Render::new(&[
                SwashSource::ColorOutline(0),
                SwashSource::ColorBitmap(StrikeWith::BestFit),
                SwashSource::Outline,
            ]);
            let rendered = renderer.render(&mut scaler, gid);
            if self.glyph_cache.len() >= MAX_GLYPH_CACHE {
                self.glyph_cache.clear();
            }
            self.glyph_cache.insert(gid, rendered);
        }
        self.glyph_cache.get(&gid).and_then(Option::as_ref)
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
    ) -> Result<Self, X11Error> {
        let cw = w.max(1);
        let ch = h.max(1);
        let root_u32 = root as u32;
        let visual = VisualFormat::from_connection(&conn, screen_num);

        let drawable = conn.generate_id().map_err(|_| X11Error::DrwInitFailed)?;
        conn.create_pixmap(visual.depth, drawable, root_u32, cw as u16, ch as u16)
            .map_err(|_| X11Error::DrwInitFailed)?;

        let gc = match conn.generate_id() {
            Ok(id) => id,
            Err(_) => {
                let _ = conn.free_pixmap(drawable);
                return Err(X11Error::DrwInitFailed);
            }
        };
        let gc_aux = CreateGCAux::new()
            .line_width(1)
            .line_style(LineStyle::SOLID)
            .cap_style(CapStyle::BUTT)
            .join_style(JoinStyle::MITER);
        if conn.create_gc(gc, root_u32, &gc_aux).is_err() {
            let _ = conn.free_pixmap(drawable);
            return Err(X11Error::DrwInitFailed);
        }

        Ok(Self {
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
        })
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
        let metrics = metrics_proxy
            .materialize_metrics(&font_ref, &[])
            .scale(px_size);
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
    pub fn scm_create(&self, fg: &str, bg: &str, border: &str) -> Result<ColorScheme, X11Error> {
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
            let _ = self
                .conn
                .poly_fill_rectangle(self.drawable, self.gc, &[rect]);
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
            let _ =
                self.conn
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
        if total > 0.0 { total.round() as u32 } else { 0 }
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
        if self.fonts.len() >= MAX_FALLBACK_FONTS {
            return None;
        }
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
                let _ = self
                    .conn
                    .change_gc(self.gc, &ChangeGCAux::new().foreground(bg_clr.pixel as u32));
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
                if render && let (Some(s), Some(uf)) = (scm, self.fonts.get_mut(used_font_idx)) {
                    let ty = y + (h as i32 - uf.h) / 2 + uf.ascent;
                    let fg = if invert { s.bg } else { s.fg };
                    let target_canvas = owned_canvas.as_mut().or(canvas.as_deref_mut());
                    if let Some(c) = target_canvas {
                        c.render_run(
                            &mut self.scale_ctx,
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
            c.upload(&self.conn, &self.visual, self.drawable, self.gc);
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
