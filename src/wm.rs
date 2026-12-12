//! Core window manager state machine (`dwm.c` / `Dwm/Core.lean` port).
//!
//! Generic over [`X11Backend`] so production runs against Xlib/Xft/Xinerama while
//! unit tests can drive every code path deterministically via [`crate::x11::mock::MockBackend`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::autostart::{self, AutostartHandle};
use crate::bar::{BarCollector, BarConfig, SystemBarDataSource};
use crate::config::Config;
use crate::pure;
use crate::types::{
    Action, ClickTarget, Client, LayoutKind, MonId, Monitor, NetAtoms, Pertag, WmAtoms, XAtoms,
};
use crate::util;
use crate::x11::consts::*;
use crate::x11::{
    Atom, ColorSchemeId, CursorKind, ErrorHandlerMode, NextEvent, Time, Window, WindowAttributes,
    X11Backend, XEvent,
};

/// Create an initialized [`Monitor`] with per-tag defaults from `cfg`.
pub fn create_mon(id: MonId, num: i32, cfg: &Config) -> Monitor {
    let num_regular = cfg.tags.len();
    let nmasters = vec![cfg.nmaster; num_regular + 1];
    let mfacts = vec![cfg.mfact; num_regular + 1];
    let sellts = vec![false; num_regular + 1];
    let showbars = vec![cfg.showbar; num_regular + 1];
    let mut ltidxs = Vec::with_capacity(num_regular + 1);
    for i in 0..=num_regular {
        let lt0 = if i >= 1 {
            cfg.taglayouts
                .get(i - 1)
                .copied()
                .unwrap_or(LayoutKind::Tile)
        } else {
            LayoutKind::Tile
        };
        ltidxs.push((lt0, LayoutKind::Floating));
    }
    let pertag = Pertag {
        cur_tag: 1,
        prev_tag: 1,
        nmasters,
        mfacts,
        sellts,
        ltidxs,
        showbars,
    };
    let (init_lt0, init_lt1) = pertag.get_lt_pair(1);
    Monitor {
        id,
        num,
        ltsymbol: init_lt0.symbol().to_string(),
        mfact: cfg.mfact,
        nmaster: cfg.nmaster,
        bar_y: 0,
        mx: 0,
        my: 0,
        mw: 0,
        mh: 0,
        wx: 0,
        wy: 0,
        ww: 0,
        wh: 0,
        seltags: false,
        sellt: false,
        tagset0: 1,
        tagset1: 1,
        showbar: cfg.showbar,
        topbar: cfg.topbar,
        clients: Vec::new(),
        sel: None,
        stack: Vec::new(),
        barwin: NONE_WIN,
        lt0: init_lt0,
        lt1: init_lt1,
        pertag,
    }
}

/// Complete dynamic window manager instance.
pub struct WindowManager<B: X11Backend> {
    pub x11: B,
    pub cfg: Config,
    pub wmcheckwin: Window,
    pub sw: i32,
    pub sh: i32,
    pub bh: i32,
    pub lrpad: i32,
    pub running: bool,
    pub numlockmask: u32,
    pub stext: String,
    pub wmatoms: WmAtoms,
    pub netatoms: NetAtoms,
    pub xatoms: XAtoms,
    pub mons: Vec<Monitor>,
    pub selmon: MonId,
    pub clients: HashMap<Window, Client>,
    pub systray_win: Option<Window>,
    pub systray_icons: Vec<Client>,
    pub last_motion_mon: Option<MonId>,
    pub last_layout: LayoutKind,
    pub autostart_handle: Option<AutostartHandle>,
    bar_collector: Option<BarCollector<SystemBarDataSource>>,
    bar_buf: String,
    next_bar_tick: Option<Instant>,
}

impl<B: X11Backend> WindowManager<B> {
    /// Initialize atoms, EWMH root properties, monitors, bars, systray, key grabs, and focus.
    pub fn new(mut x11: B, cfg: Config) -> Self {
        let screen = x11.screen();
        let root = x11.root();
        let sw = x11.display_width().max(1);
        let sh = x11.display_height().max(1);
        let font_h = x11.primary_font_height().max(1);
        let lrpad = font_h;
        let bh = font_h + 2;

        let systray_atom_name = format!("_NET_SYSTEM_TRAY_S{screen}");
        let atoms = x11.intern_atoms(
            &[
                "UTF8_STRING",
                "WM_PROTOCOLS",
                "WM_DELETE_WINDOW",
                "WM_STATE",
                "WM_TAKE_FOCUS",
                "_NET_SUPPORTED",
                "_NET_WM_NAME",
                "_NET_WM_STATE",
                "_NET_SUPPORTING_WM_CHECK",
                &systray_atom_name,
                "_NET_SYSTEM_TRAY_OPCODE",
                "_NET_SYSTEM_TRAY_ORIENTATION",
                "_NET_SYSTEM_TRAY_ORIENTATION_HORZ",
                "_NET_WM_STATE_FULLSCREEN",
                "_NET_ACTIVE_WINDOW",
                "_NET_WM_WINDOW_TYPE",
                "_NET_WM_WINDOW_TYPE_DIALOG",
                "_NET_CLIENT_LIST",
                "MANAGER",
                "_XEMBED",
                "_XEMBED_INFO",
            ],
            false,
        );
        let utf8string = atoms[0];
        let wmatoms = WmAtoms {
            protocols: atoms[1],
            delete: atoms[2],
            state: atoms[3],
            take_focus: atoms[4],
        };
        let netatoms = NetAtoms {
            supported: atoms[5],
            wm_name: atoms[6],
            wm_state: atoms[7],
            wm_check: atoms[8],
            system_tray: atoms[9],
            system_tray_op: atoms[10],
            system_tray_orientation: atoms[11],
            system_tray_orientation_horz: atoms[12],
            wm_fullscreen: atoms[13],
            active_window: atoms[14],
            wm_window_type: atoms[15],
            wm_window_type_dialog: atoms[16],
            client_list: atoms[17],
        };
        let xatoms = XAtoms {
            manager: atoms[18],
            xembed: atoms[19],
            xembed_info: atoms[20],
        };

        let wmcheckwin = x11.create_simple_window(root, 0, 0, 1, 1, 0, 0, 0);
        x11.change_prop_window(wmcheckwin, netatoms.wm_check, false, wmcheckwin);
        x11.change_prop_string(wmcheckwin, netatoms.wm_name, utf8string, "dwm");
        x11.change_prop_window(root, netatoms.wm_check, false, wmcheckwin);

        let supported_atoms = [
            netatoms.supported,
            netatoms.wm_name,
            netatoms.wm_state,
            netatoms.wm_check,
            netatoms.system_tray,
            netatoms.system_tray_op,
            netatoms.system_tray_orientation,
            netatoms.system_tray_orientation_horz,
            netatoms.wm_fullscreen,
            netatoms.active_window,
            netatoms.wm_window_type,
            netatoms.wm_window_type_dialog,
            netatoms.client_list,
        ];
        x11.change_prop_atoms(root, netatoms.supported, false, &supported_atoms);
        x11.delete_property(root, netatoms.client_list);

        let root_mask = SUBSTRUCTURE_REDIRECT_MASK
            | SUBSTRUCTURE_NOTIFY_MASK
            | BUTTON_PRESS_MASK
            | POINTER_MOTION_MASK
            | ENTER_WINDOW_MASK
            | LEAVE_WINDOW_MASK
            | STRUCTURE_NOTIFY_MASK
            | PROPERTY_CHANGE_MASK;
        x11.change_window_root_attrs(root, root_mask, CursorKind::Normal);

        let init_mon = create_mon(0, 0, &cfg);
        let mut wm = Self {
            x11,
            cfg,
            wmcheckwin,
            sw,
            sh,
            bh,
            lrpad,
            running: true,
            numlockmask: 0,
            stext: format!("dwm-{}", util::VERSION),
            wmatoms,
            netatoms,
            xatoms,
            mons: vec![init_mon],
            selmon: 0,
            clients: HashMap::new(),
            systray_win: None,
            systray_icons: Vec::new(),
            last_motion_mon: None,
            last_layout: LayoutKind::Tile,
            autostart_handle: None,
            bar_collector: None,
            bar_buf: String::new(),
            next_bar_tick: None,
        };

        wm.update_geom();
        wm.update_bars();
        wm.stext = wm
            .x11
            .get_text_prop(root, XA_WM_NAME)
            .unwrap_or_else(|| format!("dwm-{}", util::VERSION));
        wm.update_systray();
        wm.grab_keys();
        wm.focus(None);
        wm
    }

    fn text_w(&mut self, s: &str) -> i32 {
        self.x11.drw_text_width(s) as i32 + self.lrpad
    }

    fn is_client_visible(c: &Client, m: &Monitor) -> bool {
        pure::is_visible(c.tags, m.cur_tagset(), c.issticky)
    }

    fn attach(&mut self, w: Window, mon_id: MonId) {
        if let Some(m) = self.mons.get_mut(mon_id) {
            m.clients.insert(0, w);
        }
    }

    fn attach_stack(&mut self, w: Window, mon_id: MonId) {
        if let Some(m) = self.mons.get_mut(mon_id) {
            m.stack.insert(0, w);
        }
    }

    fn detach(&mut self, w: Window, mon_id: MonId) {
        if let Some(m) = self.mons.get_mut(mon_id) {
            m.clients.retain(|&cw| cw != w);
        }
    }

    fn detach_stack(&mut self, w: Window, mon_id: MonId) {
        let Some(m) = self.mons.get_mut(mon_id) else {
            return;
        };
        m.stack.retain(|&sw| sw != w);
        if m.sel == Some(w) {
            let cur_ts = m.cur_tagset();
            m.sel = m.stack.iter().copied().find(|sw| {
                self.clients
                    .get(sw)
                    .is_some_and(|c| pure::is_visible(c.tags, cur_ts, c.issticky))
            });
        }
    }

    fn next_tiled(&self, mon: &Monitor) -> Vec<Window> {
        let cur_ts = mon.cur_tagset();
        mon.clients
            .iter()
            .copied()
            .filter(|w| {
                self.clients
                    .get(w)
                    .is_some_and(|c| !c.isfloating && pure::is_visible(c.tags, cur_ts, c.issticky))
            })
            .collect()
    }

    pub fn win_to_systray_icon(&self, w: Window) -> Option<&Client> {
        if !self.cfg.show_systray || w == NONE_WIN {
            return None;
        }
        self.systray_icons.iter().find(|ic| ic.win == w)
    }

    pub fn win_to_mon(&mut self, w: Window) -> MonId {
        let root = self.x11.root();
        if w == root
            && let Some((rx, ry)) = self.x11.query_pointer(root)
        {
            return self.rect_to_mon(rx, ry, 1, 1);
        }
        for m in &self.mons {
            if w == m.barwin {
                return m.id;
            }
        }
        if let Some(c) = self.clients.get(&w) {
            return c.mon;
        }
        self.selmon
    }

