//! Layout arrangement (tiling, monocle), stacking, show/hide, and monitor geometry updates.

use crate::pure;
use crate::types::{LayoutKind, MonId};
use crate::x11::consts::*;
use crate::x11::{Window, X11Backend};

use super::{WindowManager, WmState, create_mon};

impl<B: X11Backend> WindowManager<B> {
    pub fn restack(&mut self, mon_id: MonId) {
        self.draw_bar(mon_id);
        let Some(m) = self.state.mons.get(mon_id) else {
            return;
        };
        let Some(sel_win) = m.sel else {
            return;
        };
        let Some(sel_c) = self.state.clients.get(&sel_win) else {
            return;
        };
        if sel_c.isfloating || !m.cur_layout().has_arrange() {
            self.x11.raise_window(sel_win);
        }
        if m.cur_layout().has_arrange() && m.barwin != NONE_WIN {
            let mut sibling = m.barwin;
            for &sw in &m.stack {
                if let Some(c) = self.state.clients.get(&sw)
                    && !c.isfloating
                    && WmState::is_client_visible(c, m)
                {
                    self.x11.configure_window(
                        sw,
                        CW_SIBLING | CW_STACK_MODE,
                        0,
                        0,
                        0,
                        0,
                        0,
                        sibling,
                        BELOW,
                    );
                    sibling = sw;
                }
            }
        }
        self.x11.sync(false);
        self.x11.drain_enter_notify();
    }

    /// Iteratively show visible windows (top-down) and hide invisible windows (bottom-up)
    /// in `mon_id`'s stack, preserving the exact ordering of `dwm.c:showhide` without recursion.
    fn show_hide_mon(&mut self, mon_id: MonId) {
        let Some(m) = self.state.mons.get(mon_id) else {
            return;
        };
        let cur_ts = m.cur_tagset();
        let wx = m.wx;
        let wy = m.wy;
        let ww = m.ww;
        let wh = m.wh;
        let lt_has_arrange = m.cur_layout().has_arrange();
        let sp_mask = self.state.cfg.sp_tag_mask();

        let mut visible_to_resize: Vec<(Window, i32, i32, i32, i32)> = Vec::new();
        let mut hidden: Vec<(Window, i32, i32)> = Vec::new();

        for &w in &self.state.mons[mon_id].stack {
            let Some(c) = self.state.clients.get_mut(&w) else {
                continue;
            };
            if pure::is_visible(c.tags, cur_ts, c.issticky) {
                let bw = c.effective_border_width();
                if (c.tags & sp_mask) != 0 && c.isfloating {
                    c.x = wx + (ww / 2 - pure::client_width(c.w, bw) / 2);
                    c.y = wy + (wh / 2 - pure::client_height(c.h, bw) / 2);
                }
                let (cx, cy, cw, ch) = (c.x, c.y, c.w, c.h);
                let needs_resize = (!lt_has_arrange || c.isfloating) && !c.isfullscreen;
                self.x11.move_window(w, cx, cy);
                if needs_resize {
                    visible_to_resize.push((w, cx, cy, cw, ch));
                }
            } else {
                let bw = c.effective_border_width();
                let off_x = pure::client_width(c.w, bw).saturating_mul(-2);
                hidden.push((w, off_x, c.y));
            }
        }

        for (w, cx, cy, cw, ch) in visible_to_resize {
            self.resize(w, cx, cy, cw, ch, false);
        }

        for (w, off_x, cy) in hidden.into_iter().rev() {
            self.x11.move_window(w, off_x, cy);
        }
    }

    /// Arrange tiled windows on `mon_id` using [`pure::compute_tile_geoms`].
    pub fn tile_mon(&mut self, mon_id: MonId) {
        let Some(m) = self.state.mons.get(mon_id) else {
            return;
        };
        let tiled = self.state.next_tiled(m);
        if tiled.is_empty() {
            return;
        }
        let bws: Vec<i32> = tiled
            .iter()
            .filter_map(|w| self.state.clients.get(w).map(|c| c.bw))
            .collect();
        let geoms = pure::compute_tile_geoms(m.wx, m.wy, m.ww, m.wh, m.nmaster, m.mfact, &bws);
        for (&w, (gx, gy, gw, gh)) in tiled.iter().zip(geoms) {
            self.resize(w, gx, gy, gw, gh, false);
        }
    }

