//! Pure, side-effect-free window manager layout, geometry, rule, and state algorithms.

use crate::types::{Client, FloatGeom, LayoutKind, Monitor, Pertag, Rule, SystrayIcon};
use crate::util::float_to_nonneg_int;
use crate::x11::consts::*;
use crate::x11::{RawRect, Window, WmNormalHints};

/// Strip LockMask, NumLock, and non-modifier bits from an X11 modifier mask.
#[inline]
pub const fn clean_mask(numlockmask: u32, mask: u32) -> u32 {
    const VALID_MODS: u32 =
        SHIFT_MASK | CONTROL_MASK | MOD1_MASK | MOD2_MASK | MOD3_MASK | MOD4_MASK | MOD5_MASK;
    mask & !(numlockmask | LOCK_MASK) & VALID_MODS
}

/// Area of intersection between rectangle `(x, y, w, h)` and monitor `(mx, my, mw, mh)`.
/// Always non-negative (uses `i64` internally to prevent overflow).
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn intersect(x: i32, y: i32, w: i32, h: i32, mx: i32, my: i32, mw: i32, mh: i32) -> i64 {
    let x = x as i64;
    let y = y as i64;
    let w = w as i64;
    let h = h as i64;
    let mx = mx as i64;
    let my = my as i64;
    let mw = mw as i64;
    let mh = mh as i64;
    let dx = ((x + w).min(mx + mw) - x.max(mx)).max(0);
    let dy = ((y + h).min(my + mh) - y.max(my)).max(0);
    dx * dy
}

/// Outer client width including both left and right borders.
#[inline]
pub const fn client_width(w: i32, bw: i32) -> i32 {
    w.saturating_add(bw.saturating_mul(2))
}

/// Outer client height including both top and bottom borders.
#[inline]
pub const fn client_height(h: i32, bw: i32) -> i32 {
    h.saturating_add(bw.saturating_mul(2))
}

/// Whether a client with `client_tags` and `is_sticky` is visible on a monitor with `mon_tagset`.
#[inline]
pub const fn is_visible(client_tags: u32, mon_tagset: u32, is_sticky: bool) -> bool {
    (client_tags & mon_tagset) != 0 || is_sticky
}

/// Deduplicate Xinerama screen rectangles while preserving order.
pub fn unique_rects(rects: &[RawRect]) -> Vec<RawRect> {
    let mut out = Vec::with_capacity(rects.len());
    for &r in rects {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// Compute the X11 modifier mask bit corresponding to `Num_Lock`.
pub fn compute_numlock_mask(nl_keycode: u8, max_key_per_mod: usize, modmap: &[u8]) -> u32 {
    if nl_keycode == 0 || max_key_per_mod == 0 {
        return 0;
    }
    let mut mask = 0u32;
    for i in 0..8usize {
        for j in 0..max_key_per_mod {
            if modmap.get(i * max_key_per_mod + j).copied() == Some(nl_keycode) {
                mask = 1u32 << (i as u32);
            }
        }
    }
    mask
}

/// Apply ICCCM `WM_NORMAL_HINTS` fields onto a [`SystrayIcon`].
pub fn apply_normal_hints_to_systray_icon(ic: &mut SystrayIcon, sh: &WmNormalHints) {
    ic.basew = if (sh.flags & P_BASE_SIZE) != 0 {
        sh.basew
    } else if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minw
    } else {
        0
    }
    .max(0);

    ic.baseh = if (sh.flags & P_BASE_SIZE) != 0 {
        sh.baseh
    } else if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minh
    } else {
        0
    }
    .max(0);

    ic.incw = if (sh.flags & P_RESIZE_INC) != 0 {
        sh.incw
    } else {
        0
    };
    ic.inch = if (sh.flags & P_RESIZE_INC) != 0 {
        sh.inch
    } else {
        0
    };
    ic.maxw = if (sh.flags & P_MAX_SIZE) != 0 {
        sh.maxw
    } else {
        0
    };
    ic.maxh = if (sh.flags & P_MAX_SIZE) != 0 {
        sh.maxh
    } else {
        0
    };

    ic.minw = if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minw
    } else if (sh.flags & P_BASE_SIZE) != 0 {
        sh.basew
    } else {
        0
    }
    .max(0);

    ic.minh = if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minh
    } else if (sh.flags & P_BASE_SIZE) != 0 {
        sh.baseh
    } else {
        0
    }
    .max(0);

    if (sh.flags & P_ASPECT) != 0 {
        ic.mina = if sh.min_aspect_x > 0 && sh.min_aspect_y > 0 {
            sh.min_aspect_y as f64 / sh.min_aspect_x as f64
        } else {
            0.0
        };
        ic.maxa = if sh.max_aspect_x > 0 && sh.max_aspect_y > 0 {
            sh.max_aspect_x as f64 / sh.max_aspect_y as f64
        } else {
            0.0
        };
    } else {
        ic.mina = 0.0;
        ic.maxa = 0.0;
    }
}