    pub fn rect_to_mon(&self, x: i32, y: i32, w: i32, h: i32) -> MonId {
        let rects: Vec<(i32, i32, i32, i32)> =
            self.mons.iter().map(|m| (m.mx, m.my, m.mw, m.mh)).collect();
        pure::rect_to_mon_idx(&rects, self.selmon, x, y, w, h)
    }

    pub fn dir_to_mon(&self, dir: i32) -> MonId {
        pure::dir_to_mon_idx(self.mons.len(), self.selmon, dir)
    }

    pub fn systray_to_mon(&self, m_opt: Option<MonId>) -> Option<MonId> {
        if self.mons.is_empty() {
            return None;
        }
        if self.cfg.systray_pinning == 0 {
            return match m_opt {
                None => Some(self.selmon),
                Some(mid) if mid == self.selmon => Some(mid),
                Some(_) => None,
            };
        }
        Some(pure::systray_to_mon_idx(
            self.mons.len(),
            self.selmon,
            self.cfg.systray_pinning,
            self.cfg.systray_pinning_fail_first,
        ))
    }

    pub fn get_systray_width(&self) -> i32 {
        let widths: Vec<i32> = self
            .systray_icons
            .iter()
            .filter(|ic| ic.tags != 0)
            .map(|ic| ic.w)
            .collect();
        pure::compute_systray_width(&widths, self.cfg.systray_spacing, self.cfg.show_systray)
    }

    pub fn update_bar_pos(&mut self, mon_id: MonId) {
        let bh = self.bh;
        if let Some(m) = self.mons.get_mut(mon_id) {
            let (wy, wh, bar_y) = pure::compute_bar_pos(m.my, m.mh, bh, m.showbar, m.topbar);
            m.wy = wy;
            m.wh = wh;
            m.bar_y = bar_y;
        }
    }

    pub fn resize_bar_win(&mut self, mon_id: MonId) {
        let Some(m) = self.mons.get(mon_id) else {
            return;
        };
        let barwin = m.barwin;
        if barwin == NONE_WIN {
            return;
        }
        let wx = m.wx;
        let bar_y = m.bar_y;
        let mut w = m.ww;
        if self.cfg.show_systray
            && self.systray_to_mon(Some(mon_id)) == Some(mon_id)
            && !self.cfg.systray_on_left
        {
            w -= self.get_systray_width();
        }
        let rw = w.max(1) as u32;
        self.x11
            .move_resize_window(barwin, wx, bar_y, rw, self.bh.max(1) as u32);
    }

