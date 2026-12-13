//! Client lifecycle, focus, geometry, size hints, rules, and EWMH/ICCCM state management.

use crate::pure;
use crate::types::{Client, LayoutKind, MonId};
use crate::x11::consts::*;
use crate::x11::{ColorSchemeId, ErrorHandlerMode, Window, WindowAttributes, X11Backend};

use super::{WindowManager, WmState};

impl<B: X11Backend> WindowManager<B> {
    pub(super) fn attach(&mut self, w: Window, mon_id: MonId) {
        if let Some(m) = self.state.mons.get_mut(mon_id) {
            m.clients.insert(0, w);
        }
    }

    pub(super) fn attach_stack(&mut self, w: Window, mon_id: MonId) {
        if let Some(m) = self.state.mons.get_mut(mon_id) {
            m.stack.insert(0, w);
        }
    }

    pub(super) fn detach(&mut self, w: Window, mon_id: MonId) {
        if let Some(m) = self.state.mons.get_mut(mon_id) {
            m.clients.retain(|&cw| cw != w);
        }
    }

    pub(super) fn detach_stack(&mut self, w: Window, mon_id: MonId) {
        let Some(m) = self.state.mons.get_mut(mon_id) else {
            return;
        };
        m.stack.retain(|&sw| sw != w);
        if m.sel == Some(w) {
            let cur_ts = m.cur_tagset();
            m.sel = m.stack.iter().copied().find(|sw| {
                self.state
                    .clients
                    .get(sw)
                    .is_some_and(|c| pure::is_visible(c.tags, cur_ts, c.issticky))
            });
        }
    }

    fn actual_border_width(&self, c: &Client) -> i32 {
        let bw_init = c.effective_border_width();
        let Some(m) = self.state.mons.get(c.mon) else {
            return bw_init;
        };
        if !m.clients.contains(&c.win) {
            return bw_init;
        }
        let tiled = self.state.next_tiled(m);
        let is_single_tiled = tiled.as_slice() == [c.win];
        let (_, _, rbw) = pure::compute_no_border(
            is_single_tiled,
            m.cur_layout(),
            c.isfullscreen,
            c.isfloating,
            c.w,
            c.h,
            bw_init,
        );
        rbw
    }

    pub(super) fn configure_win(&mut self, win: Window) {
        let Some(c) = self.state.clients.get(&win) else {
            return;
        };
        let bw = self.actual_border_width(c);
        self.x11.send_configure_event(c.win, c.x, c.y, c.w, c.h, bw);
    }

    pub fn update_size_hints(&mut self, win: Window) {
        if !self.state.clients.contains_key(&win) {
            return;
        }
        let sh = self.x11.get_wm_normal_hints(win);
        if let Some(c) = self.state.clients.get_mut(&win) {
            pure::apply_normal_hints(c, &sh);
        }
    }

    pub fn apply_size_hints(
        &mut self,
        win: Window,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        interact: bool,
    ) -> (bool, i32, i32, i32, i32) {
        let need_refresh = match self.state.clients.get(&win) {
            Some(c) => match self.state.mons.get(c.mon) {
                Some(m) => {
                    !c.hintsvalid
                        && (self.state.cfg.resizehints
                            || c.isfloating
                            || !m.cur_layout().has_arrange())
                }
                None => return (false, x, y, w, h),
            },
            None => return (false, x, y, w, h),
        };
        if need_refresh {
            self.update_size_hints(win);
        }
        let Some(c) = self.state.clients.get(&win) else {
            return (false, x, y, w, h);
        };
        let Some(m) = self.state.mons.get(c.mon) else {
            return (false, x, y, w, h);
        };
        pure::apply_size_hints_pure(
            c,
            m,
            self.state.sw,
            self.state.sh,
            self.state.bh,
            self.state.cfg.resizehints,
            m.cur_layout().has_arrange(),
            x,
            y,
            w,
            h,
            interact,
        )
    }

    pub fn resize_client(
        &mut self,
        win: Window,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        preserve_old: bool,
    ) {
        let Some(c0) = self.state.clients.get(&win) else {
            return;
        };
        let Some(m) = self.state.mons.get(c0.mon) else {
            return;
        };
        let bw_init = c0.effective_border_width();
        let tiled = self.state.next_tiled(m);
        let is_single_tiled = tiled.as_slice() == [win];
        let layout_kind = m.cur_layout();
        let (rw, rh, rbw) = pure::compute_no_border(
            is_single_tiled,
            layout_kind,
            c0.isfullscreen,
            c0.isfloating,
            w,
            h,
            bw_init,
        );
        if let Some(c) = self.state.clients.get_mut(&win) {
            if !preserve_old {
                c.oldx = c.x;
                c.oldy = c.y;
                c.oldw = c.w;
                c.oldh = c.h;
            }
            c.x = x;
            c.y = y;
            c.w = rw;
            c.h = rh;
        }
        let mask = CW_X | CW_Y | CW_WIDTH | CW_HEIGHT | CW_BORDER_WIDTH;
        self.x11
            .configure_window(win, mask, x, y, rw, rh, rbw, NONE_WIN, 0);
        self.x11.send_configure_event(win, x, y, rw, rh, rbw);
        self.x11.sync(false);
    }