    pub fn monocle_mon(&mut self, mon_id: MonId) {
        let Some(m) = self.state.mons.get(mon_id) else {
            return;
        };
        let (wx, wy, ww, wh) = (m.wx, m.wy, m.ww, m.wh);
        let mut first_tiled: Option<(Window, i32, usize)> = None;
        for (idx, &w) in m.stack.iter().enumerate() {
            if let Some(c) = self.state.clients.get(&w)
                && WmState::is_client_visible(c, m)
                && !c.isfloating
            {
                first_tiled = Some((w, c.bw, idx));
                break;
            }
        }
        if let Some((w, c_bw, idx)) = first_tiled {
            self.x11.move_window(w, wx, wy);
            for &other in &self.state.mons[mon_id].stack[idx + 1..] {
                if let Some(c) = self.state.clients.get(&other)
                    && !c.isfloating
                    && WmState::is_client_visible(c, &self.state.mons[mon_id])
                {
                    let off_x = pure::client_width(c.w, c.bw).saturating_mul(-2);
                    self.x11.move_window(other, off_x, c.y);
                }
            }
            self.resize(w, wx, wy, ww - 2 * c_bw, wh - 2 * c_bw, false);
        }
    }

    pub fn arrange_mon(&mut self, mon_id: MonId) {
        let Some(m) = self.state.mons.get_mut(mon_id) else {
            return;
        };
        let lt = m.cur_layout();
        m.ltsymbol = lt.symbol().to_string();
        match lt {
            LayoutKind::Tile => self.tile_mon(mon_id),
            LayoutKind::Monocle => self.monocle_mon(mon_id),
            LayoutKind::Floating => {}
        }
    }

    pub fn arrange(&mut self, mon_id: Option<MonId>) {
        match mon_id {
            Some(mid) => {
                self.show_hide_mon(mid);
                self.arrange_mon(mid);
                self.restack(mid);
            }
            None => {
                for mid in 0..self.state.mons.len() {
                    self.show_hide_mon(mid);
                }
                for mid in 0..self.state.mons.len() {
                    self.arrange_mon(mid);
                }
            }
        }
    }

    /// Reassign clients and systray icons from monitors `keep..` back to monitor `0`,
    /// destroy their bar windows, and truncate `self.state.mons` to `keep`.
    fn teardown_monitors_from(&mut self, keep: usize) {
        let old_len = self.state.mons.len();
        for i in keep..old_len {
            let clients: Vec<Window> = self.state.mons[i].clients.clone();
            let barwin = self.state.mons[i].barwin;
            for cw in clients {
                self.detach_stack(cw, i);
                if let Some(c) = self.state.clients.get_mut(&cw) {
                    c.mon = 0;
                }
                self.attach(cw, 0);
                self.attach_stack(cw, 0);
            }
            if barwin != NONE_WIN {
                self.x11.unmap_window(barwin);
                self.x11.destroy_window(barwin);
            }
        }
        self.state.mons.truncate(keep);
        for ic in &mut self.state.systray_icons {
            if ic.mon >= keep {
                ic.mon = 0;
            }
        }
    }

    pub fn update_geom(&mut self) -> bool {
        let mut dirty = false;
        let xinerama_rects = self.x11.xinerama_query_screens().and_then(|raw| {
            let rects: Vec<_> = pure::unique_rects(&raw)
                .into_iter()
                .filter(|r| r.w > 0 && r.h > 0)
                .collect();
            if rects.is_empty() { None } else { Some(rects) }
        });

        match xinerama_rects {
            Some(rects) => {
                let nn = rects.len();
                let n = self.state.mons.len();
                if nn > n {
                    for i in n..nn {
                        self.state
                            .mons
                            .push(create_mon(i, i as i32, &self.state.cfg));
                    }
                }
                for (i, r) in rects.iter().enumerate() {
                    if let Some(m) = self.state.mons.get_mut(i)
                        && (i >= n || r.x != m.mx || r.y != m.my || r.w != m.mw || r.h != m.mh)
                    {
                        dirty = true;
                        m.num = i as i32;
                        m.mx = r.x;
                        m.wx = r.x;
                        m.my = r.y;
                        m.wy = r.y;
                        m.mw = r.w;
                        m.ww = r.w;
                        m.mh = r.h;
                        m.wh = r.h;
                        self.update_bar_pos(i);
                    }
                }
                if n > nn {
                    dirty = true;
                    self.teardown_monitors_from(nn);
                }
            }
            None => {
                if self.state.mons.is_empty() {
                    self.state.mons.push(create_mon(0, 0, &self.state.cfg));
                } else if self.state.mons.len() > 1 {
                    dirty = true;
                    self.teardown_monitors_from(1);
                }
                let (sw, sh) = (self.state.sw, self.state.sh);
                if let Some(m0) = self.state.mons.get_mut(0)
                    && (m0.mx != 0 || m0.my != 0 || m0.mw != sw || m0.mh != sh)
                {
                    dirty = true;
                    m0.mx = 0;
                    m0.wx = 0;
                    m0.my = 0;
                    m0.wy = 0;
                    m0.mw = sw;
                    m0.ww = sw;
                    m0.mh = sh;
                    m0.wh = sh;
                    self.update_bar_pos(0);
                }
            }
        }

        if dirty {
            self.state.selmon = 0;
            self.state.last_motion_mon = None;
            if self.state.mons.len() > 1 {
                let root = self.x11.root();
                self.state.selmon = self.win_to_mon(root);
            }
        }
        dirty
    }
}