    fn actual_border_width(&self, c: &Client) -> i32 {
        let bw_init = c.effective_border_width();
        let Some(m) = self.mons.get(c.mon) else {
            return bw_init;
        };
        if !m.clients.contains(&c.win) {
            return bw_init;
        }
        let tiled = self.next_tiled(m);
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

    fn configure_with_bw(&mut self, c: &Client, bw: i32) {
        self.x11.send_configure_event(c.win, c.x, c.y, c.w, c.h, bw);
    }

    fn configure(&mut self, c: &Client) {
        let bw = self.actual_border_width(c);
        self.configure_with_bw(c, bw);
    }

    fn read_size_hints(&mut self, win: Window, mut c: Client) -> Client {
        let sh = self.x11.get_wm_normal_hints(win);
        pure::apply_normal_hints(&mut c, &sh);
        c
    }

    pub fn update_size_hints(&mut self, win: Window) {
        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        let c_updated = self.read_size_hints(win, c);
        self.clients.insert(win, c_updated);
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
        let need_refresh = match self.clients.get(&win) {
            Some(c) => match self.mons.get(c.mon) {
                Some(m) => {
                    !c.hintsvalid
                        && (self.cfg.resizehints || c.isfloating || !m.cur_layout().has_arrange())
                }
                None => return (false, x, y, w, h),
            },
            None => return (false, x, y, w, h),
        };
        if need_refresh {
            self.update_size_hints(win);
        }
        let Some(c) = self.clients.get(&win) else {
            return (false, x, y, w, h);
        };
        let Some(m) = self.mons.get(c.mon) else {
            return (false, x, y, w, h);
        };
        pure::apply_size_hints_pure(
            c,
            m,
            self.sw,
            self.sh,
            self.bh,
            self.cfg.resizehints,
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
        let Some(c0) = self.clients.get(&win) else {
            return;
        };
        let Some(m) = self.mons.get(c0.mon) else {
            return;
        };
        let bw_init = c0.effective_border_width();
        let tiled = self.next_tiled(m);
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
        if let Some(c) = self.clients.get_mut(&win) {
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
        if let Some(c1) = self.clients.get(&win).cloned() {
            self.configure_with_bw(&c1, rbw);
        }
        self.x11.sync(false);
    }

    pub fn resize(&mut self, win: Window, x: i32, y: i32, w: i32, h: i32, interact: bool) {
        let (changed, nx, ny, nw, nh) = self.apply_size_hints(win, x, y, w, h, interact);
        let need_resize = if changed {
            true
        } else if let Some(c) = self.clients.get(&win)
            && let Some(m) = self.mons.get(c.mon)
        {
            let bw_init = c.effective_border_width();
            let is_single_tiled = self.next_tiled(m).as_slice() == [win];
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

    pub fn draw_bar(&mut self, mon_id: MonId) {
        let Some(m_snap) = self.mons.get(mon_id).cloned() else {
            return;
        };
        if !m_snap.showbar {
            return;
        }
        let mut stw = 0;
        if self.cfg.show_systray
            && self.systray_to_mon(Some(mon_id)) == Some(mon_id)
            && !self.cfg.systray_on_left
        {
            stw = self.get_systray_width();
        }

        let mut tw = 0;
        if mon_id == self.selmon {
            self.x11.drw_set_scheme(ColorSchemeId::Norm);
            let stext = self.stext.clone();
            let st_w = self.text_w(&stext);
            tw = st_w - self.lrpad / 2 + 2;
            self.x11.drw_text(
                m_snap.ww - tw - stw,
                0,
                tw.max(0) as u32,
                self.bh.max(0) as u32,
                (self.lrpad / 2 - 2).max(0) as u32,
                &stext,
                false,
            );
        }

        self.resize_bar_win(mon_id);

        let mut occ = 0u32;
        let mut urg = 0u32;
        for &cw in &m_snap.clients {
            if let Some(c) = self.clients.get(&cw) {
                if c.tags != 255 {
                    occ |= c.tags;
                }
                if c.isurgent {
                    urg |= c.tags;
                }
            }
        }

        let sel_win = self.mons.get(self.selmon).and_then(|sm| sm.sel);
        let cur_ts = m_snap.cur_tagset();
        let mut x = 0i32;

        for i in 0..self.cfg.tags.len() {
            let bit = 1u32 << (i as u32);
            if (occ & bit) == 0 && (cur_ts & bit) == 0 {
                continue;
            }
            let tag_name = self.cfg.tags[i].clone();
            let w = self.text_w(&tag_name);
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
                self.bh.max(0) as u32,
                (self.lrpad / 2).max(0) as u32,
                &tag_name,
                is_urg,
            );
            let mut indn = 0i32;
            for &cw in &m_snap.clients {
                if let Some(c) = self.clients.get(&cw)
                    && (c.tags & bit) != 0
                {
                    let ind_w = if sel_win == Some(c.win) { 6 } else { 1 };
                    self.x11.drw_rect(x, 1 + indn * 2, ind_w, 1, true, is_urg);
                    indn += 1;
                }
            }
            x += w;
        }

        let mut ltsym = m_snap.ltsymbol.clone();
        if m_snap.cur_layout() == LayoutKind::Monocle {
            let tiled = self.next_tiled(&m_snap);
            let top_tiled = m_snap
                .stack
                .iter()
                .copied()
                .find(|sw| tiled.contains(sw));
            ltsym = pure::compute_monocle_label(&tiled, top_tiled);
            if let Some(m) = self.mons.get_mut(mon_id) {
                m.ltsymbol = ltsym.clone();
            }
        }

        let lt_w = self.text_w(&ltsym);
        self.x11.drw_set_scheme(ColorSchemeId::Norm);
        x = self.x11.drw_text(
            x,
            0,
            lt_w.max(0) as u32,
            self.bh.max(0) as u32,
            (self.lrpad / 2).max(0) as u32,
            &ltsym,
            false,
        );

        let rem_w = m_snap.ww - tw - stw - x;
        if rem_w > self.bh {
            let font_h = self.x11.primary_font_height().max(1);
            let boxs = font_h / 9;
            let boxw = font_h / 6 + 2;
            if let Some(sel_c) = m_snap.sel.and_then(|w| self.clients.get(&w)).cloned() {
                self.x11.drw_set_scheme(if mon_id == self.selmon {
                    ColorSchemeId::Sel
                } else {
                    ColorSchemeId::Norm
                });
                self.x11.drw_text(
                    x,
                    0,
                    rem_w.max(0) as u32,
                    self.bh.max(0) as u32,
                    (self.lrpad / 2).max(0) as u32,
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
                    let (bbx, bby) = self.cfg.sticky_icon_bb;
                    let sh = if bbx != 0 { boxw * bby / bbx } else { boxw };
                    let filled = (sel_c.tags & cur_ts) != 0;
                    let pts = self.cfg.sticky_icon.clone();
                    self.x11
                        .drw_polygon(x + boxs, sy, bbx, bby, boxw, sh, &pts, NONCONVEX, filled);
                }
            } else {
                self.x11.drw_set_scheme(ColorSchemeId::Norm);
                self.x11.drw_rect(x, 0, rem_w, self.bh, true, true);
            }
        }

        if m_snap.ww > stw && m_snap.barwin != NONE_WIN {
            self.x11
                .drw_map(m_snap.barwin, 0, 0, m_snap.ww - stw, self.bh);
        }
    }

    pub fn draw_bars(&mut self) {
        for mid in 0..self.mons.len() {
            self.draw_bar(mid);
        }
    }

    pub fn restack(&mut self, mon_id: MonId) {
        self.draw_bar(mon_id);
        let Some(m) = self.mons.get(mon_id).cloned() else {
            return;
        };
        let Some(sel_win) = m.sel else {
            return;
        };
        let Some(sel_c) = self.clients.get(&sel_win).cloned() else {
            return;
        };
        if sel_c.isfloating || !m.cur_layout().has_arrange() {
            self.x11.raise_window(sel_win);
        }
        if m.cur_layout().has_arrange() && m.barwin != NONE_WIN {
            let mut sibling = m.barwin;
            for &sw in &m.stack {
                if let Some(c) = self.clients.get(&sw)
                    && !c.isfloating
                    && Self::is_client_visible(c, &m)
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

    fn show_hide_slice(&mut self, wins: &[Window], mon: &Monitor) {
        let Some((&w, rest)) = wins.split_first() else {
            return;
        };
        let Some(c) = self.clients.get(&w).cloned() else {
            self.show_hide_slice(rest, mon);
            return;
        };
        if Self::is_client_visible(&c, mon) {
            let mut cx = c.x;
            let mut cy = c.y;
            let bw = c.effective_border_width();
            if (c.tags & self.cfg.sp_tag_mask()) != 0 && c.isfloating {
                cx = mon.wx + (mon.ww / 2 - pure::client_width(c.w, bw) / 2);
                cy = mon.wy + (mon.wh / 2 - pure::client_height(c.h, bw) / 2);
                if let Some(cl) = self.clients.get_mut(&w) {
                    cl.x = cx;
                    cl.y = cy;
                }
            }
            self.x11.move_window(w, cx, cy);
            if (!mon.cur_layout().has_arrange() || c.isfloating) && !c.isfullscreen {
                self.resize(w, cx, cy, c.w, c.h, false);
            }
            self.show_hide_slice(rest, mon);
        } else {
            self.show_hide_slice(rest, mon);
            let bw = c.effective_border_width();
            self.x11
                .move_window(w, pure::client_width(c.w, bw).saturating_mul(-2), c.y);
        }
    }

    pub fn tile_mon(&mut self, mon_id: MonId) {
        let Some(m) = self.mons.get(mon_id).cloned() else {
            return;
        };
        let tiled = self.next_tiled(&m);
        let n = tiled.len() as i32;
        if n == 0 {
            return;
        }
        let mw = if n > m.nmaster {
            if m.nmaster > 0 {
                util::float_to_nonneg_int(m.ww as f64 * m.mfact)
            } else {
                0
            }
        } else {
            m.ww
        };
        let mut my = 0i32;
        let mut ty = 0i32;
        for (idx_u, &w) in tiled.iter().enumerate() {
            let idx = idx_u as i32;
            let Some(c_bw) = self.clients.get(&w).map(|c| c.bw) else {
                continue;
            };
            if idx < m.nmaster {
                let denom = (n.min(m.nmaster) - idx).max(1);
                let h = (m.wh - my) / denom;
                self.resize(w, m.wx, m.wy + my, mw - 2 * c_bw, h - 2 * c_bw, false);
                if let Some(c_after) = self.clients.get(&w) {
                    let ch = pure::client_height(c_after.h, c_after.bw);
                    if my + ch < m.wh {
                        my += ch;
                    }
                }
            } else {
                let denom = (n - idx).max(1);
                let h = (m.wh - ty) / denom;
                self.resize(
                    w,
                    m.wx + mw,
                    m.wy + ty,
                    m.ww - mw - 2 * c_bw,
                    h - 2 * c_bw,
                    false,
                );
                if let Some(c_after) = self.clients.get(&w) {
                    let ch = pure::client_height(c_after.h, c_after.bw);
                    if ty + ch < m.wh {
                        ty += ch;
                    }
                }
            }
        }
    }

    pub fn monocle_mon(&mut self, mon_id: MonId) {
        let Some(m) = self.mons.get(mon_id).cloned() else {
            return;
        };
        let mut first_tiled: Option<(Window, usize)> = None;
        for (idx, &w) in m.stack.iter().enumerate() {
            if let Some(c) = self.clients.get(&w)
                && Self::is_client_visible(c, &m)
                && !c.isfloating
            {
                first_tiled = Some((w, idx));
                break;
            }
        }
        if let Some((w, idx)) = first_tiled {
            if let Some(c_bw) = self.clients.get(&w).map(|c| c.bw) {
                self.x11.move_window(w, m.wx, m.wy);
                self.resize(w, m.wx, m.wy, m.ww - 2 * c_bw, m.wh - 2 * c_bw, false);
            }
            for &other in &m.stack[idx + 1..] {
                if let Some(c) = self.clients.get(&other)
                    && !c.isfloating
                    && Self::is_client_visible(c, &m)
                {
                    let off_x = pure::client_width(c.w, c.bw).saturating_mul(-2);
                    let cy = c.y;
                    self.x11.move_window(other, off_x, cy);
                }
            }
        }
    }

    pub fn arrange_mon(&mut self, mon_id: MonId) {
        let Some(lt) = self.mons.get(mon_id).map(|m| m.cur_layout()) else {
            return;
        };
        if let Some(m) = self.mons.get_mut(mon_id) {
            m.ltsymbol = lt.symbol().to_string();
        }
        match lt {
            LayoutKind::Tile => self.tile_mon(mon_id),
            LayoutKind::Monocle => self.monocle_mon(mon_id),
            LayoutKind::Floating => {}
        }
    }

    pub fn arrange(&mut self, mon_id: Option<MonId>) {
        match mon_id {
            Some(mid) => {
                if let Some(m) = self.mons.get(mid).cloned() {
                    self.show_hide_slice(&m.stack, &m);
                }
                self.arrange_mon(mid);
                self.restack(mid);
            }
            None => {
                for mid in 0..self.mons.len() {
                    if let Some(m) = self.mons.get(mid).cloned() {
                        self.show_hide_slice(&m.stack, &m);
                    }
                }
                for mid in 0..self.mons.len() {
                    self.arrange_mon(mid);
                }
            }
        }
    }

    pub fn send_event(&mut self, win: Window, proto: Atom, mask: u64, data: [u64; 5]) -> bool {
        let (exists_proto, mt) =
            if proto == self.wmatoms.take_focus || proto == self.wmatoms.delete {
                let protos = self.x11.get_wm_protocols(win);
                (protos.contains(&proto), self.wmatoms.protocols)
            } else {
                (true, proto)
            };
        if exists_proto {
            self.x11.send_client_message(win, mt, mask, data);
        }
        exists_proto
    }

    fn set_client_state(&mut self, win: Window, state: i32) {
        self.x11
            .change_prop_wm_state(win, self.wmatoms.state, state as u64);
    }

    pub fn set_focus(&mut self, win: Window) {
        let Some(neverfocus) = self.clients.get(&win).map(|c| c.neverfocus) else {
            return;
        };
        if !neverfocus {
            self.x11.set_input_focus(win);
        }
        let root = self.x11.root();
        self.x11
            .change_prop_window(root, self.netatoms.active_window, false, win);
        let tf = self.wmatoms.take_focus;
        self.send_event(win, tf, NO_EVENT_MASK, [tf, 0, 0, 0, 0]);
    }

    pub fn set_urgent(&mut self, win: Window, urg: bool) {
        if let Some(c) = self.clients.get_mut(&win) {
            c.isurgent = urg;
        }
        self.x11.set_wm_hints_urgency(win, urg);
    }

    pub fn update_numlock_mask(&mut self) {
        let nl_kc = self.x11.keysym_to_keycode(XK_NUM_LOCK);
        let (max_k, modmap) = self.x11.get_modifier_mapping();
        self.numlockmask = pure::compute_numlock_mask(nl_kc, max_k, &modmap);
    }

    pub fn grab_buttons(&mut self, win: Window, focused: bool) {
        self.update_numlock_mask();
        let nl = self.numlockmask;
        let modifiers = [0, LOCK_MASK, nl, nl | LOCK_MASK];
        self.x11.ungrab_button(ANY_BUTTON, ANY_MODIFIER, win);
        if !focused {
            self.x11
                .grab_button(ANY_BUTTON, ANY_MODIFIER, win, BUTTON_MASK as u32, false);
        }
        for b in &self.cfg.buttons {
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
        let nl = self.numlockmask;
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
        let mut grabbed = std::collections::HashSet::with_capacity(self.cfg.keys.len() * modifiers.len());
        for idx in 0..num_codes {
            let k = start_code + idx as u32;
            let ks = syms[idx * (skip as usize)];
            for kb in &self.cfg.keys {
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

    pub fn unfocus(&mut self, win_opt: Option<Window>, reset_focus: bool) {
        let Some(win) = win_opt else {
            return;
        };
        self.grab_buttons(win, false);
        self.x11.set_window_border_scheme(win, ColorSchemeId::Norm);
        if reset_focus {
            let root = self.x11.root();
            self.x11.set_input_focus(root);
            self.x11.delete_property(root, self.netatoms.active_window);
        }
    }

    pub fn focus(&mut self, win_opt: Option<Window>) {
        let Some(selm) = self.mons.get(self.selmon).cloned() else {
            return;
        };
        let mut target = win_opt;
        let need_fallback = match target {
            None => true,
            Some(w) => match self.clients.get(&w) {
                None => true,
                Some(c) => match self.mons.get(c.mon) {
                    Some(cm) => !Self::is_client_visible(c, cm),
                    None => true,
                },
            },
        };
        if need_fallback {
            target = selm.stack.iter().copied().find(|sw| {
                self.clients
                    .get(sw)
                    .is_some_and(|c| Self::is_client_visible(c, &selm))
            });
        }

        if let Some(prev_sel) = selm.sel
            && Some(prev_sel) != target
        {
            self.unfocus(Some(prev_sel), false);
        }

        match target {
            Some(w) => {
                let Some((c_mon, c_urgent)) =
                    self.clients.get(&w).map(|c| (c.mon, c.isurgent))
                else {
                    return;
                };
                if c_mon != self.selmon {
                    self.selmon = c_mon;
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
                self.x11.delete_property(root, self.netatoms.active_window);
            }
        }

        let cur_selmon = self.selmon;
        if let Some(m) = self.mons.get_mut(cur_selmon) {
            m.sel = target;
        }
        if self
            .mons
            .get(cur_selmon)
            .is_some_and(|m| m.cur_layout() == LayoutKind::Monocle)
        {
            self.arrange_mon(cur_selmon);
        }
        self.draw_bars();
    }

    pub fn set_fullscreen(&mut self, win: Window, fs: bool) {
        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        if fs && !c.isfullscreen {
            self.x11.change_prop_atoms(
                win,
                self.netatoms.wm_state,
                false,
                &[self.netatoms.wm_fullscreen],
            );
            if let Some(cl) = self.clients.get_mut(&win) {
                cl.isfullscreen = true;
                cl.oldstate = cl.isfloating;
                cl.oldbw = cl.bw;
                cl.bw = 0;
                cl.isfloating = true;
            }
            if let Some(m) = self.mons.get(c.mon).cloned() {
                self.resize_client(win, m.mx, m.my, m.mw, m.mh, false);
            }
            self.x11.raise_window(win);
        } else if !fs && c.isfullscreen {
            self.x11
                .change_prop_atoms(win, self.netatoms.wm_state, false, &[]);
            if let Some(cl) = self.clients.get_mut(&win) {
                cl.isfullscreen = false;
                cl.isfloating = cl.oldstate;
                cl.bw = cl.oldbw;
                cl.x = cl.oldx;
                cl.y = cl.oldy;
                cl.w = cl.oldw;
                cl.h = cl.oldh;
            }
            if let Some(c2) = self.clients.get(&win).cloned() {
                self.resize_client(win, c2.x, c2.y, c2.w, c2.h, false);
                self.arrange(Some(c2.mon));
            }
        }
    }

    pub fn update_title(&mut self, win: Window) {
        let net_name = self.x11.get_text_prop(win, self.netatoms.wm_name);
        let name = match net_name {
            Some(s) if !s.is_empty() => s,
            _ => self
                .x11
                .get_text_prop(win, XA_WM_NAME)
                .unwrap_or_default(),
        };
        let final_name = if name.is_empty() {
            "broken".to_string()
        } else {
            name
        };
        if let Some(c) = self.clients.get_mut(&win) {
            c.name = final_name;
        }
    }

    pub fn update_window_type(&mut self, win: Window) {
        let state = self
            .x11
            .get_atom_prop(win, self.netatoms.wm_state, XA_ATOM);
        let wtype = self
            .x11
            .get_atom_prop(win, self.netatoms.wm_window_type, XA_ATOM);
        if state == self.netatoms.wm_fullscreen {
            self.set_fullscreen(win, true);
        }
        if wtype == self.netatoms.wm_window_type_dialog
            && let Some(c) = self.clients.get_mut(&win)
        {
            c.isfloating = true;
        }
    }

    pub fn update_wm_hints(&mut self, win: Window) {
        let Some(wmh) = self.x11.get_wm_hints(win) else {
            return;
        };
        if !self.clients.contains_key(&win) {
            return;
        }
        let sel_win = self.mons.get(self.selmon).and_then(|m| m.sel);
        if sel_win == Some(win) && (wmh.flags & X_URGENCY_HINT) != 0 {
            self.x11.set_wm_hints_urgency(win, false);
        } else if let Some(c) = self.clients.get_mut(&win) {
            c.isurgent = (wmh.flags & X_URGENCY_HINT) != 0;
        }
        let never_focus = if (wmh.flags & INPUT_HINT) != 0 {
            !wmh.input
        } else {
            false
        };
        if let Some(c) = self.clients.get_mut(&win) {
            c.neverfocus = never_focus;
        }
    }

    pub fn update_client_list(&mut self) {
        let root = self.x11.root();
        self.x11.delete_property(root, self.netatoms.client_list);
        let all_wins: Vec<Window> = self
            .mons
            .iter()
            .flat_map(|m| m.clients.iter().copied())
            .collect();
        for w in all_wins {
            self.x11
                .change_prop_window(root, self.netatoms.client_list, true, w);
        }
    }

    pub fn apply_rules(&mut self, win: Window) {
        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        let Some(m) = self.mons.get(c.mon).cloned() else {
            return;
        };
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
        let res = pure::apply_rules_pure(
            &self.cfg.rules,
            cls,
            inst,
            &c.name,
            m.cur_tagset(),
            self.cfg.tag_mask(),
            self.cfg.sp_tag_mask(),
        );
        let target_mon = match res.target_mon_num {
            Some(num) => self
                .mons
                .iter()
                .position(|mon| mon.num == num)
                .unwrap_or(c.mon),
            None => c.mon,
        };
        let Some(tm) = self.mons.get(target_mon).cloned() else {
            return;
        };
        let final_tags = if res.has_rule_tags {
            res.tags
        } else {
            tm.cur_tagset() & !self.cfg.sp_tag_mask()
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
        if (final_tags & self.cfg.sp_tag_mask()) != 0 && res.is_floating {
            nx = tm.wx + (tm.ww / 2 - cw / 2);
            ny = tm.wy + (tm.wh / 2 - ch / 2);
        }
        if res.is_floating {
            if let Some(fx) = res.float_x {
                nx = tm.mx + fx;
            }
            if let Some(fy) = res.float_y {
                ny = tm.my + fy;
            }
            if let Some(fw) = res.float_w {
                nw = fw;
            }
            if let Some(fh) = res.float_h {
                nh = fh;
            }
        }
        if let Some(cl) = self.clients.get_mut(&win) {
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
        let parent_client = trans.and_then(|t| self.clients.get(&t)).cloned();
        let init_mon = parent_client.as_ref().map_or(self.selmon, |t| t.mon);
        let init_tags = parent_client.as_ref().map_or(0, |t| t.tags);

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
        c.bw = self.cfg.borderpx;
        c.mon = init_mon;
        c.tags = init_tags;

        self.clients.insert(win, c);
        self.update_title(win);
        if parent_client.is_none() {
            self.apply_rules(win);
        }

        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        let Some(m) = self.mons.get(c.mon).cloned() else {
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
        cx = cx.max(m.wx);
        cy = cy.max(m.wy);
        if let Some(cl) = self.clients.get_mut(&win) {
            cl.x = cx;
            cl.y = cy;
            cl.bw = self.cfg.borderpx;
        }

        self.x11
            .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, init_bw, NONE_WIN, 0);
        self.x11.set_window_border_scheme(win, ColorSchemeId::Norm);
        if let Some(c1) = self.clients.get(&win).cloned() {
            self.configure(&c1);
        }
        self.update_window_type(win);
        self.update_size_hints(win);
        self.update_wm_hints(win);
        self.x11.select_input(
            win,
            ENTER_WINDOW_MASK | FOCUS_CHANGE_MASK | PROPERTY_CHANGE_MASK | STRUCTURE_NOTIFY_MASK,
        );
        self.grab_buttons(win, false);

        let Some(c2) = self.clients.get(&win).cloned() else {
            return;
        };
        let is_float = if !c2.isfloating {
            let f = trans.is_some() || c2.isfixed;
            if let Some(cl) = self.clients.get_mut(&win) {
                cl.isfloating = f;
                cl.oldstate = f;
            }
            f
        } else {
            true
        };

        if let Some(c3) = self.clients.get(&win).cloned() {
            let cur_bw = c3.effective_border_width();
            if cur_bw != init_bw {
                self.x11
                    .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, cur_bw, NONE_WIN, 0);
                self.configure(&c3);
            }
        }
        if is_float {
            self.x11.raise_window(win);
        }
        self.attach(win, c2.mon);
        self.attach_stack(win, c2.mon);
        let root = self.x11.root();
        self.x11
            .change_prop_window(root, self.netatoms.client_list, true, win);
        self.x11.move_resize_window(
            win,
            c2.x + 2 * self.sw,
            c2.y,
            c2.w.max(1) as u32,
            c2.h.max(1) as u32,
        );
        self.set_client_state(win, NORMAL_STATE);
        if c2.mon == self.selmon {
            let prev_sel = self.mons.get(self.selmon).and_then(|sm| sm.sel);
            self.unfocus(prev_sel, false);
        }
        if let Some(mon) = self.mons.get_mut(c2.mon) {
            mon.sel = Some(win);
        }
        self.arrange(Some(c2.mon));
        self.x11.map_window(win);
        self.focus(None);
    }

    pub fn unmanage(&mut self, win: Window, destroyed: bool) {
        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        self.detach(win, c.mon);
        self.detach_stack(win, c.mon);
        if !destroyed {
            self.x11.grab_server();
            self.x11.set_error_handler_mode(ErrorHandlerMode::Dummy);
            self.x11.select_input(win, NO_EVENT_MASK);
            self.x11
                .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, c.oldbw, NONE_WIN, 0);
            self.x11.ungrab_button(ANY_BUTTON, ANY_MODIFIER, win);
            self.set_client_state(win, WITHDRAWN_STATE);
            self.x11.sync(false);
            self.x11.set_error_handler_mode(ErrorHandlerMode::Normal);
            self.x11.ungrab_server();
        }
        self.clients.remove(&win);
        self.focus(None);
        self.update_client_list();
        self.arrange(Some(c.mon));
    }

    pub fn send_mon(&mut self, win: Window, target_mon: MonId) {
        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        let Some(tm) = self.mons.get(target_mon).cloned() else {
            return;
        };
        if c.mon == target_mon {
            return;
        }
        self.unfocus(Some(win), true);
        self.detach(win, c.mon);
        self.detach_stack(win, c.mon);
        if let Some(cl) = self.clients.get_mut(&win) {
            cl.mon = target_mon;
            cl.tags = tm.cur_tagset();
        }
        self.attach(win, target_mon);
        self.attach_stack(win, target_mon);
        if c.isfullscreen {
            self.resize_client(win, tm.mx, tm.my, tm.mw, tm.mh, true);
        }
        self.focus(None);
        self.arrange(None);
    }

    pub fn update_systray_icon_geom(&mut self, win: Window, w: i32, h: i32) {
        let Some(ic0) = self.systray_icons.iter().find(|ic| ic.win == win).cloned() else {
            return;
        };
        let Some(m) = self
            .mons
            .get(ic0.mon)
            .or_else(|| self.mons.get(self.selmon))
            .cloned()
        else {
            return;
        };
        let (nw, nh) = pure::compute_systray_icon_geom(
            &ic0,
            &m,
            self.sw,
            self.sh,
            self.bh,
            self.cfg.resizehints,
            w,
            h,
        );
        for ic in &mut self.systray_icons {
            if ic.win == win {
                ic.w = nw;
                ic.h = nh;
            }
        }
    }

    pub fn update_systray_icon_state(&mut self, win: Window, atom: Atom) {
        if !self.cfg.show_systray || atom != self.xatoms.xembed_info {
            return;
        }
        let Some(ic_tags) = self
            .systray_icons
            .iter()
            .find(|ic| ic.win == win)
            .map(|ic| ic.tags)
        else {
            return;
        };
        let Some(flags) = self.x11.get_xembed_info_flags(win, self.xatoms.xembed_info) else {
            return;
        };
        let Some(tray_win) = self.systray_win else {
            return;
        };
        if (flags & XEMBED_MAPPED) != 0 && ic_tags == 0 {
            for ic in &mut self.systray_icons {
                if ic.win == win {
                    ic.tags = 1;
                }
            }
            self.x11.map_raised(win);
            self.set_client_state(win, NORMAL_STATE);
            self.send_event(
                win,
                self.xatoms.xembed,
                STRUCTURE_NOTIFY_MASK,
                [
                    CURRENT_TIME,
                    XEMBED_WINDOW_ACTIVATE,
                    0,
                    tray_win,
                    XEMBED_EMBEDDED_VERSION,
                ],
            );
        } else if (flags & XEMBED_MAPPED) == 0 && ic_tags != 0 {
            for ic in &mut self.systray_icons {
                if ic.win == win {
                    ic.tags = 0;
                }
            }
            self.x11.unmap_window(win);
            self.set_client_state(win, WITHDRAWN_STATE);
            self.send_event(
                win,
                self.xatoms.xembed,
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
        if !self.cfg.show_systray {
            return;
        }
        self.systray_icons.retain(|ic| ic.win != win);
    }

    pub fn update_systray(&mut self) {
        if !self.cfg.show_systray {
            return;
        }
        let Some(mid) = self.systray_to_mon(None) else {
            return;
        };
        let Some(m) = self.mons.get(mid).cloned() else {
            return;
        };
        let mut x = m.mx + m.mw;
        if self.cfg.systray_on_left {
            let stext = self.stext.clone();
            let st_w = self.text_w(&stext);
            let sw = st_w - self.lrpad + self.cfg.systray_spacing;
            x -= sw + self.lrpad / 2;
        }

        let tray_win = match self.systray_win {
            Some(tw) => tw,
            None => {
                let root = self.x11.root();
                let sel_bg = self.x11.scheme_bg_pixel(ColorSchemeId::Sel);
                let tw = self.x11.create_simple_window(
                    root,
                    x,
                    m.bar_y,
                    1,
                    self.bh.max(1) as u32,
                    0,
                    0,
                    sel_bg,
                );
                self.x11.change_prop_cardinal(
                    tw,
                    self.netatoms.system_tray_orientation,
                    self.netatoms.system_tray_orientation_horz,
                );
                self.x11.change_window_systray_attrs(
                    tw,
                    BUTTON_PRESS_MASK | EXPOSURE_MASK | SUBSTRUCTURE_NOTIFY_MASK,
                    true,
                    ColorSchemeId::Norm,
                );
                self.x11.map_raised(tw);
                self.x11.set_selection_owner(self.netatoms.system_tray, tw);
                let owner = self.x11.get_selection_owner(self.netatoms.system_tray);
                if owner == tw {
                    self.send_event(
                        root,
                        self.xatoms.manager,
                        STRUCTURE_NOTIFY_MASK,
                        [CURRENT_TIME, self.netatoms.system_tray, tw, 0, 0],
                    );
                    self.systray_win = Some(tw);
                    tw
                } else {
                    eprintln!("dwm: unable to obtain system tray.");
                    self.x11.destroy_window(tw);
                    return;
                }
            }
        };

        let mut w = 0i32;
        for ic in &mut self.systray_icons {
            ic.mon = mid;
            if ic.tags != 0 {
                self.x11
                    .change_window_back_pixel_scheme(ic.win, ColorSchemeId::Norm);
                self.x11.map_raised(ic.win);
                w += self.cfg.systray_spacing;
                ic.x = w;
                self.x11
                    .move_resize_window(ic.win, ic.x, 0, ic.w.max(1) as u32, ic.h.max(1) as u32);
                w += ic.w;
            }
        }

        let final_w = if w != 0 {
            w + self.cfg.systray_spacing
        } else {
            1
        };
        x -= final_w;
        self.x11.move_resize_window(
            tray_win,
            x,
            m.bar_y,
            final_w.max(1) as u32,
            self.bh.max(1) as u32,
        );
        let mask = if m.barwin != NONE_WIN {
            CW_X | CW_Y | CW_WIDTH | CW_HEIGHT | CW_SIBLING | CW_STACK_MODE
        } else {
            CW_X | CW_Y | CW_WIDTH | CW_HEIGHT
        };
        self.x11
            .configure_window(tray_win, mask, x, m.bar_y, final_w, self.bh, 0, m.barwin, ABOVE);
        self.x11.map_window(tray_win);
        self.x11.fill_systray_bg(
            tray_win,
            final_w.max(1) as u32,
            self.bh.max(1) as u32,
            ColorSchemeId::Norm,
        );
        self.x11.sync(false);
    }

    fn sync_systray_after_mon_switch(&mut self) {
        if self.cfg.show_systray && self.cfg.systray_pinning == 0 {
            self.update_systray();
        }
    }

    pub fn update_status(&mut self) {
        let root = self.x11.root();
        self.stext = self
            .x11
            .get_text_prop(root, XA_WM_NAME)
            .unwrap_or_else(|| format!("dwm-{}", util::VERSION));
        self.draw_bar(self.selmon);
        self.update_systray();
    }

    pub fn update_bars(&mut self) {
        let st_mon = self.systray_to_mon(None);
        for mid in 0..self.mons.len() {
            let Some(m) = self.mons.get(mid).cloned() else {
                continue;
            };
            if m.barwin != NONE_WIN {
                continue;
            }
            let mut w = m.ww;
            if self.cfg.show_systray && st_mon == Some(mid) && !self.cfg.systray_on_left {
                w -= self.get_systray_width();
            }
            let rw = w.max(1) as u32;
            let bw = self
                .x11
                .create_bar_window(m.wx, m.bar_y, rw, self.bh.max(1) as u32);
            self.x11.define_cursor(bw, CursorKind::Normal);
            if self.cfg.show_systray
                && st_mon == Some(mid)
                && let Some(tw) = self.systray_win
            {
                self.x11.map_raised(tw);
            }
            self.x11.map_raised(bw);
            self.x11.set_class_hint(bw, "dwm", "dwm");
            if let Some(mon) = self.mons.get_mut(mid) {
                mon.barwin = bw;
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
                let n = self.mons.len();
                if nn > n {
                    for i in n..nn {
                        self.mons.push(create_mon(i, i as i32, &self.cfg));
                    }
                }
                for (i, r) in rects.iter().enumerate() {
                    if let Some(m) = self.mons.get_mut(i)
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
                    for i in nn..n {
                        dirty = true;
                        if let Some(m) = self.mons.get(i).cloned() {
                            for cw in m.clients {
                                self.detach_stack(cw, i);
                                if let Some(c) = self.clients.get_mut(&cw) {
                                    c.mon = 0;
                                }
                                self.attach(cw, 0);
                                self.attach_stack(cw, 0);
                            }
                            if m.barwin != NONE_WIN {
                                self.x11.unmap_window(m.barwin);
                                self.x11.destroy_window(m.barwin);
                            }
                        }
                    }
                    self.mons.truncate(nn);
                    for ic in &mut self.systray_icons {
                        if ic.mon >= nn {
                            ic.mon = 0;
                        }
                    }
                }
            }
            None => {
                if self.mons.is_empty() {
                    self.mons.push(create_mon(0, 0, &self.cfg));
                } else if self.mons.len() > 1 {
                    for i in 1..self.mons.len() {
                        dirty = true;
                        if let Some(m) = self.mons.get(i).cloned() {
                            for cw in m.clients {
                                self.detach_stack(cw, i);
                                if let Some(c) = self.clients.get_mut(&cw) {
                                    c.mon = 0;
                                }
                                self.attach(cw, 0);
                                self.attach_stack(cw, 0);
                            }
                            if m.barwin != NONE_WIN {
                                self.x11.unmap_window(m.barwin);
                                self.x11.destroy_window(m.barwin);
                            }
                        }
                    }
                    self.mons.truncate(1);
                    for ic in &mut self.systray_icons {
                        if ic.mon >= 1 {
                            ic.mon = 0;
                        }
                    }
                }
                if let Some(m0) = self.mons.get_mut(0)
                    && (m0.mx != 0 || m0.my != 0 || m0.mw != self.sw || m0.mh != self.sh)
                {
                    dirty = true;
                    m0.mx = 0;
                    m0.wx = 0;
                    m0.my = 0;
                    m0.wy = 0;
                    m0.mw = self.sw;
                    m0.ww = self.sw;
                    m0.mh = self.sh;
                    m0.wh = self.sh;
                    self.update_bar_pos(0);
                }
            }
        }

        if dirty {
            self.selmon = 0;
            self.last_motion_mon = None;
            if self.mons.len() > 1 {
                let root = self.x11.root();
                self.selmon = self.win_to_mon(root);
            }
        }
        dirty
    }

    fn toggle_floating_win(&mut self, win: Window) {
        let Some(c) = self.clients.get(&win).cloned() else {
            return;
        };
        if c.isfullscreen {
            return;
        }
        let old_eff_bw = c.effective_border_width();
        let new_f = !c.isfloating || c.isfixed;
        if let Some(cl) = self.clients.get_mut(&win) {
            cl.isfloating = new_f;
        }
        if let Some(c_after) = self.clients.get(&win).cloned()
            && (new_f || c_after.effective_border_width() != old_eff_bw)
        {
            let (_, nx, ny, nw, nh) =
                self.apply_size_hints(win, c_after.x, c_after.y, c_after.w, c_after.h, false);
            self.resize_client(win, nx, ny, nw, nh, false);
        }
        self.arrange(Some(c.mon));
    }

    /// Execute a window manager [`Action`].
    pub fn run_action(&mut self, act: Action, tag_arg: Option<u32>) {
        match act {
            Action::Spawn { cmd, is_dmenu } => {
                let final_cmd = if is_dmenu {
                    self.x11.ungrab_keyboard();
                    let num = self.mons.get(self.selmon).map_or(0, |m| m.num);
                    self.cfg.dmenu_cmd(num)
                } else {
                    cmd
                };
                self.x11.spawn(&final_cmd);
            }
            Action::ToggleScratch(idx) => {
                let Some(sp_cmd) = self.cfg.scratchpads.get(idx).map(|s| s.cmd.clone()) else {
                    return;
                };
                let Some(m) = self.mons.get(self.selmon).cloned() else {
                    return;
                };
                let scratch_tag = self.cfg.sp_tag(idx);
                let found = m.clients.iter().copied().find(|cw| {
                    self.clients
                        .get(cw)
                        .is_some_and(|c| (c.tags & scratch_tag) != 0)
                });
                match found {
                    Some(cw) => {
                        let new_tagset = m.cur_tagset() ^ scratch_tag;
                        if new_tagset != 0 {
                            if let Some(mon) = self.mons.get_mut(self.selmon) {
                                mon.set_cur_tagset(new_tagset);
                            }
                            self.focus(None);
                            self.arrange(Some(self.selmon));
                        }
                        if let (Some(c), Some(m2)) =
                            (self.clients.get(&cw), self.mons.get(self.selmon))
                            && Self::is_client_visible(c, m2)
                        {
                            self.focus(Some(cw));
                            self.restack(self.selmon);
                        }
                    }
                    None => {
                        if let Some(mon) = self.mons.get_mut(self.selmon) {
                            let ts = mon.cur_tagset() | scratch_tag;
                            mon.set_cur_tagset(ts);
                        }
                        self.x11.spawn(&sp_cmd);
                    }
                }
            }
            Action::FocusStack(delta) => {
                let Some(m) = self.mons.get(self.selmon).cloned() else {
                    return;
                };
                let Some(sel_win) = m.sel else {
                    return;
                };
                let Some(sel_c) = self.clients.get(&sel_win) else {
                    return;
                };
                if sel_c.isfullscreen && self.cfg.lockfullscreen {
                    return;
                }
                let visible: Vec<Window> = m
                    .clients
                    .iter()
                    .copied()
                    .filter(|cw| {
                        self.clients
                            .get(cw)
                            .is_some_and(|c| Self::is_client_visible(c, &m))
                    })
                    .collect();
                if let Some(next_w) = pure::select_focus_stack(&visible, sel_win, delta) {
                    self.focus(Some(next_w));
                    self.restack(self.selmon);
                }
            }
            Action::IncNmaster(delta) => {
                let Some(m) = self.mons.get_mut(self.selmon) else {
                    return;
                };
                let new_n = (m.nmaster + delta).max(0);
                let cur_ts = m.cur_tagset();
                for i in 0..self.cfg.tags.len() {
                    if (cur_ts & (1u32 << (i as u32))) != 0 {
                        m.pertag.set_nmaster(i + 1, new_n);
                    }
                }
                if m.pertag.cur_tag == 0 {
                    m.pertag.set_nmaster(0, new_n);
                }
                m.nmaster = new_n;
                self.arrange(Some(self.selmon));
            }
            Action::SetMfact(delta) => {
                let Some(m) = self.mons.get_mut(self.selmon) else {
                    return;
                };
                if !m.cur_layout().has_arrange() {
                    return;
                }
                let f = if delta == 0.0 {
                    self.cfg.mfact
                } else if delta < 1.0 {
                    delta + m.mfact
                } else {
                    delta - 1.0
                };
                if !f.is_finite() || !(0.05..=0.95).contains(&f) {
                    return;
                }
                let cur_ts = m.cur_tagset();
                for i in 0..self.cfg.tags.len() {
                    if (cur_ts & (1u32 << (i as u32))) != 0 {
                        m.pertag.set_mfact(i + 1, f);
                    }
                }
                if m.pertag.cur_tag == 0 {
                    m.pertag.set_mfact(0, f);
                }
                m.mfact = f;
                self.arrange(Some(self.selmon));
            }
            Action::Zoom => {
                let Some(m) = self.mons.get(self.selmon).cloned() else {
                    return;
                };
                if !m.cur_layout().has_arrange() {
                    return;
                }
                let Some(sel_win) = m.sel else {
                    return;
                };
                let Some(sel_c) = self.clients.get(&sel_win) else {
                    return;
                };
                if sel_c.isfloating {
                    return;
                }
                let tiled = self.next_tiled(&m);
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
                    self.detach(pw, self.selmon);
                    self.attach(pw, self.selmon);
                    self.focus(Some(pw));
                    self.arrange(Some(self.selmon));
                }
            }
            Action::View(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let masked = t & self.cfg.tag_mask();
                let Some(m) = self.mons.get_mut(self.selmon) else {
                    return;
                };
                if masked == m.cur_tagset() {
                    return;
                }
                m.seltags = !m.seltags;
                if masked != 0 {
                    m.set_cur_tagset(masked);
                }
                let pt = pure::pertag_on_view(&m.pertag, t, masked, self.cfg.tags.len());
                let cur = pt.cur_tag;
                let sellt = pt.get_sellt(cur);
                let pair = pt.get_lt_pair(cur);
                m.set_layouts(sellt, pair);
                m.nmaster = pt.get_nmaster(cur, self.cfg.nmaster);
                m.mfact = pt.get_mfact(cur, self.cfg.mfact);
                m.pertag = pt;
                self.focus(None);
                self.arrange(Some(self.selmon));
            }
            Action::ToggleView(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let Some(m) = self.mons.get_mut(self.selmon) else {
                    return;
                };
                let new_tagset = m.cur_tagset() ^ (t & self.cfg.tag_mask());
                if new_tagset == 0 {
                    return;
                }
                let pt = pure::pertag_on_toggle_view(&m.pertag, new_tagset, self.cfg.tags.len());
                let cur = pt.cur_tag;
                let sellt = pt.get_sellt(cur);
                let pair = pt.get_lt_pair(cur);
                m.set_cur_tagset(new_tagset);
                m.set_layouts(sellt, pair);
                m.nmaster = pt.get_nmaster(cur, self.cfg.nmaster);
                m.mfact = pt.get_mfact(cur, self.cfg.mfact);
                m.pertag = pt;
                self.focus(None);
                self.arrange(Some(self.selmon));
            }
            Action::Tag(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let masked = t & self.cfg.tag_mask();
                if masked == 0 {
                    return;
                }
                if let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) {
                    if let Some(c) = self.clients.get_mut(&sel_win) {
                        c.tags = masked;
                    }
                    self.focus(None);
                    self.arrange(Some(self.selmon));
                }
            }
            Action::ToggleTag(raw_tags) => {
                let t = if raw_tags == 0 {
                    tag_arg.unwrap_or(0)
                } else {
                    raw_tags
                };
                let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) else {
                    return;
                };
                let Some(cur_tags) = self.clients.get(&sel_win).map(|c| c.tags) else {
                    return;
                };
                let new_tags = cur_tags ^ (t & self.cfg.tag_mask());
                if new_tags != 0 {
                    if let Some(c) = self.clients.get_mut(&sel_win) {
                        c.tags = new_tags;
                    }
                    self.focus(None);
                    self.arrange(Some(self.selmon));
                }
            }
            Action::KillClient => {
                let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) else {
                    return;
                };
                let del = self.wmatoms.delete;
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
                let Some(m) = self.mons.get_mut(self.selmon) else {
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
                let cur_ts = m.cur_tagset();
                for i in 0..self.cfg.tags.len() {
                    if (cur_ts & (1u32 << (i as u32))) != 0 {
                        m.pertag.set_lt_at(i + 1, sellt, cur_lt);
                        m.pertag.set_sellt(i + 1, sellt);
                    }
                }
                if m.pertag.cur_tag == 0 {
                    m.pertag.set_lt_at(0, sellt, cur_lt);
                    m.pertag.set_sellt(0, sellt);
                }
                m.ltsymbol = cur_lt.symbol().to_string();
                if has_sel {
                    self.arrange(Some(self.selmon));
                } else {
                    self.draw_bar(self.selmon);
                }
            }
            Action::ToggleBar => {
                let mid = self.selmon;
                let Some(m) = self.mons.get_mut(mid) else {
                    return;
                };
                m.showbar = !m.showbar;
                self.update_bar_pos(mid);
                self.resize_bar_win(mid);
                if self.cfg.show_systray
                    && self.systray_to_mon(Some(mid)) == Some(mid)
                    && let Some(tw) = self.systray_win
                    && let Some(mon) = self.mons.get(mid)
                {
                    self.x11
                        .configure_window(tw, CW_Y, 0, mon.bar_y, 0, 0, 0, NONE_WIN, 0);
                }
                self.arrange(Some(mid));
            }
            Action::ToggleFloating => {
                if let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) {
                    self.toggle_floating_win(sel_win);
                }
            }
            Action::ToggleFullscr => {
                if let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel)
                    && let Some(is_fs) = self.clients.get(&sel_win).map(|c| c.isfullscreen)
                {
                    self.set_fullscreen(sel_win, !is_fs);
                }
            }
            Action::Fullscreen => {
                let Some(m) = self.mons.get(self.selmon) else {
                    return;
                };
                if m.showbar {
                    self.last_layout = m.cur_layout();
                    self.run_action(Action::SetLayout(Some(LayoutKind::Monocle)), None);
                } else {
                    let prev = self.last_layout;
                    self.run_action(Action::SetLayout(Some(prev)), None);
                }
                self.run_action(Action::ToggleBar, None);
            }
            Action::ToggleSticky => {
                if let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) {
                    if let Some(c) = self.clients.get_mut(&sel_win) {
                        c.issticky = !c.issticky;
                    }
                    self.arrange(Some(self.selmon));
                }
            }
            Action::FocusMon(dir) => {
                if self.mons.len() <= 1 {
                    return;
                }
                let target = self.dir_to_mon(dir);
                if target == self.selmon {
                    return;
                }
                let prev_sel = self.mons.get(self.selmon).and_then(|m| m.sel);
                self.unfocus(prev_sel, false);
                self.selmon = target;
                self.focus(None);
                self.sync_systray_after_mon_switch();
            }
            Action::TagMon(dir) => {
                if self.mons.len() <= 1 {
                    return;
                }
                let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) else {
                    return;
                };
                let target = self.dir_to_mon(dir);
                self.send_mon(sel_win, target);
            }
            Action::MoveMouse => self.move_mouse(),
            Action::ResizeMouse => self.resize_mouse(),
            Action::Quit => self.running = false,
        }
    }

    fn move_mouse(&mut self) {
        let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) else {
            return;
        };
        let Some(c0) = self.clients.get(&sel_win).cloned() else {
            return;
        };
        if c0.isfullscreen {
            return;
        }
        self.restack(self.selmon);
        let ocx = c0.x;
        let ocy = c0.y;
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
                    if pure::should_throttle_motion(last_time, t, self.cfg.refreshrate) {
                        continue;
                    }
                    last_time = t;
                    let Some(c) = self.clients.get(&sel_win).cloned() else {
                        break;
                    };
                    let Some(sm) = self.mons.get(self.selmon).cloned() else {
                        break;
                    };
                    let mut nx = ocx + (mx - px);
                    let mut ny = ocy + (my - py);
                    let bw = c.effective_border_width();
                    let cw = pure::client_width(c.w, bw);
                    let ch = pure::client_height(c.h, bw);
                    if (sm.wx - nx).abs() < self.cfg.snap {
                        nx = sm.wx;
                    } else if ((sm.wx + sm.ww) - (nx + cw)).abs() < self.cfg.snap {
                        nx = sm.wx + sm.ww - cw;
                    }
                    if (sm.wy - ny).abs() < self.cfg.snap {
                        ny = sm.wy;
                    } else if ((sm.wy + sm.wh) - (ny + ch)).abs() < self.cfg.snap {
                        ny = sm.wy + sm.wh - ch;
                    }
                    let lt_has_arrange = sm.cur_layout().has_arrange();
                    if !c.isfloating
                        && lt_has_arrange
                        && ((nx - c.x).abs() > self.cfg.snap || (ny - c.y).abs() > self.cfg.snap)
                    {
                        self.toggle_floating_win(sel_win);
                    }
                    let Some(c_now) = self.clients.get(&sel_win).cloned() else {
                        break;
                    };
                    if !lt_has_arrange || c_now.isfloating {
                        self.resize(sel_win, nx, ny, c_now.w, c_now.h, true);
                    }
                }
                _ => {}
            }
        }
        self.x11.ungrab_pointer();
        if let Some(c_end) = self.clients.get(&sel_win).cloned() {
            let target_mon = self.rect_to_mon(c_end.x, c_end.y, c_end.w, c_end.h);
            if target_mon != self.selmon {
                self.send_mon(sel_win, target_mon);
                let old_sel = self.mons.get(self.selmon).and_then(|m| m.sel);
                self.unfocus(old_sel, false);
                self.selmon = target_mon;
                self.focus(None);
                self.sync_systray_after_mon_switch();
            }
        }
    }

    fn resize_mouse(&mut self) {
        let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel) else {
            return;
        };
        let Some(c0) = self.clients.get(&sel_win).cloned() else {
            return;
        };
        if c0.isfullscreen {
            return;
        }
        self.restack(self.selmon);
        let ocx = c0.x;
        let ocy = c0.y;
        let root = self.x11.root();
        if !self.x11.grab_pointer(root, MOUSE_MASK, CursorKind::Resize) {
            return;
        }
        let bw0 = c0.effective_border_width();
        self.x11
            .warp_pointer(sel_win, c0.w + bw0 - 1, c0.h + bw0 - 1);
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
                    if pure::should_throttle_motion(last_time, t, self.cfg.refreshrate) {
                        continue;
                    }
                    last_time = t;
                    let Some(c) = self.clients.get(&sel_win).cloned() else {
                        break;
                    };
                    let Some(sm) = self.mons.get(self.selmon).cloned() else {
                        break;
                    };
                    let Some(cm) = self.mons.get(c.mon).cloned() else {
                        break;
                    };
                    let bw = c.effective_border_width();
                    let nw = (mx - ocx - 2 * bw + 1).max(1);
                    let nh = (my - ocy - 2 * bw + 1).max(1);
                    let lt_has_arrange = sm.cur_layout().has_arrange();
                    if cm.wx + nw >= sm.wx
                        && cm.wx + nw <= sm.wx + sm.ww
                        && cm.wy + nh >= sm.wy
                        && cm.wy + nh <= sm.wy + sm.wh
                        && !c.isfloating
                        && lt_has_arrange
                        && ((nw - c.w).abs() > self.cfg.snap || (nh - c.h).abs() > self.cfg.snap)
                    {
                        self.toggle_floating_win(sel_win);
                    }
                    let Some(c_now) = self.clients.get(&sel_win).cloned() else {
                        break;
                    };
                    if !lt_has_arrange || c_now.isfloating {
                        self.resize(sel_win, c_now.x, c_now.y, nw, nh, true);
                    }
                }
                _ => {}
            }
        }
        if let Some(c_end) = self.clients.get(&sel_win).cloned() {
            let bw_end = c_end.effective_border_width();
            self.x11
                .warp_pointer(sel_win, c_end.w + bw_end - 1, c_end.h + bw_end - 1);
        }
        self.x11.ungrab_pointer();
        self.x11.drain_enter_notify();
        if let Some(c_end) = self.clients.get(&sel_win).cloned() {
            let target_mon = self.rect_to_mon(c_end.x, c_end.y, c_end.w, c_end.h);
            if target_mon != self.selmon {
                self.send_mon(sel_win, target_mon);
                let old_sel = self.mons.get(self.selmon).and_then(|m| m.sel);
                self.unfocus(old_sel, false);
                self.selmon = target_mon;
                self.focus(None);
                self.sync_systray_after_mon_switch();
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
                if mon_id != self.selmon {
                    let prev_sel = self.mons.get(self.selmon).and_then(|m| m.sel);
                    self.unfocus(prev_sel, true);
                    self.selmon = mon_id;
                    self.focus(None);
                    self.sync_systray_after_mon_switch();
                }
                let Some(m) = self.mons.get(self.selmon).cloned() else {
                    return;
                };
                let mut click = ClickTarget::RootWin;
                let mut tag_mask_arg = 0u32;
                if win == m.barwin {
                    let mut occ = 0u32;
                    for &cw in &m.clients {
                        if let Some(c) = self.clients.get(&cw)
                            && c.tags != 255
                        {
                            occ |= c.tags;
                        }
                    }
                    let mut x = 0i32;
                    let mut hit_idx = None;
                    for i in 0..self.cfg.tags.len() {
                        let bit = 1u32 << (i as u32);
                        if (occ & bit) != 0 || (m.cur_tagset() & bit) != 0 {
                            let tag_name = self.cfg.tags[i].clone();
                            x += self.text_w(&tag_name);
                            if bx < x {
                                hit_idx = Some(i);
                                break;
                            }
                        }
                    }
                    let lt_w = self.text_w(&m.ltsymbol);
                    let stw = if self.cfg.show_systray
                        && self.systray_to_mon(Some(self.selmon)) == Some(self.selmon)
                        && !self.cfg.systray_on_left
                    {
                        self.get_systray_width()
                    } else {
                        0
                    };
                    let stext = self.stext.clone();
                    let st_w = self.text_w(&stext);
                    if let Some(i) = hit_idx {
                        click = ClickTarget::TagBar;
                        tag_mask_arg = 1u32 << (i as u32);
                    } else if bx < x + lt_w {
                        click = ClickTarget::LtSymbol;
                    } else if bx > m.ww - stw - st_w + self.lrpad - 2 {
                        click = ClickTarget::StatusText;
                    } else {
                        click = ClickTarget::WinTitle;
                    }
                } else if self.clients.contains_key(&win) {
                    self.focus(Some(win));
                    self.restack(self.selmon);
                    self.x11.allow_events_replay_pointer();
                    click = ClickTarget::ClientWin;
                }
                let nl = self.numlockmask;
                let clean_state = pure::clean_mask(nl, state);
                let actions: Vec<Action> = self
                    .cfg
                    .buttons
                    .iter()
                    .filter(|b| {
                        b.click == click
                            && b.button == button
                            && pure::clean_mask(nl, b.mask) == clean_state
                    })
                    .map(|b| b.action.clone())
                    .collect();
                for act in actions {
                    let arg = (click == ClickTarget::TagBar).then_some(tag_mask_arg);
                    self.run_action(act, arg);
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
                if self.cfg.show_systray
                    && self.systray_win == Some(win)
                    && message_type == self.netatoms.system_tray_op
                {
                    if data[1] == SYSTEM_TRAY_REQUEST_DOCK {
                        let d2 = data[2];
                        if d2 == NONE_WIN || self.win_to_systray_icon(d2).is_some() {
                            return;
                        }
                        let Some(tray_win) = self.systray_win else {
                            return;
                        };
                        let root = self.x11.root();
                        if d2 == tray_win
                            || d2 == root
                            || d2 == self.wmcheckwin
                            || self.clients.contains_key(&d2)
                            || self.mons.iter().any(|m| m.barwin == d2)
                        {
                            return;
                        }
                        let tray_mon = self.systray_to_mon(None).unwrap_or(self.selmon);
                        let (ww, wh, wbw) = match self.x11.get_window_attributes(d2) {
                            Some(wa) => (wa.width, wa.height, wa.border_width),
                            None => (self.bh, self.bh, 0),
                        };
                        let mut icon0 = Client::new(d2);
                        icon0.mon = tray_mon;
                        icon0.w = ww;
                        icon0.oldw = ww;
                        icon0.h = wh;
                        icon0.oldh = wh;
                        icon0.oldbw = wbw;
                        icon0.isfloating = true;
                        icon0.tags = 1;
                        let icon = self.read_size_hints(d2, icon0);
                        self.systray_icons.insert(0, icon);
                        self.update_systray_icon_geom(d2, ww, wh);
                        self.x11.add_to_save_set(d2);
                        self.x11.select_input(
                            d2,
                            STRUCTURE_NOTIFY_MASK | PROPERTY_CHANGE_MASK | RESIZE_REDIRECT_MASK,
                        );
                        self.x11.reparent_window(d2, tray_win, 0, 0);
                        self.x11
                            .change_window_back_pixel_scheme(d2, ColorSchemeId::Norm);
                        let xembed = self.xatoms.xembed;
                        for msg in [
                            XEMBED_EMBEDDED_NOTIFY,
                            XEMBED_FOCUS_IN,
                            XEMBED_WINDOW_ACTIVATE,
                            XEMBED_MODALITY_ON,
                        ] {
                            self.send_event(
                                d2,
                                xembed,
                                STRUCTURE_NOTIFY_MASK,
                                [CURRENT_TIME, msg, 0, tray_win, XEMBED_EMBEDDED_VERSION],
                            );
                        }
                        self.x11.sync(false);
                        self.draw_bar(tray_mon);
                        self.update_systray();
                        self.set_client_state(d2, NORMAL_STATE);
                    }
                    return;
                }
                let Some(c) = self.clients.get(&win).cloned() else {
                    return;
                };
                if message_type == self.netatoms.wm_state {
                    if data[1] == self.netatoms.wm_fullscreen
                        || data[2] == self.netatoms.wm_fullscreen
                    {
                        self.set_fullscreen(win, data[0] == 1 || (data[0] == 2 && !c.isfullscreen));
                    }
                } else if message_type == self.netatoms.active_window {
                    let sel_win = self.mons.get(self.selmon).and_then(|m| m.sel);
                    if sel_win != Some(win) && !c.isurgent {
                        self.set_urgent(win, true);
                    }
                }
            }
            XEvent::ConfigureNotify { win, w, h, .. } => {
                if win == self.x11.root() {
                    let sw_new = w.max(1);
                    let sh_new = h.max(1);
                    let dirty = self.sw != sw_new || self.sh != sh_new;
                    self.sw = sw_new;
                    self.sh = sh_new;
                    let geom_changed = self.update_geom();
                    if geom_changed || dirty {
                        self.x11.drw_resize(sw_new, self.bh);
                        self.update_bars();
                        for mid in 0..self.mons.len() {
                            if let Some(m) = self.mons.get(mid).cloned() {
                                for cw in m.clients {
                                    if self
                                        .clients
                                        .get(&cw)
                                        .is_some_and(|c| c.isfullscreen)
                                    {
                                        self.resize_client(cw, m.mx, m.my, m.mw, m.mh, true);
                                    }
                                }
                                self.resize_bar_win(mid);
                            }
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
                if let Some(c) = self.clients.get(&win).cloned() {
                    if (value_mask & CW_BORDER_WIDTH) != 0 {
                        if c.isfullscreen {
                            self.configure(&c);
                        } else if let Some(cl) = self.clients.get_mut(&win) {
                            cl.bw = bw.max(0);
                        }
                    } else if let Some(m) = self.mons.get(c.mon).cloned() {
                        if !c.isfullscreen && (c.isfloating || !m.cur_layout().has_arrange()) {
                            let mut oldx = c.oldx;
                            let mut oldy = c.oldy;
                            let mut oldw = c.oldw;
                            let mut oldh = c.oldh;
                            let mut nx = c.x;
                            let mut ny = c.y;
                            let mut nw = c.w;
                            let mut nh = c.h;
                            if (value_mask & CW_X) != 0 {
                                oldx = c.x;
                                nx = m.mx + x;
                            }
                            if (value_mask & CW_Y) != 0 {
                                oldy = c.y;
                                ny = m.my + y;
                            }
                            if (value_mask & CW_WIDTH) != 0 {
                                oldw = c.w;
                                nw = w.max(1);
                            }
                            if (value_mask & CW_HEIGHT) != 0 {
                                oldh = c.h;
                                nh = h.max(1);
                            }
                            let eff_bw = c.effective_border_width();
                            if nx + nw > m.mx + m.mw && c.isfloating {
                                nx = m.mx + (m.mw / 2 - pure::client_width(nw, eff_bw) / 2);
                            }
                            if ny + nh > m.my + m.mh && c.isfloating {
                                ny = m.my + (m.mh / 2 - pure::client_height(nh, eff_bw) / 2);
                            }
                            if let Some(cl) = self.clients.get_mut(&win) {
                                cl.oldx = oldx;
                                cl.oldy = oldy;
                                cl.oldw = oldw;
                                cl.oldh = oldh;
                                cl.x = nx;
                                cl.y = ny;
                                cl.w = nw;
                                cl.h = nh;
                            }
                            if (value_mask & (CW_X | CW_Y)) != 0
                                && (value_mask & (CW_WIDTH | CW_HEIGHT)) == 0
                                && let Some(c1) = self.clients.get(&win).cloned()
                            {
                                self.configure(&c1);
                            }
                            if let Some(c1) = self.clients.get(&win)
                                && Self::is_client_visible(c1, &m)
                            {
                                self.x11
                                    .move_resize_window(win, nx, ny, nw as u32, nh as u32);
                            }
                        } else {
                            self.configure(&c);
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
                if self.clients.contains_key(&win) {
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
                let c_mon_opt = self.clients.get(&win).map(|c| c.mon);
                let mon_id = match c_mon_opt {
                    Some(mid) => mid,
                    None => self.win_to_mon(win),
                };
                let sel_win = self.mons.get(self.selmon).and_then(|m| m.sel);
                let switched_mon = mon_id != self.selmon;
                if switched_mon {
                    self.unfocus(sel_win, true);
                    self.selmon = mon_id;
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
                if let Some(sel_win) = self.mons.get(self.selmon).and_then(|m| m.sel)
                    && win != sel_win
                {
                    self.set_focus(sel_win);
                }
            }
            XEvent::KeyPress { keycode, state, .. } => {
                let ks = self.x11.keycode_to_keysym(keycode, 0);
                let nl = self.numlockmask;
                let clean_state = pure::clean_mask(nl, state);
                let actions: Vec<Action> = self
                    .cfg
                    .keys
                    .iter()
                    .filter(|kb| kb.keysym == ks && pure::clean_mask(nl, kb.modifier) == clean_state)
                    .map(|kb| kb.action.clone())
                    .collect();
                for act in actions {
                    self.run_action(act, None);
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
                    if let Some(tray_win) = self.systray_win {
                        self.send_event(
                            ic_win,
                            self.xatoms.xembed,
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
                    if !self.clients.contains_key(&win) {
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
                if self.last_motion_mon.is_some()
                    && self.last_motion_mon != Some(mon_id)
                    && mon_id != self.selmon
                {
                    let prev_sel = self.mons.get(self.selmon).and_then(|m| m.sel);
                    self.unfocus(prev_sel, true);
                    self.selmon = mon_id;
                    self.focus(None);
                    self.sync_systray_after_mon_switch();
                }
                self.last_motion_mon = Some(mon_id);
            }
            XEvent::PropertyNotify { win, atom, state } => {
                if let Some(ic) = self.win_to_systray_icon(win).cloned() {
                    if atom == XA_WM_NORMAL_HINTS {
                        let ic_updated = self.read_size_hints(win, ic);
                        let (w, h) = (ic_updated.w, ic_updated.h);
                        for slot in &mut self.systray_icons {
                            if slot.win == win {
                                *slot = ic_updated.clone();
                            }
                        }
                        self.update_systray_icon_geom(win, w, h);
                    } else {
                        self.update_systray_icon_state(win, atom);
                    }
                    if let Some(st_mon) = self.systray_to_mon(None) {
                        self.draw_bar(st_mon);
                    }
                    self.update_systray();
                    return;
                }
                if win == self.x11.root() && atom == XA_WM_NAME {
                    self.update_status();
                } else if state == PROPERTY_DELETE {
                    // Ignore deleted properties on client windows.
                } else if let Some(c) = self.clients.get(&win).cloned() {
                    if atom == XA_WM_TRANSIENT_FOR {
                        if !c.isfloating
                            && !c.isfullscreen
                            && let Some(trans) = self.x11.get_transient_for_hint(win)
                            && self.clients.contains_key(&trans)
                        {
                            if let Some(cl) = self.clients.get_mut(&win) {
                                cl.isfloating = true;
                            }
                            if let Some(c_after) = self.clients.get(&win).cloned() {
                                let (_, nx, ny, nw, nh) = self.apply_size_hints(
                                    win,
                                    c_after.x,
                                    c_after.y,
                                    c_after.w,
                                    c_after.h,
                                    false,
                                );
                                self.resize_client(win, nx, ny, nw, nh, false);
                            }
                            self.x11.raise_window(win);
                            self.arrange(Some(c.mon));
                        }
                    } else if atom == XA_WM_NORMAL_HINTS {
                        if let Some(cl) = self.clients.get_mut(&win) {
                            cl.hintsvalid = false;
                        }
                    } else if atom == XA_WM_HINTS {
                        self.update_wm_hints(win);
                        self.draw_bars();
                    }
                    if atom == XA_WM_NAME || atom == self.netatoms.wm_name {
                        self.update_title(win);
                        if self.mons.get(c.mon).is_some_and(|cm| cm.sel == Some(win)) {
                            self.draw_bar(c.mon);
                        }
                    }
                    if atom == self.netatoms.wm_window_type {
                        let was_float = c.isfloating;
                        self.update_window_type(win);
                        if let Some(c_after) = self.clients.get(&win).cloned()
                            && !was_float
                            && c_after.isfloating
                            && !c_after.isfullscreen
                        {
                            let (_, nx, ny, nw, nh) = self.apply_size_hints(
                                win,
                                c_after.x,
                                c_after.y,
                                c_after.w,
                                c_after.h,
                                false,
                            );
                            self.resize_client(win, nx, ny, nw, nh, false);
                            self.x11.raise_window(win);
                            self.arrange(Some(c_after.mon));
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
                if self.clients.contains_key(&win) {
                    if send_event {
                        self.set_client_state(win, WITHDRAWN_STATE);
                    } else {
                        self.unmanage(win, false);
                    }
                } else if let Some(ic) = self.win_to_systray_icon(win)
                    && ic.tags != 0
                {
                    self.x11.map_raised(win);
                    self.update_systray();
                }
            }
            XEvent::ButtonRelease { .. } | XEvent::Other { .. } => {}
        }
    }

    /// Adopt existing viewable or iconic non-override-redirect top-level windows at startup.
    pub fn scan(&mut self) {
        let root = self.x11.root();
        let wins = self.x11.query_tree(root);
        let mut transients = Vec::new();
        for &w in &wins {
            if w == self.wmcheckwin
                || self.systray_win == Some(w)
                || self.mons.iter().any(|m| m.barwin == w)
            {
                continue;
            }
            let Some(wa) = self.x11.get_window_attributes(w) else {
                continue;
            };
            if wa.override_redirect {
                continue;
            }
            if self.x11.get_transient_for_hint(w).is_some() {
                transients.push((w, wa));
                continue;
            }
            if wa.map_state == IS_VIEWABLE
                || self.x11.get_state(w, self.wmatoms.state) == ICONIC_STATE
            {
                self.manage(w, wa);
            }
        }
        for (w, wa) in transients {
            if !self.clients.contains_key(&w)
                && (wa.map_state == IS_VIEWABLE
                    || self.x11.get_state(w, self.wmatoms.state) == ICONIC_STATE)
            {
                self.manage(w, wa);
            }
        }
    }

    /// Execute external `autostart_blocking` / `autostart` scripts if present, or otherwise
    /// launch the built-in Rust autostart sequence (including the native Rust status bar).
    /// Set `DWM_NO_AUTOSTART=1` to skip autostart entirely.
    pub fn run_autostart(&mut self) {
        if std::env::var("DWM_NO_AUTOSTART").is_ok_and(|v| !v.is_empty() && v != "0") {
            return;
        }
        let home = std::env::var("HOME").ok();
        let xdg = std::env::var("XDG_DATA_HOME").ok();
        let data_dir = util::resolve_autostart_dir(home.as_deref(), xdg.as_deref(), Path::is_dir);

        let mut ran_override_script = false;
        if let Some(dir) = data_dir.as_deref() {
            let block_path = dir.join("autostart_blocking");
            if util::is_executable(&block_path) {
                let _ = self
                    .x11
                    .spawn_wait(&[block_path.to_string_lossy().into_owned()]);
            }
            let async_path = dir.join("autostart");
            if util::is_executable(&async_path) {
                self.x11
                    .spawn(&[async_path.to_string_lossy().into_owned()]);
                ran_override_script = true;
            }
        }

        if !ran_override_script && self.cfg.autostart.enable_builtin {
            if self.cfg.autostart.enable_bar {
                self.enable_builtin_bar(self.cfg.autostart.bar.clone());
            }
            let handle = autostart::launch_builtin_autostart(
                &self.cfg.autostart,
                home.map(PathBuf::from),
                data_dir,
                None,
            );
            self.autostart_handle = Some(handle);
        }
    }

    /// Enable the built-in status bar collector directly inside `dwm`'s main event loop
    /// (zero extra threads and zero second X11 connection).
    pub fn enable_builtin_bar(&mut self, cfg: BarConfig) {
        let now = Instant::now();
        let mut collector = BarCollector::new(cfg, SystemBarDataSource::new());
        collector.prime_nonblocking(now);
        self.bar_collector = Some(collector);
        if self.bar_buf.capacity() < 64 {
            self.bar_buf.reserve(64);
        }
        self.next_bar_tick = Some(now);
    }

    /// Collect and render a scheduled built-in status bar tick at `now`.
    /// Returns `true` if the status text changed and the bar was redrawn.
    pub fn tick_builtin_bar(&mut self, now: Instant) -> bool {
        let Some(collector) = self.bar_collector.as_mut() else {
            return false;
        };
        collector.collect_scheduled_into(now, &mut self.bar_buf);
        let delay = collector.next_wakeup_delay(now);
        self.next_bar_tick = Some(now + delay);

        if self.bar_buf != self.stext {
            self.stext.clear();
            self.stext.push_str(&self.bar_buf);
            self.draw_bar(self.selmon);
            return true;
        }
        false
    }

    fn next_bar_tick_timeout(&self) -> Option<Duration> {
        let due = self.next_bar_tick?;
        Some(due.saturating_duration_since(Instant::now()))
    }

    /// Main X11 event loop (also driving the built-in status bar when enabled).
    pub fn run_loop(&mut self) {
        if self.bar_collector.is_some() {
            self.tick_builtin_bar(Instant::now());
        }
        while self.running {
            let timeout = self.next_bar_tick_timeout();
            match self.x11.next_event_timeout(timeout) {
                NextEvent::Event(ev) => {
                    self.handle_event(ev);
                    if self.bar_collector.is_some() {
                        let now = Instant::now();
                        if self.next_bar_tick.is_some_and(|due| now >= due) {
                            self.tick_builtin_bar(now);
                        }
                    }
                }
                NextEvent::Timeout => {
                    self.tick_builtin_bar(Instant::now());
                }
                NextEvent::Closed => break,
            }
        }
    }

    /// Stop background autostart threads, release built-in bar resources, unmanage all clients,
    /// destroy bars/systray/wmcheckwin, and restore focus before exit.
    pub fn cleanup(&mut self) {
        self.bar_collector = None;
        self.next_bar_tick = None;
        if let Some(mut handle) = self.autostart_handle.take() {
            handle.stop();
        }
        self.run_action(Action::View(u32::MAX), None);
        let tag_mask = self.cfg.tag_mask();
        for m in &mut self.mons {
            m.set_cur_tagset(tag_mask);
            m.set_cur_layout(LayoutKind::Floating);
        }
        self.arrange(None);
        for mid in 0..self.mons.len() {
            let stack = self.mons[mid].stack.clone();
            for sw in stack {
                self.unmanage(sw, false);
            }
        }
        let root = self.x11.root();
        self.x11.ungrab_key(ANY_KEY, ANY_MODIFIER, root);
        for m in &self.mons {
            if m.barwin != NONE_WIN {
                self.x11.unmap_window(m.barwin);
                self.x11.destroy_window(m.barwin);
            }
        }
        if self.cfg.show_systray
            && let Some(tw) = self.systray_win.take()
        {
            self.x11.unmap_window(tw);
            self.x11.destroy_window(tw);
        }
        self.x11.destroy_window(self.wmcheckwin);
        self.x11.sync(false);
        self.x11.set_input_focus(POINTER_ROOT);
        self.x11.delete_property(root, self.netatoms.active_window);
    }
}
