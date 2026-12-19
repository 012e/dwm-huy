//! X11 event dispatch, keyboard/button grabs, and monitor lookup helpers.

use std::collections::HashSet;

use crate::pure;
use crate::types::{ClickTarget, MonId};
use crate::x11::consts::*;
use crate::x11::{Atom, Window, X11Backend, XEvent};

use super::{WindowManager, WmState};

impl<B: X11Backend> WindowManager<B> {
    pub fn win_to_mon(&mut self, w: Window) -> MonId {
        let root = self.x11.root();
        if w == root
            && let Some((rx, ry)) = self.x11.query_pointer(root)
        {
            return self.rect_to_mon(rx, ry, 1, 1);
        }
        for m in &self.state.mons {
            if w == m.barwin {
                return m.id;
            }
        }
        if let Some(c) = self.state.clients.get(&w) {
            return c.mon;
        }
        self.state.selmon
    }

    pub fn rect_to_mon(&self, x: i32, y: i32, w: i32, h: i32) -> MonId {
        let rects: Vec<(i32, i32, i32, i32)> = self
            .state
            .mons
            .iter()
            .map(|m| (m.mx, m.my, m.mw, m.mh))
            .collect();
        pure::rect_to_mon_idx(&rects, self.state.selmon, x, y, w, h)
    }

    pub fn dir_to_mon(&self, dir: i32) -> MonId {
        pure::dir_to_mon_idx(self.state.mons.len(), self.state.selmon, dir)
    }

    pub fn send_event(&mut self, win: Window, proto: Atom, mask: u64, data: [u64; 5]) -> bool {
        let (exists_proto, mt) =
            if proto == self.state.wmatoms.take_focus || proto == self.state.wmatoms.delete {
                let protos = self.x11.get_wm_protocols(win);
                (protos.contains(&proto), self.state.wmatoms.protocols)
            } else {
                (true, proto)
            };
        if exists_proto {
            self.x11.send_client_message(win, mt, mask, data);
        }
        exists_proto
    }

    pub fn update_numlock_mask(&mut self) {
        let nl_kc = self.x11.keysym_to_keycode(XK_NUM_LOCK);
        let (max_k, modmap) = self.x11.get_modifier_mapping();
        self.state.numlockmask = pure::compute_numlock_mask(nl_kc, max_k, &modmap);
    }

    pub fn grab_buttons(&mut self, win: Window, focused: bool) {
        self.update_numlock_mask();
        let nl = self.state.numlockmask;
        let modifiers = [0, LOCK_MASK, nl, nl | LOCK_MASK];
        self.x11.ungrab_button(ANY_BUTTON, ANY_MODIFIER, win);
        if !focused {
            self.x11
                .grab_button(ANY_BUTTON, ANY_MODIFIER, win, BUTTON_MASK as u32, false);
        }
        for b in &self.state.cfg.buttons {
            if b.click == ClickTarget::ClientWin {
                for &m in &modifiers {
                    self.x11
                        .grab_button(b.button, b.mask | m, win, BUTTON_MASK as u32, true);
                }
            }
        }
    }

    pub fn grab_keys(&mut self) {
        self.update_numlock_mask();
        let nl = self.state.numlockmask;
        let mod_buf = [0, LOCK_MASK, nl, nl | LOCK_MASK];
        let modifiers: &[u32] = if nl == 0 || nl == LOCK_MASK {
            &mod_buf[..2]
        } else {
            &mod_buf
        };
        let root = self.x11.root();
        self.x11.ungrab_key(ANY_KEY, ANY_MODIFIER, root);
        let (start_code, skip, syms) = self.x11.get_keyboard_mapping();
        if skip == 0 || syms.is_empty() {
            return;
        }
        let num_codes = syms.len() / (skip as usize);
        let mut grabbed = HashSet::with_capacity(self.state.cfg.keys.len() * modifiers.len());
        for idx in 0..num_codes {
            let k = start_code + idx as u32;
            let ks = syms[idx * (skip as usize)];
            for kb in &self.state.cfg.keys {
                if kb.keysym == ks {
                    for &m in modifiers {
                        let combo = kb.modifier | m;
                        if grabbed.insert((k, combo)) {
                            self.x11.grab_key(k, combo, root);
                        }
                    }
                }
            }
        }
    }