    pub fn resize(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32, interact: bool) {
        let (changed, nx, ny, nw, nh) = self.apply_size_hints(win, x, y, w, h, interact);
        let need_resize = if changed {
            true
        } else if let Some(c) = self.state.clients.get(&win)
            && let Some(m) = self.state.mons.get(c.mon)
        {
            let bw_init = c.effective_border_width();
            let is_single_tiled = self.state.next_tiled(m).as_slice() == [win];
            let (rw, rh, _) = pure::compute_no_border(
                is_single_tiled,
                m.cur_layout(),
                c.isfullscreen,
                c.isfloating,
                nw,
                nh,
                bw_init,
            );
            rw != c.w || rh != c.h
        } else {
            false
        };
        if need_resize {
            self.resize_client(win, nx, ny, nw, nh, false);
        }
    }

    pub(super) fn set_client_state(&mut self, win: Window, state: i32) {
        self.x11
            .change_prop_wm_state(win, self.state.wmatoms.state, state as u64);
    }

    pub fn set_focus(&mut self, win: Window) {
        let Some(neverfocus) = self.state.clients.get(&win).map(|c| c.neverfocus) else {
            return;
        };
        if !neverfocus {
            self.x11.set_input_focus(win);
        }
        let root = self.x11.root();
        self.x11
            .change_prop_window(root, self.state.netatoms.active_window, false, win);
        let tf = self.state.wmatoms.take_focus;
        self.send_event(win, tf, NO_EVENT_MASK, [tf, 0, 0, 0, 0]);
    }

    pub fn set_urgent(&mut self, win: Window, urg: bool) {
        if let Some(c) = self.state.clients.get_mut(&win) {
            c.isurgent = urg;
        }
        self.x11.set_wm_hints_urgency(win, urg);
    }

    pub fn unfocus(&mut self, win_opt: Option<Window>, reset_focus: bool) {
        let Some(win) = win_opt else {
            return;
        };
        self.grab_buttons(win, false);
        self.x11.set_window_border_scheme(win, ColorSchemeId::Norm);
        if reset_focus {
            let root = self.x11.root();
            self.x11.set_input_focus(root);
            self.x11
                .delete_property(root, self.state.netatoms.active_window);
        }
    }

    pub fn focus(&mut self, win_opt: Option<Window>) {
        let Some(selm) = self.state.mons.get(self.state.selmon) else {
            return;
        };
        let prev_sel = selm.sel;
        let mut target = win_opt;
        let need_fallback = match target {
            None => true,
            Some(w) => match self.state.clients.get(&w) {
                None => true,
                Some(c) => match self.state.mons.get(c.mon) {
                    Some(cm) => !WmState::is_client_visible(c, cm),
                    None => true,
                },
            },
        };
        if need_fallback {
            target = selm.stack.iter().copied().find(|sw| {
                self.state
                    .clients
                    .get(sw)
                    .is_some_and(|c| WmState::is_client_visible(c, selm))
            });
        }

        if let Some(prev) = prev_sel
            && Some(prev) != target
        {
            self.unfocus(Some(prev), false);
        }

        match target {
            Some(w) => {
                let Some((c_mon, c_urgent)) =
                    self.state.clients.get(&w).map(|c| (c.mon, c.isurgent))
                else {
                    return;
                };
                if c_mon != self.state.selmon {
                    self.state.selmon = c_mon;
                }
                if c_urgent {
                    self.set_urgent(w, false);
                }
                self.detach_stack(w, c_mon);
                self.attach_stack(w, c_mon);
                self.grab_buttons(w, true);
                self.x11.set_window_border_scheme(w, ColorSchemeId::Sel);
                self.set_focus(w);
            }
            None => {
                let root = self.x11.root();
                self.x11.set_input_focus(root);
                self.x11
                    .delete_property(root, self.state.netatoms.active_window);
            }
        }

        let cur_selmon = self.state.selmon;
        if let Some(m) = self.state.mons.get_mut(cur_selmon) {
            m.sel = target;
        }
        if self
            .state
            .mons
            .get(cur_selmon)
            .is_some_and(|m| m.cur_layout() == LayoutKind::Monocle)
        {
            self.arrange_mon(cur_selmon);
        }
        self.draw_bars();
    }

