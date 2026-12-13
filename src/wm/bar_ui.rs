//! Status bar rendering, window geometry, and click hit-testing.

use crate::pure;
use crate::types::{ClickTarget, LayoutKind, MonId};
use crate::util;
use crate::x11::consts::*;
use crate::x11::{ColorSchemeId, CursorKind, X11Backend};

use super::WindowManager;

impl<B: X11Backend> WindowManager<B> {
    pub fn update_bar_pos(&mut self, mon_id: MonId) {
        let bh = self.state.bh;
        if let Some(m) = self.state.mons.get_mut(mon_id) {
            let (wy, wh, bar_y) = pure::compute_bar_pos(m.my, m.mh, bh, m.showbar, m.topbar);
            m.wy = wy;
            m.wh = wh;
            m.bar_y = bar_y;
        }
    }

    pub fn resize_bar_win(&mut self, mon_id: MonId) {
        let Some(m) = self.state.mons.get(mon_id) else {
            return;
        };
        let barwin = m.barwin;
        if barwin == NONE_WIN {
            return;
        }
        let wx = m.wx;
        let bar_y = m.bar_y;
        let w = m.ww - self.state.bar_systray_width(mon_id);
        let rw = w.max(1) as u32;
        self.x11
            .move_resize_window(barwin, wx, bar_y, rw, self.state.bh.max(1) as u32);
    }

    /// Hit-test an X coordinate `bx` on monitor `mon_id`'s bar window, returning
    /// `(ClickTarget, tag_mask_arg)` without cloning `Monitor` or `Config`.
    pub(super) fn bar_hit_test(&mut self, mon_id: MonId, bx: i32) -> (ClickTarget, u32) {
        let Some(m) = self.state.mons.get(mon_id) else {
            return (ClickTarget::RootWin, 0);
        };
        let (occ, _) = self.state.tag_occupancy(m);
        let cur_ts = m.cur_tagset();
        let lrpad = self.state.lrpad;
        let mut x = 0i32;
        let mut hit_idx = None;
        for (i, tag_name) in self.state.cfg.tags.iter().enumerate() {
            let bit = 1u32 << (i as u32);
            if (occ & bit) != 0 || (cur_ts & bit) != 0 {
                x += self.x11.drw_text_width(tag_name) as i32 + lrpad;
                if bx < x {
                    hit_idx = Some(i);
                    break;
                }
            }
        }
        let lt_w = self.x11.drw_text_width(&m.ltsymbol) as i32 + lrpad;
        let stw = self.state.bar_systray_width(mon_id);
        let st_w = self.x11.drw_text_width(&self.state.stext) as i32 + lrpad;
        if let Some(i) = hit_idx {
            (ClickTarget::TagBar, 1u32 << (i as u32))
        } else if bx < x + lt_w {
            (ClickTarget::LtSymbol, 0)
        } else if bx > m.ww - stw - st_w + lrpad - 2 {
            (ClickTarget::StatusText, 0)
        } else {
            (ClickTarget::WinTitle, 0)
        }
    }