/// Apply ICCCM `WM_NORMAL_HINTS` fields onto a [`Client`].
pub fn apply_normal_hints(c: &mut Client, sh: &WmNormalHints) {
    c.basew = if (sh.flags & P_BASE_SIZE) != 0 {
        sh.basew
    } else if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minw
    } else {
        0
    }
    .max(0);

    c.baseh = if (sh.flags & P_BASE_SIZE) != 0 {
        sh.baseh
    } else if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minh
    } else {
        0
    }
    .max(0);

    c.incw = if (sh.flags & P_RESIZE_INC) != 0 {
        sh.incw
    } else {
        0
    };
    c.inch = if (sh.flags & P_RESIZE_INC) != 0 {
        sh.inch
    } else {
        0
    };
    c.maxw = if (sh.flags & P_MAX_SIZE) != 0 {
        sh.maxw
    } else {
        0
    };
    c.maxh = if (sh.flags & P_MAX_SIZE) != 0 {
        sh.maxh
    } else {
        0
    };

    c.minw = if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minw
    } else if (sh.flags & P_BASE_SIZE) != 0 {
        sh.basew
    } else {
        0
    }
    .max(0);

    c.minh = if (sh.flags & P_MIN_SIZE) != 0 {
        sh.minh
    } else if (sh.flags & P_BASE_SIZE) != 0 {
        sh.baseh
    } else {
        0
    }
    .max(0);

    if (sh.flags & P_ASPECT) != 0 {
        c.mina = if sh.min_aspect_x > 0 && sh.min_aspect_y > 0 {
            sh.min_aspect_y as f64 / sh.min_aspect_x as f64
        } else {
            0.0
        };
        c.maxa = if sh.max_aspect_x > 0 && sh.max_aspect_y > 0 {
            sh.max_aspect_x as f64 / sh.max_aspect_y as f64
        } else {
            0.0
        };
    } else {
        c.mina = 0.0;
        c.maxa = 0.0;
    }

    c.isfixed = c.maxw > 0 && c.maxh > 0 && c.maxw == c.minw && c.maxh == c.minh;
    c.hintsvalid = true;
}

/// Apply size hints and viewport clamping to proposed geometry `(x, y, w, h)`.
///
/// Returns `(changed, x, y, w, h)` with `w >= 1` and `h >= 1` always guaranteed.
#[allow(clippy::too_many_arguments)]
pub fn apply_size_hints_pure(
    c: &Client,
    mon: &Monitor,
    sw: i32,
    sh: i32,
    bh: i32,
    resizehints: bool,
    layout_has_arrange: bool,
    mut x: i32,
    mut y: i32,
    w_in: i32,
    h_in: i32,
    interact: bool,
) -> (bool, i32, i32, i32, i32) {
    let mut w = w_in.max(1);
    let mut h = h_in.max(1);
    let bw = c.effective_border_width();
    let cw = client_width(c.w, bw);
    let ch = client_height(c.h, bw);

    if interact {
        if x > sw {
            x = sw - cw;
        }
        if y > sh {
            y = sh - ch;
        }
        if x + w + 2 * bw < 0 {
            x = 0;
        }
        if y + h + 2 * bw < 0 {
            y = 0;
        }
    } else {
        if x >= mon.wx + mon.ww {
            x = mon.wx + mon.ww - cw;
        }
        if y >= mon.wy + mon.wh {
            y = mon.wy + mon.wh - ch;
        }
        if x + w + 2 * bw <= mon.wx {
            x = mon.wx;
        }
        if y + h + 2 * bw <= mon.wy {
            y = mon.wy;
        }
    }

    if h < bh {
        h = bh;
    }
    if w < bh {
        w = bh;
    }

    if resizehints || c.isfloating || !layout_has_arrange {
        let baseismin = c.basew == c.minw && c.baseh == c.minh;
        if !baseismin {
            w -= c.basew;
            h -= c.baseh;
        }
        if c.mina > 0.0 && c.maxa > 0.0 {
            let wf = w as f64;
            let hf = h as f64;
            if hf > 0.0 && c.maxa < wf / hf {
                w = float_to_nonneg_int(hf * c.maxa + 0.5);
            } else if wf > 0.0 && c.mina < hf / wf {
                h = float_to_nonneg_int(wf * c.mina + 0.5);
            }
        }
        if baseismin {
            w -= c.basew;
            h -= c.baseh;
        }
        if c.incw > 0 {
            // Rust `%` is truncated remainder toward zero, matching C `%` / Lean `Int.tmod`.
            w -= w % c.incw;
        }
        if c.inch > 0 {
            h -= h % c.inch;
        }
        w = (w + c.basew).max(c.minw);
        h = (h + c.baseh).max(c.minh);
        if c.maxw > 0 {
            w = w.min(c.maxw);
        }
        if c.maxh > 0 {
            h = h.min(c.maxh);
        }
    }

    let w = w.max(1);
    let h = h.max(1);
    let changed = x != c.x || y != c.y || w != c.w || h != c.h;
    (changed, x, y, w, h)
}