    pub fn set_fullscreen(&mut self, win: Window, fs: bool) {
        let Some((was_fs, c_mon)) = self
            .state
            .clients
            .get(&win)
            .map(|c| (c.isfullscreen, c.mon))
        else {
            return;
        };
        if fs && !was_fs {
            self.x11.change_prop_atoms(
                win,
                self.state.netatoms.wm_state,
                false,
                &[self.state.netatoms.wm_fullscreen],
            );
            if let Some(cl) = self.state.clients.get_mut(&win) {
                cl.isfullscreen = true;
                cl.oldstate = cl.isfloating;
                cl.oldbw = cl.bw;
                cl.bw = 0;
                cl.isfloating = true;
            }
            if let Some((mx, my, mw, mh)) =
                self.state.mons.get(c_mon).map(|m| (m.mx, m.my, m.mw, m.mh))
            {
                self.resize_client(win, mx, my, mw, mh, false);
            }
            self.x11.raise_window(win);
        } else if !fs && was_fs {
            self.x11
                .change_prop_atoms(win, self.state.netatoms.wm_state, false, &[]);
            let restored = if let Some(cl) = self.state.clients.get_mut(&win) {
                cl.isfullscreen = false;
                cl.isfloating = cl.oldstate;
                cl.bw = cl.oldbw;
                cl.x = cl.oldx;
                cl.y = cl.oldy;
                cl.w = cl.oldw;
                cl.h = cl.oldh;
                Some((cl.x, cl.y, cl.w, cl.h, cl.mon))
            } else {
                None
            };
            if let Some((x, y, w, h, mon)) = restored {
                self.resize_client(win, x, y, w, h, false);
                self.arrange(Some(mon));
            }
        }
    }

    pub fn update_title(&mut self, win: Window) {
        let net_name = self.x11.get_text_prop(win, self.state.netatoms.wm_name);
        let name = match net_name {
            Some(s) if !s.is_empty() => s,
            _ => self.x11.get_text_prop(win, XA_WM_NAME).unwrap_or_default(),
        };
        let final_name = if name.is_empty() {
            "broken".to_string()
        } else {
            name
        };
        if let Some(c) = self.state.clients.get_mut(&win) {
            c.name = final_name;
        }
    }

    pub fn update_window_type(&mut self, win: Window) {
        let state = self
            .x11
            .get_atom_prop(win, self.state.netatoms.wm_state, XA_ATOM);
        let wtype = self
            .x11
            .get_atom_prop(win, self.state.netatoms.wm_window_type, XA_ATOM);
        if state == self.state.netatoms.wm_fullscreen {
            self.set_fullscreen(win, true);
        }
        if wtype == self.state.netatoms.wm_window_type_dialog
            && let Some(c) = self.state.clients.get_mut(&win)
        {
            c.isfloating = true;
        }
    }

    pub fn update_wm_hints(&mut self, win: Window) {
        let Some(wmh) = self.x11.get_wm_hints(win) else {
            return;
        };
        if !self.state.clients.contains_key(&win) {
            return;
        }
        let sel_win = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
        if sel_win == Some(win) && (wmh.flags & X_URGENCY_HINT) != 0 {
            self.x11.set_wm_hints_urgency(win, false);
        } else if let Some(c) = self.state.clients.get_mut(&win) {
            c.isurgent = (wmh.flags & X_URGENCY_HINT) != 0;
        }
        let never_focus = if (wmh.flags & INPUT_HINT) != 0 {
            !wmh.input
        } else {
            false
        };
        if let Some(c) = self.state.clients.get_mut(&win) {
            c.neverfocus = never_focus;
        }
    }

    pub fn update_client_list(&mut self) {
        let root = self.x11.root();
        self.x11
            .delete_property(root, self.state.netatoms.client_list);
        for m in &self.state.mons {
            for &w in &m.clients {
                self.x11
                    .change_prop_window(root, self.state.netatoms.client_list, true, w);
            }
        }
    }

