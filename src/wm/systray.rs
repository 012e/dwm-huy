//! XEmbed system tray management.

use crate::pure;
use crate::types::{MonId, SystrayIcon};
use crate::x11::consts::*;
use crate::x11::{Atom, ColorSchemeId, Window, X11Backend};

use super::WindowManager;

impl<B: X11Backend> WindowManager<B> {
    pub fn win_to_systray_icon(&self, w: Window) -> Option<&SystrayIcon> {
        if !self.state.cfg.show_systray || w == NONE_WIN {
            return None;
        }
        self.state.systray_icons.iter().find(|ic| ic.win == w)
    }

    pub fn systray_to_mon(&self, m_opt: Option<MonId>) -> Option<MonId> {
        self.state.systray_to_mon(m_opt)
    }

    pub fn get_systray_width(&self) -> i32 {
        self.state.get_systray_width()
    }

    pub fn update_systray_icon_geom(&mut self, win: Window, w: i32, h: i32) {
        let bh = self.state.bh;
        for ic in &mut self.state.systray_icons {
            if ic.win == win {
                let (nw, nh) = pure::compute_systray_icon_geom(ic, bh, w, h);
                ic.w = nw;
                ic.h = nh;
            }
        }
    }

    pub fn update_systray_icon_state(&mut self, win: Window, atom: Atom) {
        if !self.state.cfg.show_systray || atom != self.state.xatoms.xembed_info {
            return;
        }
        let Some(was_mapped) = self
            .state
            .systray_icons
            .iter()
            .find(|ic| ic.win == win)
            .map(|ic| ic.mapped)
        else {
            return;
        };
        let Some(flags) = self
            .x11
            .get_xembed_info_flags(win, self.state.xatoms.xembed_info)
        else {
            return;
        };
        let Some(tray_win) = self.state.systray_win else {
            return;
        };
        if (flags & XEMBED_MAPPED) != 0 && !was_mapped {
            for ic in &mut self.state.systray_icons {
                if ic.win == win {
                    ic.mapped = true;
                }
            }
            self.x11.map_raised(win);
            self.set_client_state(win, NORMAL_STATE);
            self.send_event(
                win,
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
        } else if (flags & XEMBED_MAPPED) == 0 && was_mapped {
            for ic in &mut self.state.systray_icons {
                if ic.win == win {
                    ic.mapped = false;
                }
            }
            self.x11.unmap_window(win);
            self.set_client_state(win, WITHDRAWN_STATE);
            self.send_event(
                win,
                self.state.xatoms.xembed,
                STRUCTURE_NOTIFY_MASK,
                [
                    CURRENT_TIME,
                    XEMBED_WINDOW_DEACTIVATE,
                    0,
                    tray_win,
                    XEMBED_EMBEDDED_VERSION,
                ],
            );
        }
    }

    pub fn remove_systray_icon(&mut self, win: Window) {
        if !self.state.cfg.show_systray {
            return;
        }
        self.state.systray_icons.retain(|ic| ic.win != win);
    }

    pub(super) fn dock_systray_icon(&mut self, icon_win: Window) {
        if icon_win == NONE_WIN || self.win_to_systray_icon(icon_win).is_some() {
            return;
        }
        let Some(tray_win) = self.state.systray_win else {
            return;
        };
        let root = self.x11.root();
        if icon_win == tray_win
            || icon_win == root
            || icon_win == self.state.wmcheckwin
            || self.state.clients.contains_key(&icon_win)
            || self.state.mons.iter().any(|m| m.barwin == icon_win)
        {
            return;
        }
        let tray_mon = self.systray_to_mon(None).unwrap_or(self.state.selmon);
        let (ww, wh) = match self.x11.get_window_attributes(icon_win) {
            Some(wa) => (wa.width, wa.height),
            None => (self.state.bh, self.state.bh),
        };
        let mut icon = SystrayIcon::new(icon_win, tray_mon, ww, wh);
        let sh = self.x11.get_wm_normal_hints(icon_win);
        pure::apply_normal_hints_to_systray_icon(&mut icon, &sh);
        self.state.systray_icons.insert(0, icon);
        self.update_systray_icon_geom(icon_win, ww, wh);
        self.x11.add_to_save_set(icon_win);
        self.x11.select_input(
            icon_win,
            STRUCTURE_NOTIFY_MASK | PROPERTY_CHANGE_MASK | RESIZE_REDIRECT_MASK,
        );
        self.x11.reparent_window(icon_win, tray_win, 0, 0);
        self.x11
            .change_window_back_pixel_scheme(icon_win, ColorSchemeId::Norm);
        let xembed = self.state.xatoms.xembed;
        for msg in [
            XEMBED_EMBEDDED_NOTIFY,
            XEMBED_FOCUS_IN,
            XEMBED_WINDOW_ACTIVATE,
            XEMBED_MODALITY_ON,
        ] {
            self.send_event(
                icon_win,
                xembed,
                STRUCTURE_NOTIFY_MASK,
                [CURRENT_TIME, msg, 0, tray_win, XEMBED_EMBEDDED_VERSION],
            );
        }
        self.x11.sync(false);
        self.draw_bar(tray_mon);
        self.update_systray();
        self.set_client_state(icon_win, NORMAL_STATE);
    }

    pub fn update_systray(&mut self) {
        if !self.state.cfg.show_systray {
            return;
        }
        let Some(mid) = self.systray_to_mon(None) else {
            return;
        };
        let Some((mx, mw, bar_y, barwin)) = self
            .state
            .mons
            .get(mid)
            .map(|m| (m.mx, m.mw, m.bar_y, m.barwin))
        else {
            return;
        };
        let mut x = mx + mw;
        if self.state.cfg.systray_on_left {
            let st_w = self.x11.drw_text_width(&self.state.stext) as i32 + self.state.lrpad;
            let sw = st_w - self.state.lrpad + self.state.cfg.systray_spacing;
            x -= sw + self.state.lrpad / 2;
        }

        let bh = self.state.bh;
        let tray_win = match self.state.systray_win {
            Some(tw) => tw,
            None => {
                let root = self.x11.root();
                let sel_bg = self.x11.scheme_bg_pixel(ColorSchemeId::Sel);
                let tw = self.x11.create_simple_window(
                    root,
                    x,
                    bar_y,
                    1,
                    bh.max(1) as u32,
                    0,
                    0,
                    sel_bg,
                );
                self.x11.change_prop_cardinal(
                    tw,
                    self.state.netatoms.system_tray_orientation,
                    self.state.netatoms.system_tray_orientation_horz,
                );
                self.x11.change_window_systray_attrs(
                    tw,
                    BUTTON_PRESS_MASK | EXPOSURE_MASK | SUBSTRUCTURE_NOTIFY_MASK,
                    true,
                    ColorSchemeId::Norm,
                );
                self.x11.map_raised(tw);
                self.x11
                    .set_selection_owner(self.state.netatoms.system_tray, tw);
                let owner = self
                    .x11
                    .get_selection_owner(self.state.netatoms.system_tray);
                if owner == tw {
                    self.send_event(
                        root,
                        self.state.xatoms.manager,
                        STRUCTURE_NOTIFY_MASK,
                        [CURRENT_TIME, self.state.netatoms.system_tray, tw, 0, 0],
                    );
                    self.state.systray_win = Some(tw);
                    tw
                } else {
                    eprintln!("dwm: unable to obtain system tray.");
                    self.x11.destroy_window(tw);
                    return;
                }
            }
        };

        let spacing = self.state.cfg.systray_spacing;
        let mut w = 0i32;
        for ic in &mut self.state.systray_icons {
            ic.mon = mid;
            if ic.mapped {
                self.x11
                    .change_window_back_pixel_scheme(ic.win, ColorSchemeId::Norm);
                self.x11.map_raised(ic.win);
                w += spacing;
                ic.x = w;
                self.x11.move_resize_window(
                    ic.win,
                    ic.x,
                    0,
                    ic.w.max(1) as u32,
                    ic.h.max(1) as u32,
                );
                w += ic.w;
            }
        }

        let final_w = if w != 0 { w + spacing } else { 1 };
        x -= final_w;
        self.x11
            .move_resize_window(tray_win, x, bar_y, final_w.max(1) as u32, bh.max(1) as u32);
        let mask = if barwin != NONE_WIN {
            CW_X | CW_Y | CW_WIDTH | CW_HEIGHT | CW_SIBLING | CW_STACK_MODE
        } else {
            CW_X | CW_Y | CW_WIDTH | CW_HEIGHT
        };
        self.x11
            .configure_window(tray_win, mask, x, bar_y, final_w, bh, 0, barwin, ABOVE);
        self.x11.map_window(tray_win);
        self.x11.fill_systray_bg(
            tray_win,
            final_w.max(1) as u32,
            bh.max(1) as u32,
            ColorSchemeId::Norm,
        );
        self.x11.sync(false);
    }

    pub(super) fn sync_systray_after_mon_switch(&mut self) {
        if self.state.cfg.show_systray && self.state.cfg.systray_pinning == 0 {
            self.update_systray();
        }
    }
}
