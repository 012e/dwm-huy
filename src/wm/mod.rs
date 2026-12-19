//! Core window manager state machine.
//!
//! Generic over [`X11Backend`] so production runs against `x11rb` + `Drw` while
//! unit tests can drive every code path deterministically via [`crate::x11::mock::MockBackend`].

mod actions;
mod bar_ui;
mod client;
mod events;
mod layout;
mod mouse;
mod reload;
mod systray;

pub use reload::{
    ReloadState, SavedClient, SavedMonitor, SavedSystrayIcon, deserialize_reload_state,
    read_and_remove_reload_state, reload_state_path, resolve_restart_program,
    serialize_reload_state, write_reload_state,
};

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use crate::autostart::{self, AutostartHandle};
use crate::bar::{BarConfig, BarWorker};
use crate::config::Config;
use crate::pure;
use crate::types::{
    Action, Client, LayoutKind, MonId, Monitor, NetAtoms, Pertag, SystrayIcon, WmAtoms, XAtoms,
};
use crate::util;
use crate::x11::consts::*;
use crate::x11::{CursorKind, NextEvent, Window, X11Backend};

/// Create an initialized [`Monitor`] with per-tag defaults from `cfg`.
pub fn create_mon(id: MonId, num: i32, cfg: &Config) -> Monitor {
    let num_regular = cfg.tags.len();
    let nmasters = vec![cfg.nmaster; num_regular + 1];
    let mfacts = vec![cfg.mfact; num_regular + 1];
    let sellts = vec![false; num_regular + 1];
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

/// Pure window manager state separated from the X11 backend so hot-path rendering and event
/// handlers can borrow WM state alongside `&mut x11` without cloning `Monitor` or `Client`.
pub struct WmState {
    pub cfg: Config,
    pub wmcheckwin: Window,
    pub sw: i32,
    pub sh: i32,
    pub bh: i32,
    pub lrpad: i32,
    pub running: bool,
    pub restarting: bool,
    pub numlockmask: u32,
    pub stext: String,
    pub wmatoms: WmAtoms,
    pub netatoms: NetAtoms,
    pub xatoms: XAtoms,
    pub mons: Vec<Monitor>,
    pub selmon: MonId,
    pub clients: HashMap<Window, Client>,
    pub systray_win: Option<Window>,
    pub systray_icons: Vec<SystrayIcon>,
    pub last_motion_mon: Option<MonId>,
    pub last_layout: LayoutKind,
}

impl WmState {
    pub(crate) fn is_client_visible(c: &Client, m: &Monitor) -> bool {
        pure::is_visible(c.tags, m.cur_tagset(), c.issticky)
    }

    pub(crate) fn next_tiled(&self, mon: &Monitor) -> Vec<Window> {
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

    pub(crate) fn systray_to_mon(&self, m_opt: Option<MonId>) -> Option<MonId> {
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

    pub(crate) fn get_systray_width(&self) -> i32 {
        let widths: Vec<i32> = self
            .systray_icons
            .iter()
            .filter(|ic| ic.mapped)
            .map(|ic| ic.w)
            .collect();
        pure::compute_systray_width(&widths, self.cfg.systray_spacing, self.cfg.show_systray)
    }

    pub(crate) fn bar_systray_width(&self, mon_id: MonId) -> i32 {
        if self.cfg.show_systray
            && self.systray_to_mon(Some(mon_id)) == Some(mon_id)
            && !self.cfg.systray_on_left
        {
            self.get_systray_width()
        } else {
            0
        }
    }

    pub(crate) fn tag_occupancy(&self, mon: &Monitor) -> (u32, u32) {
        let all_tags = self.cfg.tag_mask();
        let mut occ = 0u32;
        let mut urg = 0u32;
        for &cw in &mon.clients {
            if let Some(c) = self.clients.get(&cw) {
                if c.tags != all_tags {
                    occ |= c.tags;
                }
                if c.isurgent {
                    urg |= c.tags;
                }
            }
        }
        (occ, urg)
    }
}

/// Complete dynamic window manager instance.
pub struct WindowManager<B: X11Backend> {
    pub x11: B,
    pub state: WmState,
    pub autostart_handle: Option<AutostartHandle>,
    bar_worker: Option<BarWorker>,
}

impl<B: X11Backend> Deref for WindowManager<B> {
    type Target = WmState;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl<B: X11Backend> DerefMut for WindowManager<B> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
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
        let state = WmState {
            cfg,
            wmcheckwin,
            sw,
            sh,
            bh,
            lrpad,
            running: true,
            restarting: false,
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
        };
        let mut wm = Self {
            x11,
            state,
            autostart_handle: None,
            bar_worker: None,
        };

        wm.update_geom();
        wm.update_bars();
        wm.state.stext = wm
            .x11
            .get_text_prop(root, XA_WM_NAME)
            .unwrap_or_else(|| format!("dwm-{}", util::VERSION));
        wm.update_systray();
        wm.grab_keys();
        wm.focus(None);
        wm
    }

    /// Adopt existing viewable or iconic non-override-redirect top-level windows at startup.
    pub fn scan(&mut self) {
        let root = self.x11.root();
        let wins = self.x11.query_tree(root);
        let mut transients = Vec::new();
        for &w in &wins {
            if w == self.state.wmcheckwin
                || self.state.systray_win == Some(w)
                || self.state.mons.iter().any(|m| m.barwin == w)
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
                || self.x11.get_state(w, self.state.wmatoms.state) == ICONIC_STATE
            {
                self.manage(w, wa);
            }
        }
        for (w, wa) in transients {
            if !self.state.clients.contains_key(&w)
                && (wa.map_state == IS_VIEWABLE
                    || self.x11.get_state(w, self.state.wmatoms.state) == ICONIC_STATE)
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
                self.x11.spawn(&[async_path.to_string_lossy().into_owned()]);
                ran_override_script = true;
            }
        }

        if !ran_override_script && self.state.cfg.autostart.enable_builtin {
            if self.state.cfg.autostart.enable_bar {
                self.enable_builtin_bar(self.state.cfg.autostart.bar.clone());
            }
            let handle = autostart::launch_builtin_autostart(
                &self.state.cfg.autostart,
                home.map(PathBuf::from),
                data_dir,
            );
            self.autostart_handle = Some(handle);
        }
    }

    /// Start the built-in status bar collector on a dedicated background thread so blocking
    /// system/PulseAudio probes never stall the X11 event loop.
    pub fn enable_builtin_bar(&mut self, cfg: BarConfig) {
        if let Some(mut prev) = self.bar_worker.take() {
            prev.stop();
        }
        let (worker, wake_rx) = BarWorker::spawn(cfg);
        self.x11.set_wake_stream(wake_rx);
        self.bar_worker = Some(worker);
    }

    /// Apply any updated status bar text published by the background bar worker.
    /// Returns `true` if `stext` changed and the bar was redrawn.
    pub fn poll_builtin_bar(&mut self) -> bool {
        let Some(latest) = self.bar_worker.as_ref().and_then(BarWorker::take_latest) else {
            return false;
        };
        if latest != self.state.stext {
            self.state.stext = latest;
            self.draw_bar(self.state.selmon);
            return true;
        }
        false
    }

    /// Main X11 event loop, waking on X11 events or background status bar updates.
    pub fn run_loop(&mut self) {
        self.poll_builtin_bar();
        while self.state.running {
            match self.x11.next_event_timeout(None) {
                NextEvent::Event(ev) => {
                    self.handle_event(ev);
                    self.poll_builtin_bar();
                }
                NextEvent::Wake | NextEvent::Timeout => {
                    self.poll_builtin_bar();
                }
                NextEvent::Closed => break,
            }
        }
    }

    /// Stop background autostart and status bar threads, unmanage all clients,
    /// destroy bars/systray/wmcheckwin, and restore focus before exit.
    pub fn cleanup(&mut self) {
        if self.state.restarting {
            self.cleanup_for_restart();
            return;
        }
        self.x11.set_wake_stream(None);
        if let Some(mut worker) = self.bar_worker.take() {
            worker.stop();
        }
        if let Some(mut handle) = self.autostart_handle.take() {
            handle.stop();
        }
        self.run_action(Action::View(u32::MAX), None);
        let tag_mask = self.state.cfg.tag_mask();
        for m in &mut self.state.mons {
            m.set_cur_tagset(tag_mask);
            m.set_cur_layout(LayoutKind::Floating);
        }
        self.arrange(None);
        for mid in 0..self.state.mons.len() {
            let stack = self.state.mons[mid].stack.clone();
            for sw in stack {
                self.unmanage(sw, false);
            }
        }
        let root = self.x11.root();
        self.x11.ungrab_key(ANY_KEY, ANY_MODIFIER, root);
        for m in &self.state.mons {
            if m.barwin != NONE_WIN {
                self.x11.unmap_window(m.barwin);
                self.x11.destroy_window(m.barwin);
            }
        }
        if self.state.cfg.show_systray
            && let Some(tw) = self.state.systray_win.take()
        {
            self.x11.unmap_window(tw);
            self.x11.destroy_window(tw);
        }
        self.x11.destroy_window(self.state.wmcheckwin);
        self.x11.sync(false);
        self.x11.set_input_focus(POINTER_ROOT);
        self.x11
            .delete_property(root, self.state.netatoms.active_window);
    }
}