    pub fn draw_bar(&mut self, mon_id: MonId) {
        if !self.state.mons.get(mon_id).is_some_and(|m| m.showbar) {
            return;
        }
        // Update monocle label before borrowing `self.state` immutably for rendering.
        if let Some(m) = self.state.mons.get(mon_id)
            && m.cur_layout() == LayoutKind::Monocle
        {
            let tiled = self.state.next_tiled(m);
            let top_tiled = m.stack.iter().copied().find(|sw| tiled.contains(sw));
            let label = pure::compute_monocle_label(&tiled, top_tiled);
            self.state.mons[mon_id].ltsymbol = label;
        }

        self.resize_bar_win(mon_id);

        let st = &self.state;
        let m = &st.mons[mon_id];
        let stw = st.bar_systray_width(mon_id);
        let lrpad = st.lrpad;
        let bh = st.bh;

        let mut tw = 0;
        if mon_id == st.selmon {
            self.x11.drw_set_scheme(ColorSchemeId::Norm);
            let st_w = self.x11.drw_text_width(&st.stext) as i32 + lrpad;
            tw = st_w - lrpad / 2 + 2;
            self.x11.drw_text(
                m.ww - tw - stw,
                0,
                tw.max(0) as u32,
                bh.max(0) as u32,
                (lrpad / 2 - 2).max(0) as u32,
                &st.stext,
                false,
            );
        }

        let (occ, urg) = st.tag_occupancy(m);
        let sel_win = st.mons.get(st.selmon).and_then(|sm| sm.sel);
        let cur_ts = m.cur_tagset();
        let mut x = 0i32;

        for (i, tag_name) in st.cfg.tags.iter().enumerate() {
            let bit = 1u32 << (i as u32);
            if (occ & bit) == 0 && (cur_ts & bit) == 0 {
                continue;
            }
            let w = self.x11.drw_text_width(tag_name) as i32 + lrpad;
            let is_sel_tag = (cur_ts & bit) != 0;
            self.x11.drw_set_scheme(if is_sel_tag {
                ColorSchemeId::Sel
            } else {
                ColorSchemeId::Norm
            });
            let is_urg = (urg & bit) != 0;
            self.x11.drw_text(
                x,
                0,
                w.max(0) as u32,
                bh.max(0) as u32,
                (lrpad / 2).max(0) as u32,
                tag_name,
                is_urg,
            );
            let mut indn = 0i32;
            for &cw in &m.clients {
                if let Some(c) = st.clients.get(&cw)
                    && (c.tags & bit) != 0
                {
                    let ind_w = if sel_win == Some(c.win) { 6 } else { 1 };
                    self.x11.drw_rect(x, 1 + indn * 2, ind_w, 1, true, is_urg);
                    indn += 1;
                }
            }
            x += w;
        }

        let lt_w = self.x11.drw_text_width(&m.ltsymbol) as i32 + lrpad;
        self.x11.drw_set_scheme(ColorSchemeId::Norm);
        x = self.x11.drw_text(
            x,
            0,
            lt_w.max(0) as u32,
            bh.max(0) as u32,
            (lrpad / 2).max(0) as u32,
            &m.ltsymbol,
            false,
        );

        let rem_w = m.ww - tw - stw - x;
        if rem_w > bh {
            let font_h = self.x11.primary_font_height().max(1);
            let boxs = font_h / 9;
            let boxw = font_h / 6 + 2;
            if let Some(sel_c) = m.sel.and_then(|w| st.clients.get(&w)) {
                self.x11.drw_set_scheme(if mon_id == st.selmon {
                    ColorSchemeId::Sel
                } else {
                    ColorSchemeId::Norm
                });
                self.x11.drw_text(
                    x,
                    0,
                    rem_w.max(0) as u32,
                    bh.max(0) as u32,
                    (lrpad / 2).max(0) as u32,
                    &sel_c.name,
                    false,
                );
                if sel_c.isfloating {
                    self.x11
                        .drw_rect(x + boxs, boxs, boxw, boxw, sel_c.isfixed, false);
                }
                if sel_c.issticky {
                    let sy = if sel_c.isfloating {
                        boxs * 2 + boxw
                    } else {
                        boxs
                    };
                    let (bbx, bby) = st.cfg.sticky_icon_bb;
                    let sh = if bbx != 0 { boxw * bby / bbx } else { boxw };
                    let filled = (sel_c.tags & cur_ts) != 0;
                    self.x11.drw_polygon(
                        x + boxs,
                        sy,
                        bbx,
                        bby,
                        boxw,
                        sh,
                        &st.cfg.sticky_icon,
                        NONCONVEX,
                        filled,
                    );
                }
            } else {
                self.x11.drw_set_scheme(ColorSchemeId::Norm);
                self.x11.drw_rect(x, 0, rem_w, bh, true, true);
            }
        }

        if m.ww > stw && m.barwin != NONE_WIN {
            self.x11.drw_map(m.barwin, 0, 0, m.ww - stw, bh);
        }
    }

    pub fn draw_bars(&mut self) {
        for mid in 0..self.state.mons.len() {
            self.draw_bar(mid);
        }
    }

    pub fn update_status(&mut self) {
        let root = self.x11.root();
        self.state.stext = self
            .x11
            .get_text_prop(root, XA_WM_NAME)
            .unwrap_or_else(|| format!("dwm-{}", util::VERSION));
        self.draw_bar(self.state.selmon);
        self.update_systray();
    }

    pub fn update_bars(&mut self) {
        let st_mon = self.systray_to_mon(None);
        let bh = self.state.bh.max(1) as u32;
        for mid in 0..self.state.mons.len() {
            let (barwin, wx, bar_y, ww) = {
                let m = &self.state.mons[mid];
                (m.barwin, m.wx, m.bar_y, m.ww)
            };
            if barwin != NONE_WIN {
                continue;
            }
            let w = ww - self.state.bar_systray_width(mid);
            let rw = w.max(1) as u32;
            let bw = self.x11.create_bar_window(wx, bar_y, rw, bh);
            self.x11.define_cursor(bw, CursorKind::Normal);
            if self.state.cfg.show_systray
                && st_mon == Some(mid)
                && let Some(tw) = self.state.systray_win
            {
                self.x11.map_raised(tw);
            }
            self.x11.map_raised(bw);
            self.x11.set_class_hint(bw, "dwm", "dwm");
            self.state.mons[mid].barwin = bw;
        }
    }
}
