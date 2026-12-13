//! Interactive pointer drag move and resize loops.

use crate::pure;
use crate::x11::consts::*;
use crate::x11::{CursorKind, Time, Window, X11Backend, XEvent};

use super::WindowManager;

impl<B: X11Backend> WindowManager<B> {
    fn finish_drag_monitor_switch(&mut self, win: Window) {
        let Some((x, y, w, h)) = self.state.clients.get(&win).map(|c| (c.x, c.y, c.w, c.h)) else {
            return;
        };
        let target_mon = self.rect_to_mon(x, y, w, h);
        if target_mon != self.state.selmon {
            self.send_mon(win, target_mon);
            let old_sel = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
            self.unfocus(old_sel, false);
            self.state.selmon = target_mon;
            self.focus(None);
            self.sync_systray_after_mon_switch();
        }
    }

    pub(super) fn move_mouse(&mut self) {
        let selmon = self.state.selmon;
        let Some(sel_win) = self.state.mons.get(selmon).and_then(|m| m.sel) else {
            return;
        };
        let Some((ocx, ocy, is_fs)) = self
            .state
            .clients
            .get(&sel_win)
            .map(|c| (c.x, c.y, c.isfullscreen))
        else {
            return;
        };
        if is_fs {
            return;
        }
        self.restack(selmon);
        let root = self.x11.root();
        if !self.x11.grab_pointer(root, MOUSE_MASK, CursorKind::Move) {
            return;
        }
        let Some((px, py)) = self.x11.query_pointer(root) else {
            self.x11.ungrab_pointer();
            return;
        };
        let mut last_time: Time = 0;
        let mask = MOUSE_MASK | EXPOSURE_MASK | SUBSTRUCTURE_REDIRECT_MASK;
        while let Some(ev) = self.x11.mask_event(mask) {
            match ev {
                XEvent::ButtonRelease { .. } => break,
                XEvent::ConfigureRequest { .. }
                | XEvent::Expose { .. }
                | XEvent::MapRequest { .. } => self.handle_event(ev),
                XEvent::MotionNotify {
                    x: mx,
                    y: my,
                    time: t,
                    ..
                } => {
                    if pure::should_throttle_motion(last_time, t, self.state.cfg.refreshrate) {
                        continue;
                    }
                    last_time = t;
                    let Some((nx, ny, lt_has_arrange, should_float)) = (|| {
                        let c = self.state.clients.get(&sel_win)?;
                        let sm = self.state.mons.get(self.state.selmon)?;
                        let snap = self.state.cfg.snap;
                        let mut nx = ocx + (mx - px);
                        let mut ny = ocy + (my - py);
                        let bw = c.effective_border_width();
                        let cw = pure::client_width(c.w, bw);
                        let ch = pure::client_height(c.h, bw);
                        if (sm.wx - nx).abs() < snap {
                            nx = sm.wx;
                        } else if ((sm.wx + sm.ww) - (nx + cw)).abs() < snap {
                            nx = sm.wx + sm.ww - cw;
                        }
                        if (sm.wy - ny).abs() < snap {
                            ny = sm.wy;
                        } else if ((sm.wy + sm.wh) - (ny + ch)).abs() < snap {
                            ny = sm.wy + sm.wh - ch;
                        }
                        let lt_has_arrange = sm.cur_layout().has_arrange();
                        let should_float = !c.isfloating
                            && lt_has_arrange
                            && ((nx - c.x).abs() > snap || (ny - c.y).abs() > snap);
                        Some((nx, ny, lt_has_arrange, should_float))
                    })() else {
                        break;
                    };
                    if should_float {
                        self.toggle_floating_win(sel_win);
                    }
                    let Some((is_floating, cw, ch)) = self
                        .state
                        .clients
                        .get(&sel_win)
                        .map(|c| (c.isfloating, c.w, c.h))
                    else {
                        break;
                    };
                    if !lt_has_arrange || is_floating {
                        self.resize(sel_win, nx, ny, cw, ch, true);
                    }
                }
                _ => {}
            }
        }
        self.x11.ungrab_pointer();
        self.finish_drag_monitor_switch(sel_win);
    }

    pub(super) fn resize_mouse(&mut self) {
        let selmon = self.state.selmon;
        let Some(sel_win) = self.state.mons.get(selmon).and_then(|m| m.sel) else {
            return;
        };
        let Some((ocx, ocy, ow, oh, bw0, is_fs)) = self.state.clients.get(&sel_win).map(|c| {
            (
                c.x,
                c.y,
                c.w,
                c.h,
                c.effective_border_width(),
                c.isfullscreen,
            )
        }) else {
            return;
        };
        if is_fs {
            return;
        }
        self.restack(selmon);
        let root = self.x11.root();
        if !self.x11.grab_pointer(root, MOUSE_MASK, CursorKind::Resize) {
            return;
        }
        self.x11.warp_pointer(sel_win, ow + bw0 - 1, oh + bw0 - 1);
        let mut last_time: Time = 0;
        let mask = MOUSE_MASK | EXPOSURE_MASK | SUBSTRUCTURE_REDIRECT_MASK;
        while let Some(ev) = self.x11.mask_event(mask) {
            match ev {
                XEvent::ButtonRelease { .. } => break,
                XEvent::ConfigureRequest { .. }
                | XEvent::Expose { .. }
                | XEvent::MapRequest { .. } => self.handle_event(ev),
                XEvent::MotionNotify {
                    x: mx,
                    y: my,
                    time: t,
                    ..
                } => {
                    if pure::should_throttle_motion(last_time, t, self.state.cfg.refreshrate) {
                        continue;
                    }
                    last_time = t;
                    let Some((nw, nh, lt_has_arrange, should_float)) = (|| {
                        let c = self.state.clients.get(&sel_win)?;
                        let sm = self.state.mons.get(self.state.selmon)?;
                        let cm = self.state.mons.get(c.mon)?;
                        let snap = self.state.cfg.snap;
                        let bw = c.effective_border_width();
                        let nw = (mx - ocx - 2 * bw + 1).max(1);
                        let nh = (my - ocy - 2 * bw + 1).max(1);
                        let lt_has_arrange = sm.cur_layout().has_arrange();
                        let should_float = cm.wx + nw >= sm.wx
                            && cm.wx + nw <= sm.wx + sm.ww
                            && cm.wy + nh >= sm.wy
                            && cm.wy + nh <= sm.wy + sm.wh
                            && !c.isfloating
                            && lt_has_arrange
                            && ((nw - c.w).abs() > snap || (nh - c.h).abs() > snap);
                        Some((nw, nh, lt_has_arrange, should_float))
                    })() else {
                        break;
                    };
                    if should_float {
                        self.toggle_floating_win(sel_win);
                    }
                    let Some((is_floating, cx, cy)) = self
                        .state
                        .clients
                        .get(&sel_win)
                        .map(|c| (c.isfloating, c.x, c.y))
                    else {
                        break;
                    };
                    if !lt_has_arrange || is_floating {
                        self.resize(sel_win, cx, cy, nw, nh, true);
                    }
                }
                _ => {}
            }
        }
        if let Some((cw, ch, bw_end)) = self
            .state
            .clients
            .get(&sel_win)
            .map(|c| (c.w, c.h, c.effective_border_width()))
        {
            self.x11
                .warp_pointer(sel_win, cw + bw_end - 1, ch + bw_end - 1);
        }
        self.x11.ungrab_pointer();
        self.x11.drain_enter_notify();
        self.finish_drag_monitor_switch(sel_win);
    }
}