    pub fn apply_rules(&mut self, win: Window) {
        let (cls_raw, inst_raw) = self.x11.get_class_hint(win);
        let cls = if cls_raw.is_empty() {
            "broken"
        } else {
            cls_raw.as_str()
        };
        let inst = if inst_raw.is_empty() {
            "broken"
        } else {
            inst_raw.as_str()
        };

        let Some(c) = self.state.clients.get(&win) else {
            return;
        };
        let Some(m) = self.state.mons.get(c.mon) else {
            return;
        };
        let res = pure::apply_rules_pure(
            &self.state.cfg.rules,
            cls,
            inst,
            &c.name,
            m.cur_tagset(),
            self.state.cfg.tag_mask(),
            self.state.cfg.sp_tag_mask(),
        );
        let target_mon = match res.target_mon_num {
            Some(num) => self
                .state
                .mons
                .iter()
                .position(|mon| mon.num == num)
                .unwrap_or(c.mon),
            None => c.mon,
        };
        let Some(tm) = self.state.mons.get(target_mon) else {
            return;
        };
        let sp_mask = self.state.cfg.sp_tag_mask();
        let final_tags = if res.has_rule_tags {
            res.tags
        } else {
            tm.cur_tagset() & !sp_mask
        };
        let eff_bw = if res.is_floating {
            res.float_border_px.unwrap_or(c.bw)
        } else {
            c.bw
        };
        let cw = pure::client_width(c.w, eff_bw);
        let ch = pure::client_height(c.h, eff_bw);
        let mut nx = c.x;
        let mut ny = c.y;
        let mut nw = c.w;
        let mut nh = c.h;
        if (final_tags & sp_mask) != 0 && res.is_floating {
            nx = tm.wx + (tm.ww / 2 - cw / 2);
            ny = tm.wy + (tm.wh / 2 - ch / 2);
        }
        if res.is_floating
            && let Some((fx, fy, fw, fh)) = res.float_geom.resolve(tm.mw, tm.mh)
        {
            nx = tm.mx + fx;
            ny = tm.my + fy;
            nw = fw;
            nh = fh;
        }
        if let Some(cl) = self.state.clients.get_mut(&win) {
            cl.isfloating = res.is_floating;
            cl.tags = final_tags;
            cl.x = nx;
            cl.y = ny;
            cl.w = nw;
            cl.h = nh;
            cl.mon = target_mon;
            if let Some(fbw) = res.float_border_px {
                cl.floatborderpx = fbw;
                cl.hasfloatbw = true;
            }
        }
    }

    pub fn manage(&mut self, win: Window, wa: WindowAttributes) {
        let trans = self.x11.get_transient_for_hint(win);
        let parent_info = trans
            .and_then(|t| self.state.clients.get(&t))
            .map(|t| (t.mon, t.tags));
        let (init_mon, init_tags) = parent_info.unwrap_or((self.state.selmon, 0));

        let mut c = Client::new(win);
        c.x = wa.x;
        c.oldx = wa.x;
        c.y = wa.y;
        c.oldy = wa.y;
        c.w = wa.width;
        c.oldw = wa.width;
        c.h = wa.height;
        c.oldh = wa.height;
        c.oldbw = wa.border_width;
        c.bw = self.state.cfg.borderpx;
        c.mon = init_mon;
        c.tags = init_tags;

        self.state.clients.insert(win, c);
        self.update_title(win);
        if parent_info.is_none() {
            self.apply_rules(win);
        }

        let init_bw = {
            let Some(c) = self.state.clients.get_mut(&win) else {
                return;
            };
            let Some(m) = self.state.mons.get(c.mon) else {
                return;
            };
            let init_bw = c.effective_border_width();
            let mut cx = c.x;
            let mut cy = c.y;
            if cx + pure::client_width(c.w, init_bw) > m.wx + m.ww {
                cx = m.wx + m.ww - pure::client_width(c.w, init_bw);
            }
            if cy + pure::client_height(c.h, init_bw) > m.wy + m.wh {
                cy = m.wy + m.wh - pure::client_height(c.h, init_bw);
            }
            c.x = cx.max(m.wx);
            c.y = cy.max(m.wy);
            c.bw = self.state.cfg.borderpx;
            init_bw
        };

        self.x11
            .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, init_bw, NONE_WIN, 0);
        self.x11.set_window_border_scheme(win, ColorSchemeId::Norm);
        self.configure_win(win);
        self.update_window_type(win);
        self.update_size_hints(win);
        self.update_wm_hints(win);
        self.x11.select_input(
            win,
            ENTER_WINDOW_MASK | FOCUS_CHANGE_MASK | PROPERTY_CHANGE_MASK | STRUCTURE_NOTIFY_MASK,
        );
        self.grab_buttons(win, false);

