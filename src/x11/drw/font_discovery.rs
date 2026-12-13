//! Font specification parsing, direct filename discovery, `fc-match` queries, and `fontdb` fallback buckets.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use fontdb::{Database, ID as FontId, Style, Weight};
use swash::{FontDataRef, FontRef, StringId};

/// Parsed Xft/Fontconfig-style font specification (e.g. `"Iosevka Nerd Font:size=13.5:bold"`).
pub(super) struct ParsedFontSpec<'a> {
    pub(super) family: &'a str,
    pub(super) px_size: f32,
    pub(super) weight: Weight,
    pub(super) style: Style,
}

pub(super) fn parse_font_spec(spec: &str) -> ParsedFontSpec<'_> {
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

pub(super) fn is_generic_family(fam: &str) -> bool {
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
pub(super) fn find_font_direct(
    parsed: &ParsedFontSpec<'_>,
) -> Option<(PathBuf, u32, Arc<Vec<u8>>)> {
    let norm_family = normalize_font_token(parsed.family);
    if norm_family.is_empty() {
        return None;
    }
    let norm_bytes = norm_family.as_bytes();
    let mut candidates = Vec::new();
    for dir in font_search_dirs() {
        candidates.clear();
        collect_font_candidates(
            &dir,
            norm_bytes,
            parsed.weight,
            parsed.style,
            &mut candidates,
        );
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

pub(super) fn fc_pattern_for_spec(parsed: &ParsedFontSpec<'_>) -> String {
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
pub(super) fn fc_match_query(pattern: &str) -> Option<(String, PathBuf, u32)> {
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
pub(super) struct FallbackBuckets {
    pub(super) common: Vec<FontId>,
    pub(super) emoji: Vec<FontId>,
    pub(super) cjk: Vec<FontId>,
    pub(super) other: Vec<FontId>,
}

impl FallbackBuckets {
    pub(super) fn from_db(db: &Database) -> Self {
        let mut common = Vec::new();
        let mut emoji = Vec::new();
        let mut cjk = Vec::new();
        let mut other_regular = Vec::new();
        let mut other_styled = Vec::new();

        for face in db.faces() {
            let fam = face.families.first().map_or("", |(name, _)| name.as_str());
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

    pub(super) fn first_any(&self) -> Option<FontId> {
        self.common
            .first()
            .or_else(|| self.other.first())
            .or_else(|| self.cjk.first())
            .or_else(|| self.emoji.first())
            .copied()
    }
}
