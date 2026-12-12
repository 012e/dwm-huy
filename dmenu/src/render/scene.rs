//! Renders a platform-independent [`MenuState`] onto a software [`Canvas`] using [`FontEngine`].

use unicode_segmentation::UnicodeSegmentation;

use crate::core::config::{DefaultWidth, Schemes::*};
use crate::core::item::{Direction, ItemKind, Partition};
use crate::core::layout::TextMeasurer;
use crate::core::menu::MenuState;
use crate::render::font::FontEngine;
use crate::render::Canvas;

/// Render the full menu frame into `canvas`.
///
/// When `draw_outer_border` is `true` (e.g. Windows borderless popup), `canvas` includes the
/// outer `state.border_width` frame on all 4 sides and menu content is offset by `border_width`.
/// When `false` (e.g. X11 where the X window border draws the frame), content starts at `(0, 0)`.
pub fn render_menu(
    state: &mut MenuState,
    fonts: &mut FontEngine,
    canvas: &mut Canvas,
    draw_outer_border: bool,
) {
    let bw = if draw_outer_border {
        state.border_width
    } else {
        0
    };
    let ox = bw as i32;
    let oy = bw as i32;
    let total_w = (state.w.max(1) as u32) + 2 * bw;
    let total_h = (state.h.max(1) as u32) + 2 * bw;
    canvas.resize(total_w, total_h);

    let matches = state.update_matches(fonts);

    let norm = state.config.scheme(SchemeNorm);
    let sel = state.config.scheme(SchemeSel);
    let out = state.config.scheme(SchemeOut);
    let border = state.config.scheme(SchemeBorder);

    // Clear inner background
    canvas.fill_rect(ox, oy, state.w.max(0) as u32, state.h.max(0) as u32, norm.bg);

    let vertical = state.is_vertical();
    let input_h = if vertical { state.input_h } else { state.bh };
    let lpad = state.hpad();

    // Prompt
    let mut x = 0i32;
    if !state.config.prompt.is_empty() {
        let prompt_scheme = if vertical { norm } else { sel };
        let (next_x, _) = fonts.draw_text(
            canvas,
            ox + x,
            oy,
            state.promptw.max(0) as u32,
            input_h,
            lpad,
            lpad,
            &state.config.prompt,
            prompt_scheme.fg,
            prompt_scheme.bg,
        );
        x = next_x - ox;
    }

    // Input/list separator in vertical mode
    if vertical && state.config.separator_height > 0 {
        canvas.fill_rect(
            ox,
            oy + input_h as i32,
            state.w.max(0) as u32,
            state.config.separator_height,
            border.fg,
        );
    }

    // Draw matched items
    if matches {
        match state.direction() {
            Direction::Vertical => {
                let visible_lines = state.config.lines as usize;
                let curr = state.items.curr;
                let scroll_offset = state.items.scroll_offset;
                let mut coord = state.list_y;
                let row_step = (state.bh + state.config.item_spacing) as i32;

                for (abs_idx, item) in state
                    .items
                    .cached_partitions
                    .iter()
                    .flat_map(|p| p.data.iter())
                    .enumerate()
                    .skip(scroll_offset)
                    .take(visible_lines)
                {
                    let scheme = if abs_idx == curr {
                        sel
                    } else if item.out {
                        out
                    } else {
                        norm
                    };
                    let (_, item_trunc) = fonts.draw_text(
                        canvas,
                        ox,
                        oy + coord,
                        state.w.max(0) as u32,
                        state.bh,
                        lpad,
                        lpad,
                        &item.text,
                        scheme.fg,
                        scheme.bg,
                    );
                    if item_trunc.is_none() {
                        if let ItemKind::FishCompletion {
                            description: Some(desc),
                            ..
                        } = &item.kind
                        {
                            let tok_w = fonts.measure_text(&item.text);
                            let gap_w = fonts.measure_text("  ");
                            let desc_x = ox + lpad as i32 + tok_w + gap_w;
                            let desc_w = (ox + state.w - desc_x).max(0) as u32;
                            if desc_w > lpad {
                                let desc_weight = if abs_idx == curr { 70 } else { 50 };
                                let desc_fg = scheme.fg.blend(scheme.bg, desc_weight);
                                fonts.draw_text_overlay(
                                    canvas,
                                    desc_x,
                                    oy + coord,
                                    desc_w,
                                    state.bh,
                                    0,
                                    lpad,
                                    desc,
                                    desc_fg,
                                );
                            }
                        }
                    }
                    coord += row_step;
                }
            }
            Direction::Horizontal => {
                let (partition_i, partition) =
                    Partition::decompose(&state.items.cached_partitions, state.items.curr);
                if partition < state.items.cached_partitions.len() {
                    let langle_w = fonts.measure_text("<") + state.lrpad;
                    let rangle_w = fonts.measure_text(">") + state.lrpad;
                    let leftover = state.items.cached_partitions[partition].leftover;

                    if state.config.render_flex {
                        let inputw_desired = fonts.measure_text(&state.input) + state.lrpad;
                        if inputw_desired > state.inputw {
                            let delta = inputw_desired - state.inputw - leftover;
                            if delta < 0 {
                                state.inputw = inputw_desired;
                            } else {
                                state.inputw = inputw_desired - delta;
                            }
                        }
                    }

                    let mut coord = if state.config.render_rightalign {
                        leftover
                    } else {
                        0
                    };
                    coord += state.promptw + state.inputw;

                    if partition > 0 {
                        let (next_x, _) = fonts.draw_text(
                            canvas,
                            ox + coord,
                            oy,
                            langle_w.max(0) as u32,
                            state.bh,
                            (state.lrpad / 2).max(0) as u32,
                            (state.lrpad / 2).max(0) as u32,
                            "<",
                            norm.fg,
                            norm.bg,
                        );
                        coord = next_x - ox;
                        if state.config.render_default_width == DefaultWidth::Max {
                            state.inputw += state.lrpad / 2;
                        }
                    } else if state.config.render_default_width == DefaultWidth::Items {
                        coord += langle_w;
                    }

                    let has_next = partition + 1 < state.items.cached_partitions.len();
                    let part_len = state.items.cached_partitions[partition].len();
                    for idx in 0..part_len {
                        let item = &state.items.cached_partitions[partition][idx];
                        let scheme = if idx == partition_i {
                            sel
                        } else if item.out {
                            out
                        } else {
                            norm
                        };
                        let max_w = if has_next {
                            (state.w - coord - rangle_w).max(0)
                        } else {
                            (state.w - coord).max(0)
                        };
                        let draw_w = item.width.min(max_w).max(0) as u32;
                        let (next_x, _) = fonts.draw_text(
                            canvas,
                            ox + coord,
                            oy,
                            draw_w,
                            state.bh,
                            lpad,
                            lpad,
                            &item.text,
                            scheme.fg,
                            scheme.bg,
                        );
                        coord = next_x - ox;
                    }
                    if has_next {
                        fonts.draw_text(
                            canvas,
                            ox + state.w - rangle_w,
                            oy,
                            rangle_w.max(0) as u32,
                            state.bh,
                            (state.lrpad / 2).max(0) as u32,
                            (state.lrpad / 2).max(0) as u32,
                            ">",
                            norm.fg,
                            norm.bg,
                        );
                    }
                }
            }
        }
    }

    // Draw input box
    let input_box_w = if vertical || state.items.cached_partitions.is_empty() || !matches {
        (state.w - x).max(0)
    } else if state.config.render_overrun {
        (fonts.measure_text(&state.input) + state.lrpad).min((state.w - x).max(0))
    } else {
        state.inputw.max(0)
    };
    let input_lpad = if vertical && !state.config.prompt.is_empty() {
        0
    } else {
        lpad
    };

    let (_, truncated) = fonts.draw_text(
        canvas,
        ox + x,
        oy,
        input_box_w.max(0) as u32,
        input_h,
        input_lpad,
        lpad,
        &state.input,
        norm.fg,
        norm.bg,
    );
    let truncated_limit = truncated.map(|u| u + input_lpad as i32);

    // Draw dimmed Fish-style ghost suggestion suffix after the typed input
    if !state.ghost_suffix.is_empty() && truncated.is_none() {
        let input_text_w = fonts.measure_text(&state.input);
        let ghost_x = ox + x + input_lpad as i32 + input_text_w;
        let ghost_w = (ox + x + input_box_w - ghost_x).max(0) as u32;
        if ghost_w > lpad {
            let ghost_fg = norm.fg.blend(norm.bg, 45);
            fonts.draw_text_overlay(
                canvas,
                ghost_x,
                oy,
                ghost_w,
                input_h,
                0,
                lpad,
                &state.ghost_suffix,
                ghost_fg,
            );
        }
    }

    // Draw text cursor
    let before_cursor: String = state.input.graphemes(true).take(state.cursor).collect();
    let curpos = fonts.measure_text(&before_cursor) + input_lpad as i32
        - if input_lpad > 0 { 1 } else { 0 };
    if curpos < truncated_limit.unwrap_or(input_box_w - lpad as i32) {
        let tallest = fonts.max_font_height();
        let cy = oy + (input_h.saturating_sub(tallest)) as i32 / 2 + 2;
        let ch = tallest.saturating_sub(4).max(1);
        canvas.fill_rect(ox + x + curpos.max(0), cy, 2, ch, norm.fg);
    }

    // Outer border (when renderer owns the border, e.g. Windows popup)
    if draw_outer_border && bw > 0 {
        canvas.draw_border_frame(bw, border.bg);
    }
}