    /// Dispatch a single X11 event.
    pub fn handle_event(&mut self, ev: XEvent) {
        match ev {
            XEvent::ButtonPress {
                win,
                x: bx,
                button,
                state,
                ..
            } => {
                let mon_id = self.win_to_mon(win);
                if mon_id != self.state.selmon {
                    let prev_sel = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
                    self.unfocus(prev_sel, true);
                    self.state.selmon = mon_id;
                    self.focus(None);
                    self.sync_systray_after_mon_switch();
                }
                let selmon = self.state.selmon;
                let Some(barwin) = self.state.mons.get(selmon).map(|m| m.barwin) else {
                    return;
                };
                let (click, tag_mask_arg) = if win == barwin {
                    self.bar_hit_test(selmon, bx)
                } else if self.state.clients.contains_key(&win) {
                    self.focus(Some(win));
                    self.restack(selmon);
                    self.x11.allow_events_replay_pointer();
                    (ClickTarget::ClientWin, 0)
                } else {
                    (ClickTarget::RootWin, 0)
                };
                let nl = self.state.numlockmask;
                let clean_state = pure::clean_mask(nl, state);
                let mut idx = 0;
                while idx < self.state.cfg.buttons.len() {
                    let matches = {
                        let b = &self.state.cfg.buttons[idx];
                        b.click == click
                            && b.button == button
                            && pure::clean_mask(nl, b.mask) == clean_state
                    };
                    if matches {
                        let act = self.state.cfg.buttons[idx].action.clone();
                        let arg = (click == ClickTarget::TagBar).then_some(tag_mask_arg);
                        self.run_action(act, arg);
                    }
                    idx += 1;
                }
            }
            XEvent::ClientMessage {
                win,
                message_type,
                format,
                data,
            } => {
                if format != 32 {
                    return;
                }
                if self.state.cfg.show_systray
                    && self.state.systray_win == Some(win)
                    && message_type == self.state.netatoms.system_tray_op
                {
                    if data[1] == SYSTEM_TRAY_REQUEST_DOCK {
                        self.dock_systray_icon(data[2]);
                    }
                    return;
                }
                let Some((is_fs, is_urg)) = self
                    .state
                    .clients
                    .get(&win)
                    .map(|c| (c.isfullscreen, c.isurgent))
                else {
                    return;
                };
                if message_type == self.state.netatoms.wm_state {
                    if data[1] == self.state.netatoms.wm_fullscreen
                        || data[2] == self.state.netatoms.wm_fullscreen
                    {
                        self.set_fullscreen(win, data[0] == 1 || (data[0] == 2 && !is_fs));
                    }
                } else if message_type == self.state.netatoms.active_window {
                    let sel_win = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
                    if sel_win != Some(win) && !is_urg {
                        self.set_urgent(win, true);
                    }
                }
            }
            XEvent::ConfigureNotify { win, w, h, .. } => {
                if win == self.x11.root() {
                    let sw_new = w.max(1);
                    let sh_new = h.max(1);
                    let dirty = self.state.sw != sw_new || self.state.sh != sh_new;
                    self.state.sw = sw_new;
                    self.state.sh = sh_new;
                    let geom_changed = self.update_geom();
                    if geom_changed || dirty {
                        self.x11.drw_resize(sw_new, self.state.bh);
                        self.update_bars();
                        for mid in 0..self.state.mons.len() {
                            let (mx, my, mw, mh) = {
                                let m = &self.state.mons[mid];
                                (m.mx, m.my, m.mw, m.mh)
                            };
                            let fs_wins: Vec<Window> = self.state.mons[mid]
                                .clients
                                .iter()
                                .copied()
                                .filter(|cw| {
                                    self.state.clients.get(cw).is_some_and(|c| c.isfullscreen)
                                })
                                .collect();
                            for cw in fs_wins {
                                self.resize_client(cw, mx, my, mw, mh, true);
                            }
                            self.resize_bar_win(mid);
                        }
                        self.update_systray();
                        self.focus(None);
                        self.arrange(None);
                    }
                }
            }
            XEvent::ConfigureRequest {
                win,
                value_mask,
                x,
                y,
                w,
                h,
                bw,
                above,
                detail,
            } => {
                if self.state.clients.contains_key(&win) {
                    let is_fs = self.state.clients[&win].isfullscreen;
                    if (value_mask & CW_BORDER_WIDTH) != 0 {
                        if is_fs {
                            self.configure_win(win);
                        } else if let Some(cl) = self.state.clients.get_mut(&win) {
                            cl.bw = bw.max(0);
                        }
                    } else {
                        let c_mon = self.state.clients[&win].mon;
                        if let Some((mx, my, mw, mh, lt_has_arrange, cur_ts)) =
                            self.state.mons.get(c_mon).map(|m| {
                                (
                                    m.mx,
                                    m.my,
                                    m.mw,
                                    m.mh,
                                    m.cur_layout().has_arrange(),
                                    m.cur_tagset(),
                                )
                            })
                        {
                            let is_float = self.state.clients[&win].isfloating;
                            if !is_fs && (is_float || !lt_has_arrange) {
                                let (nx, ny, nw, nh, visible) = {
                                    let cl = self.state.clients.get_mut(&win).unwrap();
                                    let eff_bw = cl.effective_border_width();
                                    if (value_mask & CW_X) != 0 {
                                        cl.oldx = cl.x;
                                        cl.x = mx + x;
                                    }
                                    if (value_mask & CW_Y) != 0 {
                                        cl.oldy = cl.y;
                                        cl.y = my + y;
                                    }
                                    if (value_mask & CW_WIDTH) != 0 {
                                        cl.oldw = cl.w;
                                        cl.w = w.max(1);
                                    }
                                    if (value_mask & CW_HEIGHT) != 0 {
                                        cl.oldh = cl.h;
                                        cl.h = h.max(1);
                                    }
                                    if cl.x + cl.w > mx + mw && cl.isfloating {
                                        cl.x = mx + (mw / 2 - pure::client_width(cl.w, eff_bw) / 2);
                                    }
                                    if cl.y + cl.h > my + mh && cl.isfloating {
                                        cl.y =
                                            my + (mh / 2 - pure::client_height(cl.h, eff_bw) / 2);
                                    }
                                    (
                                        cl.x,
                                        cl.y,
                                        cl.w,
                                        cl.h,
                                        pure::is_visible(cl.tags, cur_ts, cl.issticky),
                                    )
                                };
                                if (value_mask & (CW_X | CW_Y)) != 0
                                    && (value_mask & (CW_WIDTH | CW_HEIGHT)) == 0
                                {
                                    self.configure_win(win);
                                }
                                if visible {
                                    self.x11
                                        .move_resize_window(win, nx, ny, nw as u32, nh as u32);
                                }
                            } else {
                                self.configure_win(win);
                            }
                        }
                    }
                } else {
                    self.x11.configure_window(
                        win,
                        value_mask,
                        x,
                        y,
                        w,
                        h,
                        bw,
                        above,
                        detail as u32,
                    );
                }
                self.x11.sync(false);
            }
            XEvent::DestroyNotify { win } => {
                if self.state.clients.contains_key(&win) {
                    self.unmanage(win, true);
                } else if self.win_to_systray_icon(win).is_some() {
                    self.remove_systray_icon(win);
                    if let Some(st_mon) = self.systray_to_mon(None) {
                        self.draw_bar(st_mon);
                    }
                    self.update_systray();
                }
            }
            XEvent::EnterNotify { win, mode, detail } => {
                let root = self.x11.root();
                if (mode != NOTIFY_NORMAL || detail == NOTIFY_INFERIOR) && win != root {
                    return;
                }
                let c_mon_opt = self.state.clients.get(&win).map(|c| c.mon);
                let mon_id = match c_mon_opt {
                    Some(mid) => mid,
                    None => self.win_to_mon(win),
                };
                let sel_win = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
                let switched_mon = mon_id != self.state.selmon;
                if switched_mon {
                    self.unfocus(sel_win, true);
                    self.state.selmon = mon_id;
                } else if c_mon_opt.is_none() || sel_win == Some(win) {
                    return;
                }
                self.focus(c_mon_opt.map(|_| win));
                if switched_mon {
                    self.sync_systray_after_mon_switch();
                }
            }
            XEvent::Expose { win, count } => {
                if count == 0 {
                    let mon_id = self.win_to_mon(win);
                    self.draw_bar(mon_id);
                    if self.systray_to_mon(Some(mon_id)) == Some(mon_id) {
                        self.update_systray();
                    }
                }
            }
            XEvent::FocusIn { win } => {
                if let Some(sel_win) = self.state.mons.get(self.state.selmon).and_then(|m| m.sel)
                    && win != sel_win
                {
                    self.set_focus(sel_win);
                }
            }
            XEvent::KeyPress { keycode, state, .. } => {
                let ks = self.x11.keycode_to_keysym(keycode, 0);
                let nl = self.state.numlockmask;
                let clean_state = pure::clean_mask(nl, state);
                let mut idx = 0;
                while idx < self.state.cfg.keys.len() {
                    let matches = {
                        let kb = &self.state.cfg.keys[idx];
                        kb.keysym == ks && pure::clean_mask(nl, kb.modifier) == clean_state
                    };
                    if matches {
                        let act = self.state.cfg.keys[idx].action.clone();
                        self.run_action(act, None);
                    }
                    idx += 1;
                }
            }
            XEvent::MappingNotify {
                win,
                request,
                first_keycode,
                count,
            } => {
                self.x11.refresh_keyboard_mapping(
                    win,
                    request as u32,
                    first_keycode as u32,
                    count as u32,
                );
                if request == MAPPING_KEYBOARD || request == MAPPING_MODIFIER {
                    self.grab_keys();
                }
            }
            XEvent::MapRequest { win } => {
                if let Some(ic_win) = self.win_to_systray_icon(win).map(|ic| ic.win) {
                    if let Some(tray_win) = self.state.systray_win {
                        self.send_event(
                            ic_win,
                            self.state.xatoms.xembed,
                            STRUCTURE_NOTIFY_MASK,
                            [
                                CURRENT_TIME,
                                XEMBED_WINDOW_ACTIVATE,
                                0,
                                tray_win,
                                XEMBED_EMBEDDED_VERSION,
                            ],
                        );
                        if let Some(st_mon) = self.systray_to_mon(None) {
                            self.draw_bar(st_mon);
                        }
                        self.update_systray();
                    }
                    return;
                }
                if let Some(wa) = self.x11.get_window_attributes(win) {
                    if wa.override_redirect {
                        return;
                    }
                    if !self.state.clients.contains_key(&win) {
                        self.manage(win, wa);
                    }
                }
            }
            XEvent::MotionNotify {
                win,
                x_root,
                y_root,
                ..
            } => {
                if win != self.x11.root() {
                    return;
                }
                let mon_id = self.rect_to_mon(x_root, y_root, 1, 1);
                if self.state.last_motion_mon.is_some()
                    && self.state.last_motion_mon != Some(mon_id)
                    && mon_id != self.state.selmon
                {
                    let prev_sel = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
                    self.unfocus(prev_sel, true);
                    self.state.selmon = mon_id;
                    self.focus(None);
                    self.sync_systray_after_mon_switch();
                }
                self.state.last_motion_mon = Some(mon_id);
            }
            XEvent::PropertyNotify { win, atom, state } => {
                if self.win_to_systray_icon(win).is_some() {
                    let mut changed = false;
                    if atom == XA_WM_NORMAL_HINTS {
                        let sh = self.x11.get_wm_normal_hints(win);
                        let mut dims = None;
                        for slot in &mut self.state.systray_icons {
                            if slot.win == win {
                                pure::apply_normal_hints_to_systray_icon(slot, &sh);
                                dims = Some((slot.w, slot.h));
                            }
                        }
                        if let Some((w, h)) = dims {
                            self.update_systray_icon_geom(win, w, h);
                        }
                        changed = true;
                    } else if atom == self.state.xatoms.xembed_info {
                        self.update_systray_icon_state(win, atom);
                        changed = true;
                    }
                    if changed {
                        if let Some(st_mon) = self.systray_to_mon(None) {
                            self.draw_bar(st_mon);
                        }
                        self.update_systray();
                    }
                    return;
                }
                if win == self.x11.root() && atom == XA_WM_NAME {
                    self.update_status();
                } else if state == PROPERTY_DELETE {
                    // Ignore deleted properties on client windows.
                } else if let Some((c_mon, is_float, is_fs)) = self
                    .state
                    .clients
                    .get(&win)
                    .map(|c| (c.mon, c.isfloating, c.isfullscreen))
                {
                    if atom == XA_WM_TRANSIENT_FOR {
                        if !is_float
                            && !is_fs
                            && let Some(trans) = self.x11.get_transient_for_hint(win)
                            && self.state.clients.contains_key(&trans)
                        {
                            let geom = self.state.clients.get_mut(&win).map(|cl| {
                                cl.isfloating = true;
                                (cl.x, cl.y, cl.w, cl.h)
                            });
                            if let Some((cx, cy, cw, ch)) = geom {
                                let (_, nx, ny, nw, nh) =
                                    self.apply_size_hints(win, cx, cy, cw, ch, false);
                                self.resize_client(win, nx, ny, nw, nh, false);
                            }
                            self.x11.raise_window(win);
                            self.arrange(Some(c_mon));
                        }
                    } else if atom == XA_WM_NORMAL_HINTS {
                        if let Some(cl) = self.state.clients.get_mut(&win) {
                            cl.hintsvalid = false;
                        }
                    } else if atom == XA_WM_HINTS {
                        self.update_wm_hints(win);
                        self.draw_bars();
                    }
                    if atom == XA_WM_NAME || atom == self.state.netatoms.wm_name {
                        self.update_title(win);
                        if self
                            .state
                            .mons
                            .get(c_mon)
                            .is_some_and(|cm| cm.sel == Some(win))
                        {
                            self.draw_bar(c_mon);
                        }
                    }
                    if atom == self.state.netatoms.wm_window_type {
                        self.update_window_type(win);
                        let after = self.state.clients.get(&win).map(|cl| {
                            (
                                cl.isfloating,
                                cl.isfullscreen,
                                cl.x,
                                cl.y,
                                cl.w,
                                cl.h,
                                cl.mon,
                            )
                        });
                        if let Some((now_float, now_fs, cx, cy, cw, ch, mon)) = after
                            && !is_float
                            && now_float
                            && !now_fs
                        {
                            let (_, nx, ny, nw, nh) =
                                self.apply_size_hints(win, cx, cy, cw, ch, false);
                            self.resize_client(win, nx, ny, nw, nh, false);
                            self.x11.raise_window(win);
                            self.arrange(Some(mon));
                        }
                    }
                }
            }
            XEvent::ResizeRequest { win, w, h } => {
                if self.win_to_systray_icon(win).is_some() {
                    self.update_systray_icon_geom(win, w, h);
                    if let Some(st_mon) = self.systray_to_mon(None) {
                        self.draw_bar(st_mon);
                    }
                    self.update_systray();
                }
            }
            XEvent::UnmapNotify { win, send_event } => {
                if self.state.clients.contains_key(&win) {
                    if send_event {
                        self.set_client_state(win, WITHDRAWN_STATE);
                    } else {
                        self.unmanage(win, false);
                    }
                } else if let Some(ic) = self.win_to_systray_icon(win)
                    && ic.mapped
                {
                    self.x11.map_raised(win);
                    self.update_systray();
                }
            }
            XEvent::ButtonRelease { .. } | XEvent::Other { .. } => {}
        }
    }

    pub(super) fn is_visible_on_selmon(&self, win: Window) -> bool {
        matches!(
            (self.state.clients.get(&win), self.state.mons.get(self.state.selmon)),
            (Some(c), Some(m)) if WmState::is_client_visible(c, m)
        )
    }
}
