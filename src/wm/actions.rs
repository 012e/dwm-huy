//! User-triggered window manager action execution.

use crate::pure;
use crate::types::{Action, LayoutKind, Monitor, Pertag};
use crate::x11::consts::*;
use crate::x11::{ErrorHandlerMode, Window, X11Backend};

use super::{WindowManager, WmState};

/// Apply `f` to every currently active per-tag slot on `m` (plus slot `0` when viewing all tags).
fn update_active_pertag(
    m: &mut Monitor,
    num_regular_tags: usize,
    mut f: impl FnMut(&mut Pertag, usize),
) {
    let cur_ts = m.cur_tagset();
    for i in 0..num_regular_tags {
        if (cur_ts & (1u32 << (i as u32))) != 0 {
            f(&mut m.pertag, i + 1);
        }
    }
    if m.pertag.cur_tag == 0 {
        f(&mut m.pertag, 0);
    }
}

impl<B: X11Backend> WindowManager<B> {
    /// Execute a window manager [`Action`].
    pub fn run_action(&mut self, act: Action, tag_arg: Option<u32>) {
        match act {
            Action::Spawn { cmd, is_dmenu } => {
                let final_cmd = if is_dmenu {
                    self.x11.ungrab_keyboard();
                    let num = self.state.mons.get(self.state.selmon).map_or(0, |m| m.num);
                    self.state.cfg.dmenu_cmd(num)
                } else {
                    cmd
                };
                self.x11.spawn(&final_cmd);
            }
            Action::Osd(osd) => {
                self.x11.run_osd(osd);
            }
            Action::ToggleScratch(idx) => {
                if idx >= self.state.cfg.scratchpads.len() {
                    return;
                }
                let selmon = self.state.selmon;
                let Some(m) = self.state.mons.get(selmon) else {
                    return;
                };
                let scratch_tag = self.state.cfg.sp_tag(idx);
                let found = m.clients.iter().copied().find(|cw| {
                    self.state
                        .clients
                        .get(cw)
                        .is_some_and(|c| (c.tags & scratch_tag) != 0)
                });
                match found {
                    Some(cw) => {
                        let new_tagset = m.cur_tagset() ^ scratch_tag;
                        if new_tagset != 0 {
                            self.state.mons[selmon].set_cur_tagset(new_tagset);
                            self.focus(None);
                            self.arrange(Some(selmon));
                        }
                        if self.is_visible_on_selmon(cw) {
                            self.focus(Some(cw));
                            self.restack(selmon);
                        }
                    }
                    None => {
                        let ts = self.state.mons[selmon].cur_tagset() | scratch_tag;
                        self.state.mons[selmon].set_cur_tagset(ts);
                        self.x11.spawn(&self.state.cfg.scratchpads[idx].cmd);
                    }
                }
            }
            Action::FocusStack(delta) => {
                let selmon = self.state.selmon;
                let Some(m) = self.state.mons.get(selmon) else {
                    return;
                };
                let Some(sel_win) = m.sel else {
                    return;
                };
                let Some(sel_c) = self.state.clients.get(&sel_win) else {
                    return;
                };
                if sel_c.isfullscreen && self.state.cfg.lockfullscreen {
                    return;
                }
                let visible: Vec<Window> = m
                    .clients
                    .iter()
                    .copied()
                    .filter(|cw| {
                        self.state
                            .clients
                            .get(cw)
                            .is_some_and(|c| WmState::is_client_visible(c, m))
                    })
                    .collect();
                if let Some(next_w) = pure::select_focus_stack(&visible, sel_win, delta) {
                    self.focus(Some(next_w));
                    self.restack(selmon);
                }
            }
            Action::IncNmaster(delta) => {
                let selmon = self.state.selmon;
                let num_tags = self.state.cfg.tags.len();
                let Some(m) = self.state.mons.get_mut(selmon) else {
                    return;
                };
                let new_n = (m.nmaster + delta).max(0);
                update_active_pertag(m, num_tags, |pt, slot| pt.set_nmaster(slot, new_n));
                m.nmaster = new_n;
                self.arrange(Some(selmon));
            }
            Action::SetMfact(delta) => {
                let selmon = self.state.selmon;
                let num_tags = self.state.cfg.tags.len();
                let default_mfact = self.state.cfg.mfact;
                let Some(m) = self.state.mons.get_mut(selmon) else {
                    return;
                };
                if !m.cur_layout().has_arrange() {
                    return;
                }
                let f = if delta == 0.0 {
                    default_mfact
                } else if delta < 1.0 {
                    delta + m.mfact
                } else {
                    delta - 1.0
                };
                if !f.is_finite() || !(0.05..=0.95).contains(&f) {
                    return;
                }
                update_active_pertag(m, num_tags, |pt, slot| pt.set_mfact(slot, f));
                m.mfact = f;
                self.arrange(Some(selmon));
            }
            Action::Zoom => {
                let selmon = self.state.selmon;
                let Some(m) = self.state.mons.get(selmon) else {
                    return;
                };
                if !m.cur_layout().has_arrange() {
                    return;
                }
                let Some(sel_win) = m.sel else {
                    return;
                };
                let Some(sel_c) = self.state.clients.get(&sel_win) else {
                    return;
                };
                if sel_c.isfloating {
                    return;
                }
                let tiled = self.state.next_tiled(m);
                let pop_target = match tiled.as_slice() {
                    [w1, w2, ..] => {
                        if *w1 == sel_win {
                            Some(*w2)
                        } else {
                            Some(sel_win)
                        }
                    }
                    [w1] => {
                        if *w1 == sel_win {
                            None
                        } else {
                            Some(sel_win)
                        }
                    }
                    [] => None,
                };
                if let Some(pw) = pop_target {
                    self.detach(pw, selmon);
                    self.attach(pw, selmon);
                    self.focus(Some(pw));
                    self.arrange(Some(selmon));
                }
            }
            Action::View(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let masked = t & self.state.cfg.tag_mask();
                let selmon = self.state.selmon;
                let num_tags = self.state.cfg.tags.len();
                let default_nmaster = self.state.cfg.nmaster;
                let default_mfact = self.state.cfg.mfact;
                let Some(m) = self.state.mons.get_mut(selmon) else {
                    return;
                };
                if masked == m.cur_tagset() {
                    return;
                }
                m.seltags = !m.seltags;
                if masked != 0 {
                    m.set_cur_tagset(masked);
                }
                let pt = pure::pertag_on_view(&m.pertag, t, masked, num_tags);
                let cur = pt.cur_tag;
                m.set_layouts(pt.get_sellt(cur), pt.get_lt_pair(cur));
                m.nmaster = pt.get_nmaster(cur, default_nmaster);
                m.mfact = pt.get_mfact(cur, default_mfact);
                m.pertag = pt;
                self.focus(None);
                self.arrange(Some(selmon));
            }
            Action::ToggleView(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let selmon = self.state.selmon;
                let tag_mask = self.state.cfg.tag_mask();
                let num_tags = self.state.cfg.tags.len();
                let default_nmaster = self.state.cfg.nmaster;
                let default_mfact = self.state.cfg.mfact;
                let Some(m) = self.state.mons.get_mut(selmon) else {
                    return;
                };
                let new_tagset = m.cur_tagset() ^ (t & tag_mask);
                if new_tagset == 0 {
                    return;
                }
                let pt = pure::pertag_on_toggle_view(&m.pertag, new_tagset, num_tags);
                let cur = pt.cur_tag;
                m.set_cur_tagset(new_tagset);
                m.set_layouts(pt.get_sellt(cur), pt.get_lt_pair(cur));
                m.nmaster = pt.get_nmaster(cur, default_nmaster);
                m.mfact = pt.get_mfact(cur, default_mfact);
                m.pertag = pt;
                self.focus(None);
                self.arrange(Some(selmon));
            }
            Action::Tag(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let masked = t & self.state.cfg.tag_mask();
                if masked == 0 {
                    return;
                }
                let selmon = self.state.selmon;
                if let Some(sel_win) = self.state.mons.get(selmon).and_then(|m| m.sel) {
                    if let Some(c) = self.state.clients.get_mut(&sel_win) {
                        c.tags = masked;
                    }
                    self.focus(None);
                    self.arrange(Some(selmon));
                }
            }
            Action::ToggleTag(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let selmon = self.state.selmon;
                let Some(sel_win) = self.state.mons.get(selmon).and_then(|m| m.sel) else {
                    return;
                };
                let Some(cur_tags) = self.state.clients.get(&sel_win).map(|c| c.tags) else {
                    return;
                };
                let new_tags = cur_tags ^ (t & self.state.cfg.tag_mask());
                if new_tags != 0 {
                    if let Some(c) = self.state.clients.get_mut(&sel_win) {
                        c.tags = new_tags;
                    }
                    self.focus(None);
                    self.arrange(Some(selmon));
                }
            }
            Action::KillClient => {
                let Some(sel_win) = self.state.mons.get(self.state.selmon).and_then(|m| m.sel)
                else {
                    return;
                };
                let del = self.state.wmatoms.delete;
                let sent =
                    self.send_event(sel_win, del, NO_EVENT_MASK, [del, CURRENT_TIME, 0, 0, 0]);
                if !sent {
                    self.x11.grab_server();
                    self.x11.set_error_handler_mode(ErrorHandlerMode::Dummy);
                    self.x11.set_close_down_destroy_all();
                    self.x11.kill_client(sel_win);
                    self.x11.sync(false);
                    self.x11.set_error_handler_mode(ErrorHandlerMode::Normal);
                    self.x11.ungrab_server();
                }
            }
            Action::SetLayout(kind_opt) => {
                let selmon = self.state.selmon;
                let num_tags = self.state.cfg.tags.len();
                let Some(m) = self.state.mons.get_mut(selmon) else {
                    return;
                };
                let has_sel = m.sel.is_some();
                let mut sellt = m.sellt;
                if match kind_opt {
                    None => true,
                    Some(k) => k != m.cur_layout(),
                } {
                    sellt = !sellt;
                }
                m.sellt = sellt;
                if let Some(k) = kind_opt {
                    m.set_cur_layout(k);
                }
                let cur_lt = m.cur_layout();
                update_active_pertag(m, num_tags, |pt, slot| {
                    pt.set_lt_at(slot, sellt, cur_lt);
                    pt.set_sellt(slot, sellt);
                });
                m.ltsymbol = cur_lt.symbol().to_string();
                if has_sel {
                    self.arrange(Some(selmon));
                } else {
                    self.draw_bar(selmon);
                }
            }
            Action::ToggleBar => {
                let mid = self.state.selmon;
                let Some(m) = self.state.mons.get_mut(mid) else {
                    return;
                };
                m.showbar = !m.showbar;
                self.update_bar_pos(mid);
                self.resize_bar_win(mid);
                if self.state.cfg.show_systray
                    && self.systray_to_mon(Some(mid)) == Some(mid)
                    && let Some(tw) = self.state.systray_win
                    && let Some(mon) = self.state.mons.get(mid)
                {
                    self.x11
                        .configure_window(tw, CW_Y, 0, mon.bar_y, 0, 0, 0, NONE_WIN, 0);
                }
                self.arrange(Some(mid));
            }
            Action::ToggleFloating => {
                if let Some(sel_win) = self.state.mons.get(self.state.selmon).and_then(|m| m.sel) {
                    self.toggle_floating_win(sel_win);
                }
            }
            Action::ToggleFullscr => {
                if let Some(sel_win) = self.state.mons.get(self.state.selmon).and_then(|m| m.sel)
                    && let Some(is_fs) = self.state.clients.get(&sel_win).map(|c| c.isfullscreen)
                {
                    self.set_fullscreen(sel_win, !is_fs);
                }
            }
            Action::Fullscreen => {
                let Some(m) = self.state.mons.get(self.state.selmon) else {
                    return;
                };
                if m.showbar {
                    self.state.last_layout = m.cur_layout();
                    self.run_action(Action::SetLayout(Some(LayoutKind::Monocle)), None);
                } else {
                    let prev = self.state.last_layout;
                    self.run_action(Action::SetLayout(Some(prev)), None);
                }
                self.run_action(Action::ToggleBar, None);
            }
            Action::ToggleSticky => {
                let selmon = self.state.selmon;
                if let Some(sel_win) = self.state.mons.get(selmon).and_then(|m| m.sel) {
                    if let Some(c) = self.state.clients.get_mut(&sel_win) {
                        c.issticky = !c.issticky;
                    }
                    self.arrange(Some(selmon));
                }
            }
            Action::FocusMon(dir) => {
                if self.state.mons.len() <= 1 {
                    return;
                }
                let target = self.dir_to_mon(dir);
                if target == self.state.selmon {
                    return;
                }
                let prev_sel = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
                self.unfocus(prev_sel, false);
                self.state.selmon = target;
                self.focus(None);
                self.sync_systray_after_mon_switch();
            }
            Action::TagMon(dir) => {
                if self.state.mons.len() <= 1 {
                    return;
                }
                let Some(sel_win) = self.state.mons.get(self.state.selmon).and_then(|m| m.sel)
                else {
                    return;
                };
                let target = self.dir_to_mon(dir);
                self.send_mon(sel_win, target);
            }
            Action::MoveMouse => self.move_mouse(),
            Action::ResizeMouse => self.resize_mouse(),
            Action::Quit => self.state.running = false,
            Action::Restart => {
                self.state.restarting = true;
                self.state.running = false;
            }
        }
    }
}