/// Compute tiled master-stack geometries for `bws.len()` tiled windows.
pub fn compute_tile_geoms(
    wx: i32,
    wy: i32,
    ww: i32,
    wh: i32,
    nmaster: i32,
    mfact: f64,
    bws: &[i32],
) -> Vec<(i32, i32, i32, i32)> {
    let n = bws.len() as i32;
    if n == 0 {
        return Vec::new();
    }
    let mw = if n > nmaster {
        if nmaster > 0 {
            float_to_nonneg_int(ww as f64 * mfact)
        } else {
            0
        }
    } else {
        ww
    };

    let mut my = 0i32;
    let mut ty = 0i32;
    let mut out = Vec::with_capacity(bws.len());

    for (idx, &bw) in bws.iter().enumerate() {
        let i = idx as i32;
        if i < nmaster {
            let denom = (n.min(nmaster) - i).max(1);
            let h = (wh - my) / denom;
            let rw = mw - 2 * bw;
            let rh = h - 2 * bw;
            out.push((wx, wy + my, rw, rh));
            if my + rh + 2 * bw < wh {
                my += rh + 2 * bw;
            }
        } else {
            let denom = (n - i).max(1);
            let h = (wh - ty) / denom;
            let rw = ww - mw - 2 * bw;
            let rh = h - 2 * bw;
            out.push((wx + mw, wy + ty, rw, rh));
            if ty + rh + 2 * bw < wh {
                ty += rh + 2 * bw;
            }
        }
    }

    out
}

/// Apply the `noborder` patch rule: strip borders on single tiled or monocle non-fullscreen/non-floating windows.
#[inline]
pub const fn compute_no_border(
    is_single_tiled: bool,
    layout_kind: LayoutKind,
    is_fullscreen: bool,
    is_floating: bool,
    w: i32,
    h: i32,
    bw: i32,
) -> (i32, i32, i32) {
    if (is_single_tiled || matches!(layout_kind, LayoutKind::Monocle))
        && !is_fullscreen
        && !is_floating
        && !matches!(layout_kind, LayoutKind::Floating)
    {
        (w + bw * 2, h + bw * 2, 0)
    } else {
        (w, h, bw)
    }
}

/// Compute monocle layout bar label (`"[M] [s/a]"`).
pub fn compute_monocle_label(tiled_wins: &[Window], top_stack: Option<Window>) -> String {
    let mut a = 0usize;
    let mut s = 0usize;
    for &w in tiled_wins {
        if top_stack == Some(w) {
            s = a + 1;
        }
        a += 1;
    }
    if s == 0 && a > 0 {
        s = 1;
    }
    format!("[M] [{s}/{a}]")
}

/// Scale polygon vertices from bounding box `(ow, oh)` into `(sw, sh)` offset by `(x, y)`.
#[allow(clippy::too_many_arguments)]
pub fn scale_polygon(
    x: i32,
    y: i32,
    ow: i32,
    oh: i32,
    sw: i32,
    sh: i32,
    filled: bool,
    pts: &[(i32, i32)],
) -> Vec<(i32, i32)> {
    let sw_eff = if filled { sw } else { sw - 1 };
    let sh_eff = if filled { sh } else { sh - 1 };
    let ow_eff = if ow == 0 { 1 } else { ow };
    let oh_eff = if oh == 0 { 1 } else { oh };
    pts.iter()
        .map(|&(px, py)| (px * sw_eff / ow_eff + x, py * sh_eff / oh_eff + y))
        .collect()
}

