use crate::core::config::WindowWidth;

/// Platform-independent rectangle describing a monitor work area or screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl MonitorRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[allow(dead_code)]
    pub fn intersect_area(self, x: i32, y: i32, w: i32, h: i32) -> i32 {
        0.max((x + w).min(self.x + self.w) - x.max(self.x))
            * 0.max((y + h).min(self.y + self.h) - y.max(self.y))
    }
}

/// Pure text-width measurement interface so `core` stays decoupled from the rendering backend.
pub trait TextMeasurer {
    /// Width of `text` in pixels without horizontal padding.
    fn measure_text(&mut self, text: &str) -> i32;

    /// Height of the primary font line in pixels.
    fn font_height(&self) -> u32;
}

pub fn compute_vertical_layout(
    font_h: u32,
    min_h: u32,
    lines: u32,
    sep_h: u32,
    item_spacing: u32,
) -> (u32, u32, i32, i32) {
    if lines > 0 {
        let input_pad = 5;
        let item_pad = 2;
        let bh = (font_h + item_pad * 2).max(min_h);
        let input_h = (font_h + input_pad * 2).max(min_h);
        let sep_gap = if sep_h > 0 { item_spacing } else { 0 };
        let list_y = (input_h + sep_h + sep_gap) as i32;
        let items_h = lines * bh + lines.saturating_sub(1) * item_spacing + item_pad;
        let total_h = list_y + items_h as i32;
        (bh, input_h, list_y, total_h)
    } else {
        let bh = (font_h + 4).max(min_h);
        (bh, bh, bh as i32, bh as i32)
    }
}

pub fn compute_window_geometry(
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    total_h: i32,
    center: bool,
    topbar: bool,
    width_spec: WindowWidth,
    border_width: u32,
) -> (i32, i32, i32, u32) {
    if center {
        let desired_w = match width_spec {
            WindowWidth::Percent(pct) => ((mon_w as i64 * pct as i64) / 100) as i32,
            WindowWidth::Pixels(px) => px as i32,
        };
        let max_inner_w = (mon_w - 2 * border_width as i32).max(1);
        let w = desired_w.max(1).min(max_inner_w);
        let bw = border_width as i32;
        let x = mon_x + ((mon_w - w - 2 * bw) / 2).max(0);
        let y = mon_y + ((mon_h - total_h - 2 * bw) / 2).max(0);
        (x, y, w, border_width)
    } else {
        let bw = border_width as i32;
        let w = (mon_w - 2 * bw).max(1);
        let x = mon_x;
        let y = mon_y
            + if topbar {
                0
            } else {
                (mon_h - total_h - 2 * bw).max(0)
            };
        (x, y, w, border_width)
    }
}

pub fn compute_scroll_offset(
    scroll_offset: usize,
    curr: usize,
    visible_lines: usize,
    total_matches: usize,
) -> usize {
    if visible_lines == 0 || total_matches <= visible_lines {
        return 0;
    }
    let mut offset = scroll_offset.min(total_matches - visible_lines);
    if curr < offset {
        offset = curr;
    } else if curr >= offset + visible_lines {
        offset = curr + 1 - visible_lines;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_geometry_matches_rofi_20_percent() {
        let (x, y, w, bw) = compute_window_geometry(
            0,
            0,
            1920,
            1080,
            320,
            true,
            true,
            WindowWidth::Percent(20),
            3,
        );
        assert_eq!(w, 384);
        assert_eq!(bw, 3);
        assert_eq!(x, (1920 - 384 - 6) / 2);
        assert_eq!(y, (1080 - 320 - 6) / 2);
    }

    #[test]
    fn centered_geometry_respects_monitor_origin_and_pixels() {
        let (x, y, w, bw) = compute_window_geometry(
            1920,
            0,
            2560,
            1440,
            300,
            true,
            true,
            WindowWidth::Pixels(420),
            2,
        );
        assert_eq!(w, 420);
        assert_eq!(bw, 2);
        assert_eq!(x, 1920 + (2560 - 420 - 4) / 2);
        assert_eq!(y, (1440 - 300 - 4) / 2);
    }

    #[test]
    fn vertical_layout_accounts_for_padding_separator_and_spacing() {
        let (bh, input_h, list_y, total_h) = compute_vertical_layout(33, 4, 7, 2, 2);
        assert_eq!(bh, 37);
        assert_eq!(input_h, 43);
        assert_eq!(list_y, 47);
        assert_eq!(total_h, 47 + 7 * 37 + 6 * 2 + 2);
    }

    #[test]
    fn sliding_window_scrolls_one_line_at_a_time() {
        assert_eq!(compute_scroll_offset(0, 0, 7, 20), 0);
        assert_eq!(compute_scroll_offset(0, 6, 7, 20), 0);
        assert_eq!(compute_scroll_offset(0, 7, 7, 20), 1);
        assert_eq!(compute_scroll_offset(1, 8, 7, 20), 2);
        assert_eq!(compute_scroll_offset(2, 2, 7, 20), 2);
        assert_eq!(compute_scroll_offset(2, 1, 7, 20), 1);
        assert_eq!(compute_scroll_offset(10, 3, 7, 5), 0);
    }
}
