//! Shared `dwm`-matched color theme and font defaults backed by `dwm-theme`.

/// Default font spec read directly from `dwm-theme`.
pub fn default_dwm_font() -> &'static str {
    dwm_theme::FONTS
        .first()
        .copied()
        .unwrap_or("monospace:size=13.5")
}

/// Parse a `#RRGGBB` or `RRGGBB` hex string into `(r, g, b)`.
pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.strip_prefix('#').unwrap_or(hex);
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Brighten an RGB color toward white by `pct` percent (`0..=100`).
pub fn lighten(rgb: (u8, u8, u8), pct: u16) -> (u8, u8, u8) {
    let pct = pct.min(100);
    let mix = |c: u8| -> u8 { ((c as u16 * (100 - pct) + 255 * pct) / 100) as u8 };
    (mix(rgb.0), mix(rgb.1), mix(rgb.2))
}

/// Darken an RGB color toward black by `pct` percent (`0..=100`).
pub fn darken(rgb: (u8, u8, u8), pct: u16) -> (u8, u8, u8) {
    let pct = pct.min(100);
    let mix = |c: u8| -> u8 { ((c as u16 * (100 - pct)) / 100) as u8 };
    (mix(rgb.0), mix(rgb.1), mix(rgb.2))
}

/// Color palette loaded directly from `dwm_theme` (`NORM_COLORS` / `SEL_COLORS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg: (u8, u8, u8),
    pub divider: (u8, u8, u8),
    pub fg: (u8, u8, u8),
    pub fg_muted: (u8, u8, u8),
    pub sel_bg: (u8, u8, u8),
    pub sel_fg: (u8, u8, u8),
    pub border: (u8, u8, u8),
    pub qr_idle: (u8, u8, u8),
    pub select_fill: (u8, u8, u8),
    pub hint_accent: (u8, u8, u8),
}

impl Theme {
    /// Build overlay colors directly from `dwm_theme` (`NORM_COLORS` and `SEL_COLORS`).
    pub fn from_dwm_config() -> Self {
        let bg = parse_hex_rgb(dwm_theme::NORM_COLORS.1).unwrap_or((0x22, 0x22, 0x22));
        let divider = parse_hex_rgb(dwm_theme::NORM_COLORS.2).unwrap_or((0x44, 0x44, 0x44));
        let fg = parse_hex_rgb(dwm_theme::NORM_COLORS.0).unwrap_or((0xBB, 0xBB, 0xBB));
        let sel_fg = parse_hex_rgb(dwm_theme::SEL_COLORS.0).unwrap_or((0xEE, 0xEE, 0xEE));
        let sel_bg = parse_hex_rgb(dwm_theme::SEL_COLORS.1).unwrap_or((0x00, 0x55, 0x77));
        let border = parse_hex_rgb(dwm_theme::SEL_COLORS.2).unwrap_or((0xFF, 0x14, 0x93));
        Self {
            bg,
            divider,
            fg,
            fg_muted: darken(fg, 30),
            sel_bg,
            sel_fg,
            border,
            qr_idle: lighten(sel_bg, 35),
            select_fill: lighten(sel_bg, 25),
            hint_accent: lighten(sel_bg, 40),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_matches_dwm_theme_constants() {
        let theme = Theme::from_dwm_config();
        assert_eq!(theme.bg, parse_hex_rgb(dwm_theme::COL_GRAY1).unwrap());
        assert_eq!(theme.sel_fg, parse_hex_rgb(dwm_theme::COL_GRAY4).unwrap());
        assert_eq!(theme.border, parse_hex_rgb(dwm_theme::COL_BORDER).unwrap());
        assert_eq!(lighten((0, 0, 0), 100), (255, 255, 255));
        assert_eq!(darken((255, 255, 255), 100), (0, 0, 0));
        assert_eq!(parse_hex_rgb("#bad"), None);
    }
}