/// Aggregated result of evaluating client matching rules.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleMatchResult {
    pub tags: u32,
    pub has_rule_tags: bool,
    pub is_floating: bool,
    pub float_geom: FloatGeom,
    pub float_border_px: Option<i32>,
    pub target_mon_num: Option<i32>,
}

/// Evaluate all `rules` against `(cls, inst, title)` and compute the resulting client properties.
pub fn apply_rules_pure(
    rules: &[Rule],
    cls: &str,
    inst: &str,
    title: &str,
    mon_tagset: u32,
    tag_mask: u32,
    sp_tag_mask: u32,
) -> RuleMatchResult {
    let mut is_floating = false;
    let mut tags = 0u32;
    let mut float_geom = FloatGeom::None;
    let mut float_border_px = None;
    let mut target_mon_num = None;

    for r in rules {
        let m_title = r.title.as_deref().is_none_or(|t| title.contains(t));
        let m_cls = r.cls.as_deref().is_none_or(|c| cls.contains(c));
        let m_inst = r.instance_name.as_deref().is_none_or(|i| inst.contains(i));
        if m_title && m_cls && m_inst {
            is_floating = r.is_floating;
            tags |= r.tags;
            if r.float_border_px >= 0 {
                float_border_px = Some(r.float_border_px);
            }
            if r.is_floating && r.float_geom != FloatGeom::None {
                float_geom = r.float_geom;
            }
            if r.monitor >= 0 {
                target_mon_num = Some(r.monitor);
            }
        }
    }

    let has_rule_tags = (tags & tag_mask) != 0;
    let final_tags = if has_rule_tags {
        tags & tag_mask
    } else {
        mon_tagset & !sp_tag_mask
    };

    RuleMatchResult {
        tags: final_tags,
        has_rule_tags,
        is_floating,
        float_geom,
        float_border_px,
        target_mon_num,
    }
}

/// Select the next or previous visible client in the focus stack with wrap-around.
pub fn select_focus_stack(visible_clients: &[Window], sel: Window, delta: i32) -> Option<Window> {
    if visible_clients.is_empty() {
        return None;
    }
    if delta > 0 {
        if let Some(pos) = visible_clients.iter().position(|&w| w == sel) {
            visible_clients
                .get(pos + 1)
                .copied()
                .or_else(|| visible_clients.first().copied())
        } else {
            visible_clients.first().copied()
        }
    } else if let Some(pos) = visible_clients.iter().position(|&w| w == sel) {
        if pos > 0 {
            Some(visible_clients[pos - 1])
        } else {
            visible_clients.last().copied()
        }
    } else {
        visible_clients.last().copied()
    }
}

/// Cycle monitor index forward (`dir > 0`) or backward (`dir <= 0`) with wrap-around.
#[inline]
pub const fn dir_to_mon_idx(count: usize, cur_idx: usize, dir: i32) -> usize {
    if count == 0 {
        0
    } else if dir > 0 {
        if cur_idx + 1 < count { cur_idx + 1 } else { 0 }
    } else if cur_idx == 0 || cur_idx >= count {
        count - 1
    } else {
        cur_idx - 1
    }
}

