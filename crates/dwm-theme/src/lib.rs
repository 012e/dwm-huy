//! Shared theme constants for `dwm` and companion X11 utilities (`capture-menu`, `ocr-select`).

pub const FONTS: &[&str] = &["Iosevka Nerd Font:size=13.5"];
pub const DMENU_FONT: &str = "Iosevka Nerd Font:size=20";

pub const COL_GRAY1: &str = "#222222";
pub const COL_GRAY2: &str = "#444444";
pub const COL_GRAY3: &str = "#bbbbbb";
pub const COL_GRAY4: &str = "#eeeeee";
pub const COL_CYAN: &str = "#005577";
pub const COL_BORDER: &str = "#ff1493";

pub const NORM_COLORS: (&str, &str, &str) = (COL_GRAY3, COL_GRAY1, COL_GRAY2);
pub const SEL_COLORS: (&str, &str, &str) = (COL_GRAY4, COL_CYAN, COL_BORDER);