        let Some((c_mon, c_x, c_y, c_w, c_h, is_float, cur_bw)) =
            self.state.clients.get_mut(&win).map(|cl| {
                let is_float = if !cl.isfloating {
                    let f = trans.is_some() || cl.isfixed;
                    cl.isfloating = f;
                    cl.oldstate = f;
                    f
                } else {
                    true
                };
                (
                    cl.mon,
                    cl.x,
                    cl.y,
                    cl.w,
                    cl.h,
                    is_float,
                    cl.effective_border_width(),
                )
            })
        else {
            return;
        };

        if cur_bw != init_bw {
            self.x11
                .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, cur_bw, NONE_WIN, 0);
            self.configure_win(win);
        }
        if is_float {
            self.x11.raise_window(win);
        }
        self.attach(win, c_mon);
        self.attach_stack(win, c_mon);
        let root = self.x11.root();
        self.x11
            .change_prop_window(root, self.state.netatoms.client_list, true, win);
        self.x11.move_resize_window(
            win,
            c_x + 2 * self.state.sw,
            c_y,
            c_w.max(1) as u32,
            c_h.max(1) as u32,
        );
        self.set_client_state(win, NORMAL_STATE);
        if c_mon == self.state.selmon {
            let prev_sel = self.state.mons.get(self.state.selmon).and_then(|sm| sm.sel);
            self.unfocus(prev_sel, false);
        }
        if let Some(mon) = self.state.mons.get_mut(c_mon) {
            mon.sel = Some(win);
        }
        self.arrange(Some(c_mon));
        self.x11.map_window(win);
        self.focus(None);
    }

    pub fn unmanage(&mut self, win: Window, destroyed: bool) {
        let Some((c_mon, c_oldbw)) = self.state.clients.get(&win).map(|c| (c.mon, c.oldbw)) else {
            return;
        };
        self.detach(win, c_mon);
        self.detach_stack(win, c_mon);
        if !destroyed {
            self.x11.grab_server();
            self.x11.set_error_handler_mode(ErrorHandlerMode::Dummy);
            self.x11.select_input(win, NO_EVENT_MASK);
            self.x11
                .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, c_oldbw, NONE_WIN, 0);
            self.x11.ungrab_button(ANY_BUTTON, ANY_MODIFIER, win);
            self.set_client_state(win, WITHDRAWN_STATE);
            self.x11.sync(false);
            self.x11.set_error_handler_mode(ErrorHandlerMode::Normal);
            self.x11.ungrab_server();
        }
        self.state.clients.remove(&win);
        self.focus(None);
        self.update_client_list();
        self.arrange(Some(c_mon));
    }

    pub fn send_mon(&mut self, win: Window, target_mon: MonId) {
        let Some((c_mon, is_fs)) = self
            .state
            .clients
            .get(&win)
            .map(|c| (c.mon, c.isfullscreen))
        else {
            return;
        };
        let Some((tm_ts, tm_mx, tm_my, tm_mw, tm_mh)) = self
            .state
            .mons
            .get(target_mon)
            .map(|tm| (tm.cur_tagset(), tm.mx, tm.my, tm.mw, tm.mh))
        else {
            return;
        };
        if c_mon == target_mon {
            return;
        }
        self.unfocus(Some(win), true);
        self.detach(win, c_mon);
        self.detach_stack(win, c_mon);
        if let Some(cl) = self.state.clients.get_mut(&win) {
            cl.mon = target_mon;
            cl.tags = tm_ts;
        }
        self.attach(win, target_mon);
        self.attach_stack(win, target_mon);
        if is_fs {
            self.resize_client(win, tm_mx, tm_my, tm_mw, tm_mh, true);
        }
        self.focus(None);
        self.arrange(None);
    }

    pub(super) fn toggle_floating_win(&mut self, win: Window) {
        let Some((is_fs, is_floating, is_fixed, old_eff_bw, c_mon)) =
            self.state.clients.get(&win).map(|c| {
                (
                    c.isfullscreen,
                    c.isfloating,
                    c.isfixed,
                    c.effective_border_width(),
                    c.mon,
                )
            })
        else {
            return;
        };
        if is_fs {
            return;
        }
        let new_f = !is_floating || is_fixed;
        let after = self.state.clients.get_mut(&win).map(|cl| {
            cl.isfloating = new_f;
            (cl.x, cl.y, cl.w, cl.h, cl.effective_border_width())
        });
        if let Some((cx, cy, cw, ch, new_bw)) = after
            && (new_f || new_bw != old_eff_bw)
        {
            let (_, nx, ny, nw, nh) = self.apply_size_hints(win, cx, cy, cw, ch, false);
            self.resize_client(win, nx, ny, nw, nh, false);
        }
        self.arrange(Some(c_mon));
    }
}