/// Return index of the monitor with greatest intersection area with `(x, y, w, h)`, or `fallback`.
pub fn rect_to_mon_idx(
    mons: &[(i32, i32, i32, i32)],
    fallback: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> usize {
    let mut best = fallback;
    let mut max_area = 0i64;
    for (idx, &(mx, my, mw, mh)) in mons.iter().enumerate() {
        let a = intersect(x, y, w, h, mx, my, mw, mh);
        if a > max_area {
            max_area = a;
            best = idx;
        }
    }
    best
}

/// Resolve which monitor owns the systray given pinning configuration.
#[inline]
pub const fn systray_to_mon_idx(
    count: usize,
    sel_idx: usize,
    pinning: usize,
    fail_first: bool,
) -> usize {
    if count == 0 {
        0
    } else if pinning == 0 {
        sel_idx
    } else if fail_first && count < pinning {
        0
    } else if pinning <= count {
        pinning - 1
    } else {
        count - 1
    }
}

/// Compute total pixel width of the systray container window.
pub fn compute_systray_width(icon_widths: &[i32], spacing: i32, show_systray: bool) -> i32 {
    if !show_systray {
        return 1;
    }
    let w: i32 = icon_widths.iter().map(|&iw| iw + spacing).sum();
    if w != 0 { w + spacing } else { 1 }
}

fn first_set_bit(mask: u32, n: usize) -> usize {
    for i in 0..n.min(32) {
        if (mask & (1u32 << (i as u32))) != 0 {
            return i;
        }
    }
    n
}

/// Update [`Pertag`] indices on a `view` action.
pub fn pertag_on_view(
    p: &Pertag,
    raw_arg: u32,
    masked_tagset: u32,
    num_regular_tags: usize,
) -> Pertag {
    let mut out = p.clone();
    if masked_tagset != 0 {
        out.prev_tag = p.cur_tag;
        out.cur_tag = if raw_arg == u32::MAX {
            0
        } else {
            let i = first_set_bit(raw_arg, num_regular_tags);
            if i < num_regular_tags { i + 1 } else { 0 }
        };
    } else {
        out.cur_tag = p.prev_tag;
        out.prev_tag = p.cur_tag;
    }
    out
}

/// Update [`Pertag`] indices on a `toggle_view` action.
pub fn pertag_on_toggle_view(p: &Pertag, new_tagset: u32, num_regular_tags: usize) -> Pertag {
    let all_regular_mask = if num_regular_tags == 0 {
        0
    } else if num_regular_tags < 32 {
        (1u32 << (num_regular_tags as u32)) - 1
    } else {
        u32::MAX
    };

    let mut out = p.clone();
    if new_tagset == u32::MAX
        || (num_regular_tags > 0 && (new_tagset & all_regular_mask) == all_regular_mask)
    {
        out.prev_tag = p.cur_tag;
        out.cur_tag = 0;
    } else if p.cur_tag == 0 || (new_tagset & (1u32 << ((p.cur_tag - 1) as u32))) == 0 {
        let i = first_set_bit(new_tagset, num_regular_tags);
        out.prev_tag = p.cur_tag;
        out.cur_tag = if i < num_regular_tags { i + 1 } else { 0 };
    }
    out
}

/// Whether a pointer motion event at `cur_time` should be throttled against `last_time`.
/// Handles 32-bit X11 server timestamp wraparound cleanly.
#[inline]
pub const fn should_throttle_motion(last_time: u64, cur_time: u64, refreshrate: u64) -> bool {
    last_time != 0
        && refreshrate > 0
        && ((cur_time as u32).wrapping_sub(last_time as u32) as u64) <= (1000 / refreshrate)
}

/// Compute `(wy, wh, bar_y)` for a monitor given its screen bounds and bar visibility/position.
#[inline]
pub fn compute_bar_pos(my: i32, mh: i32, bh: i32, showbar: bool, topbar: bool) -> (i32, i32, i32) {
    if showbar {
        let wh = (mh - bh).max(1);
        let bar_y = if topbar { my } else { my + wh };
        let wy = if topbar { my + bh } else { my };
        (wy, wh, bar_y)
    } else {
        (my, mh, -bh)
    }
}

/// Compute scaled `(w, h)` for a systray icon clamped to bar height `bh`.
pub fn compute_systray_icon_geom(ic: &SystrayIcon, bh: i32, w: i32, h: i32) -> (i32, i32) {
    let nw = if w == h {
        bh
    } else if h == bh {
        w
    } else if h != 0 {
        float_to_nonneg_int(bh as f64 * (w as f64 / h as f64))
    } else {
        bh
    };
    let mut hw = nw.max(bh).max(1);
    let mut hh = bh.max(1);

    let baseismin = ic.basew == ic.minw && ic.baseh == ic.minh;
    if !baseismin {
        hw -= ic.basew;
        hh -= ic.baseh;
    }
    if ic.mina > 0.0 && ic.maxa > 0.0 {
        let wf = hw as f64;
        let hf = hh as f64;
        if hf > 0.0 && ic.maxa < wf / hf {
            hw = float_to_nonneg_int(hf * ic.maxa + 0.5);
        } else if wf > 0.0 && ic.mina < hf / wf {
            hh = float_to_nonneg_int(wf * ic.mina + 0.5);
        }
    }
    if baseismin {
        hw -= ic.basew;
        hh -= ic.baseh;
    }
    if ic.incw > 0 {
        hw -= hw % ic.incw;
    }
    if ic.inch > 0 {
        hh -= hh % ic.inch;
    }
    hw = (hw + ic.basew).max(ic.minw);
    hh = (hh + ic.baseh).max(ic.minh);
    if ic.maxw > 0 {
        hw = hw.min(ic.maxw);
    }
    if ic.maxh > 0 {
        hh = hh.min(ic.maxh);
    }

    if hh > bh {
        hw = if hw == hh {
            bh
        } else if hh != 0 {
            float_to_nonneg_int(bh as f64 * (hw as f64 / hh as f64))
        } else {
            bh
        };
        hh = bh;
    }
    (hw.max(1), hh.max(1))
}
