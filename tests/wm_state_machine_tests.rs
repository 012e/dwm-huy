//! Exhaustive unit tests for the `WindowManager` state machine using `MockBackend`.

use dwm::config::Config;
use dwm::types::{Action, LayoutKind, OsdAction};
use dwm::util;
use dwm::wm::WindowManager;
use dwm::x11::consts::*;
use dwm::x11::mock::{DrawOp, MockBackend, MockWindow};
use dwm::x11::{ColorSchemeId, ErrorHandlerMode, RawRect, Window, WmHints, WmNormalHints, XEvent};

fn make_wm() -> WindowManager<MockBackend> {
    let backend = MockBackend::new(1920, 1080);
    WindowManager::new(backend, Config::default())
}

fn make_wm_with(backend: MockBackend, cfg: Config) -> WindowManager<MockBackend> {
    WindowManager::new(backend, cfg)
}

fn spawn_client(wm: &mut WindowManager<MockBackend>, mw: MockWindow) -> Window {
    let w = wm.x11.add_window(mw);
    wm.handle_event(XEvent::MapRequest { win: w });
    w
}

fn basic_window(title: &str) -> MockWindow {
    let mut mw = MockWindow {
        x: 10,
        y: 10,
        w: 400,
        h: 300,
        bw: 0,
        ..Default::default()
    };
    mw.text_props.insert(XA_WM_NAME, title.to_string());
    mw
}

#[test]
fn startup_registers_ewmh_systray_bars_and_keys() {
    let wm = make_wm();
    let root = wm.x11.root;
    let root_w = &wm.x11.windows[&root];

    assert_eq!(
        root_w.window_props[&wm.netatoms.wm_check],
        vec![wm.wmcheckwin]
    );
    assert_eq!(
        wm.x11.windows[&wm.wmcheckwin].text_props[&wm.netatoms.wm_name],
        "dwm"
    );
    assert!(root_w.atom_props[&wm.netatoms.supported].contains(&wm.netatoms.wm_fullscreen));
    assert!(root_w.atom_props[&wm.netatoms.supported].contains(&wm.netatoms.system_tray));
    assert_eq!(wm.stext, format!("dwm-{}", util::VERSION));

    let tray_win = wm.systray_win.expect("systray created");
    assert_eq!(wm.x11.selections[&wm.netatoms.system_tray], tray_win);
    assert!(wm.x11.sent_messages.iter().any(|m| {
        m.win == root
            && m.msg_type == wm.xatoms.manager
            && m.data[1] == wm.netatoms.system_tray
            && m.data[2] == tray_win
    }));

    assert_eq!(wm.mons.len(), 1);
    assert_ne!(wm.mons[0].barwin, NONE_WIN);
    assert_eq!(wm.mons[0].wy, wm.bh);
    assert_eq!(wm.mons[0].wh, 1080 - wm.bh);
    assert!(!wm.x11.grabbed_keys.is_empty());
    assert_eq!(wm.numlockmask, MOD2_MASK);
}

#[test]
fn scan_adopts_viewable_iconic_and_transient_but_ignores_override_redirect() {
    let mut backend = MockBackend::new(1920, 1080);
    let w_view = backend.add_window(MockWindow {
        w: 200,
        h: 150,
        mapped: true,
        ..Default::default()
    });
    let w_trans = backend.add_window(MockWindow {
        w: 120,
        h: 90,
        mapped: true,
        transient_for: Some(w_view),
        ..Default::default()
    });
    let w_iconic = backend.add_window(MockWindow {
        w: 200,
        h: 150,
        mapped: false,
        wm_state: Some(ICONIC_STATE),
        ..Default::default()
    });
    let w_override = backend.add_window(MockWindow {
        w: 50,
        h: 50,
        mapped: true,
        override_redirect: true,
        ..Default::default()
    });
    let w_withdrawn = backend.add_window(MockWindow {
        w: 50,
        h: 50,
        mapped: false,
        wm_state: Some(WITHDRAWN_STATE),
        ..Default::default()
    });

    let mut wm = make_wm_with(backend, Config::default());
    wm.scan();

    assert!(wm.clients.contains_key(&w_view));
    assert!(wm.clients.contains_key(&w_trans));
    assert!(wm.clients.contains_key(&w_iconic));
    assert!(!wm.clients.contains_key(&w_override));
    assert!(!wm.clients.contains_key(&w_withdrawn));
    assert!(wm.clients[&w_trans].isfloating);
    assert_eq!(wm.clients[&w_trans].tags, wm.clients[&w_view].tags);
}

#[test]
fn monocle_tile_mfact_nmaster_zoom_and_focus_stack() {
    let mut wm = make_wm();
    let w1 = spawn_client(&mut wm, basic_window("win1"));
    let w2 = spawn_client(&mut wm, basic_window("win2"));

    // Tag 0 starts in Monocle: w2 is focused & visible with noborder (bw=0), w1 is moved off-screen
    assert_eq!(wm.mons[0].cur_layout(), LayoutKind::Monocle);
    assert_eq!(wm.mons[0].sel, Some(w2));
    assert_eq!(wm.mons[0].ltsymbol, "[M] [1/2]");
    assert_eq!(wm.x11.windows[&w2].bw, 0);
    assert!(wm.x11.windows[&w2].x >= 0);
    assert!(wm.x11.windows[&w1].x < 0);

    // FocusStack +1 switches to w1
    wm.run_action(Action::FocusStack(1), None);
    assert_eq!(wm.mons[0].sel, Some(w1));
    assert_eq!(wm.mons[0].ltsymbol, "[M] [2/2]");
    assert!(wm.x11.windows[&w1].x >= 0);
    assert!(wm.x11.windows[&w2].x < 0);

    // Switch to Tile layout: both visible with bw=1, w2 is master (attached at head)
    wm.run_action(Action::SetLayout(Some(LayoutKind::Tile)), None);
    assert_eq!(wm.mons[0].cur_layout(), LayoutKind::Tile);
    assert_eq!(wm.x11.windows[&w2].x, 0);
    assert!(wm.x11.windows[&w1].x > 0);
    assert_eq!(wm.x11.windows[&w1].bw, 1);
    assert_eq!(wm.x11.windows[&w2].bw, 1);

    // SetMfact relative, out-of-range rejection, absolute (> 1.0), and reset (0.0)
    let master_w = wm.x11.windows[&w2].w;
    wm.run_action(Action::SetMfact(-0.05), None);
    assert!(wm.x11.windows[&w2].w < master_w);
    let saved_mfact = wm.mons[0].mfact;
    wm.run_action(Action::SetMfact(-0.9), None); // out of range < 0.05
    assert_eq!(wm.mons[0].mfact, saved_mfact);
    wm.run_action(Action::SetMfact(1.7), None); // absolute 0.7
    assert!((wm.mons[0].mfact - 0.7).abs() < 1e-9);
    wm.run_action(Action::SetMfact(0.0), None); // reset to default 0.55
    assert!((wm.mons[0].mfact - 0.55).abs() < 1e-9);

    // Zoom w1 (stack) -> becomes master (x == 0)
    wm.focus(Some(w1));
    wm.run_action(Action::Zoom, None);
    assert_eq!(wm.mons[0].clients[0], w1);
    assert_eq!(wm.x11.windows[&w1].x, 0);
    assert!(wm.x11.windows[&w2].x > 0);

    // Zoom while already master swaps with second tiled window
    wm.run_action(Action::Zoom, None);
    assert_eq!(wm.mons[0].clients[0], w2);

    // IncNmaster(-1) sets nmaster=0 -> vertical full-width stack
    wm.run_action(Action::IncNmaster(-1), None);
    assert_eq!(wm.mons[0].nmaster, 0);
    assert_eq!(wm.x11.windows[&w1].x, 0);
    assert_eq!(wm.x11.windows[&w2].x, 0);
    // Clamps at 0
    wm.run_action(Action::IncNmaster(-5), None);
    assert_eq!(wm.mons[0].nmaster, 0);

    // SetLayout(None) toggles back to previous layout (Monocle)
    wm.run_action(Action::SetLayout(None), None);
    assert_eq!(wm.mons[0].cur_layout(), LayoutKind::Monocle);
}

#[test]
fn rules_floatborderpx_scratchpads_and_toggle_floating() {
    let mut wm = make_wm();
    wm.run_action(Action::SetLayout(Some(LayoutKind::Tile)), None);
    let _bg = spawn_client(&mut wm, basic_window("bg"));

    // Firefox: tiled on tag 0 with floatBorderPx=3
    let mut ff_mw = basic_window("Firefox");
    ff_mw.class_name = "firefox".to_string();
    ff_mw.instance_name = "Navigator".to_string();
    let w_ff = spawn_client(&mut wm, ff_mw);
    assert!(!wm.clients[&w_ff].isfloating);
    assert_eq!(wm.x11.windows[&w_ff].bw, 1);

    // ToggleFloating applies floatborderpx=3 immediately, un-floating restores bw=1
    wm.run_action(Action::ToggleFloating, None);
    assert!(wm.clients[&w_ff].isfloating);
    assert_eq!(wm.x11.windows[&w_ff].bw, 3);
    wm.run_action(Action::ToggleFloating, None);
    assert!(!wm.clients[&w_ff].isfloating);
    assert_eq!(wm.x11.windows[&w_ff].bw, 1);

    // Gimp: floating 500x500 with floatborderpx=5
    let mut gimp_mw = basic_window("GNU Image");
    gimp_mw.class_name = "Gimp".to_string();
    let w_gimp = spawn_client(&mut wm, gimp_mw);
    assert!(wm.clients[&w_gimp].isfloating);
    assert_eq!(wm.x11.windows[&w_gimp].w, 500);
    assert_eq!(wm.x11.windows[&w_gimp].h, 500);
    assert_eq!(wm.x11.windows[&w_gimp].bw, 5);

    // Scratchpad toggle when absent -> spawns command & activates spTag 1
    wm.run_action(Action::ToggleScratch(1), None);
    assert_eq!(wm.x11.spawned_cmds.len(), 1);
    assert_eq!(wm.x11.spawned_cmds[0][0], "ghostty");
    assert_ne!(wm.mons[0].cur_tagset() & wm.cfg.sp_tag(1), 0);

    // Map floatyghostty scratchpad window
    let mut sp_mw = basic_window("tmux");
    sp_mw.class_name = "ghostty".to_string();
    sp_mw.instance_name = "floatyghostty".to_string();
    let w_sp = spawn_client(&mut wm, sp_mw);
    assert_eq!(wm.clients[&w_sp].tags, wm.cfg.sp_tag(1));
    assert!(wm.clients[&w_sp].isfloating);

    // ToggleScratch(1) hides scratchpad, second press shows & focuses it
    wm.run_action(Action::ToggleScratch(1), None);
    assert_eq!(wm.mons[0].cur_tagset() & wm.cfg.sp_tag(1), 0);
    assert!(wm.x11.windows[&w_sp].x < 0);
    wm.run_action(Action::ToggleScratch(1), None);
    assert_ne!(wm.mons[0].cur_tagset() & wm.cfg.sp_tag(1), 0);
    assert_eq!(wm.mons[0].sel, Some(w_sp));
    assert!(wm.x11.windows[&w_sp].x >= 0);
}

#[test]
fn tags_pertag_sticky_bar_and_fullscreen() {
    let mut wm = make_wm();
    let w0 = spawn_client(&mut wm, basic_window("tag0"));
    wm.run_action(Action::SetLayout(Some(LayoutKind::Tile)), None);
    wm.run_action(Action::SetMfact(0.1), None);
    let tag0_mfact = wm.mons[0].mfact;

    // Switch to tag 1 -> pertag restores default mfact=0.55 & tile layout
    wm.run_action(Action::View(1 << 1), None);
    assert!((wm.mons[0].mfact - 0.55).abs() < 1e-9);
    assert!(wm.x11.windows[&w0].x < 0);

    let w1 = spawn_client(&mut wm, basic_window("tag1"));
    // Single tiled window gets noborder (bw=0)
    assert_eq!(wm.x11.windows[&w1].bw, 0);

    // Sticky window stays visible when switching tags and draws sticky polygon on bar
    wm.run_action(Action::ToggleSticky, None);
    assert!(wm.clients[&w1].issticky);
    wm.x11.draw_ops.clear();
    wm.run_action(Action::View(1 << 0), None);
    assert!((wm.mons[0].mfact - tag0_mfact).abs() < 1e-9);
    assert!(wm.x11.windows[&w1].x >= 0);
    assert!(
        wm.x11
            .draw_ops
            .iter()
            .any(|op| matches!(op, DrawOp::Polygon { filled: false, .. }))
    );

    // View(0) swaps back to tag 1; sticky polygon is now filled because tag matches
    wm.x11.draw_ops.clear();
    wm.run_action(Action::View(0), None);
    assert_eq!(wm.mons[0].cur_tagset(), 1 << 1);
    wm.focus(Some(w1));
    assert!(
        wm.x11
            .draw_ops
            .iter()
            .any(|op| matches!(op, DrawOp::Polygon { filled: true, .. }))
    );

    // ToggleView & ToggleTag & Tag
    wm.run_action(Action::ToggleView(1 << 0), None);
    assert_eq!(wm.mons[0].cur_tagset(), (1 << 1) | (1 << 0));
    wm.run_action(Action::ToggleView(1 << 1), None);
    assert_eq!(wm.mons[0].cur_tagset(), 1 << 0);
    // Cannot toggle off last active tag
    wm.run_action(Action::ToggleView(1 << 0), None);
    assert_eq!(wm.mons[0].cur_tagset(), 1 << 0);

    wm.focus(Some(w0));
    wm.run_action(Action::ToggleTag(1 << 2), None);
    assert_eq!(wm.clients[&w0].tags, (1 << 0) | (1 << 2));
    wm.run_action(Action::Tag(1 << 3), None);
    assert_eq!(wm.clients[&w0].tags, 1 << 3);

    // ToggleBar hides bar & systray and restores cleanly
    let bh = wm.bh;
    wm.run_action(Action::ToggleBar, None);
    assert!(!wm.mons[0].showbar);
    assert_eq!(wm.mons[0].wy, 0);
    assert_eq!(wm.mons[0].bar_y, -bh);
    assert_eq!(wm.x11.windows[&wm.systray_win.unwrap()].y, -bh);
    wm.run_action(Action::ToggleBar, None);
    assert!(wm.mons[0].showbar);
    assert_eq!(wm.mons[0].wy, bh);

    // Action::Fullscreen toggles monocle + bar off and restores previous layout + bar on
    wm.run_action(Action::View(1 << 3), None);
    wm.run_action(Action::SetLayout(Some(LayoutKind::Tile)), None);
    wm.run_action(Action::Fullscreen, None);
    assert_eq!(wm.mons[0].cur_layout(), LayoutKind::Monocle);
    assert!(!wm.mons[0].showbar);
    wm.run_action(Action::Fullscreen, None);
    assert_eq!(wm.mons[0].cur_layout(), LayoutKind::Tile);
    assert!(wm.mons[0].showbar);

    // ToggleFullscr & lockfullscreen
    wm.focus(Some(w0));
    wm.run_action(Action::ToggleFullscr, None);
    assert!(wm.clients[&w0].isfullscreen);
    assert_eq!(wm.x11.windows[&w0].w, 1920);
    assert_eq!(wm.x11.windows[&w0].h, 1080);
    assert_eq!(wm.x11.windows[&w0].bw, 0);
    // FocusStack is blocked while fullscreen with lockfullscreen=true
    wm.run_action(Action::FocusStack(1), None);
    assert_eq!(wm.mons[0].sel, Some(w0));
    // ToggleFloating is ignored while fullscreen
    wm.run_action(Action::ToggleFloating, None);
    assert!(wm.clients[&w0].isfullscreen);
    // Exit fullscreen restores geometry
    wm.run_action(Action::ToggleFullscr, None);
    assert!(!wm.clients[&w0].isfullscreen);
}

#[test]
fn multi_monitor_xinerama_sendmon_focusmon_and_hot_unplug() {
    let mut backend = MockBackend::new(3840, 1080);
    backend.xinerama_screens = Some(vec![
        RawRect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        },
        RawRect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1080,
        },
    ]);
    backend.pointer_pos = Some((100, 100));

    let mut wm = make_wm_with(backend, Config::default());
    assert_eq!(wm.mons.len(), 2);
    assert_eq!(wm.selmon, 0);
    assert_eq!(wm.mons[1].mx, 1920);

    let w1 = spawn_client(&mut wm, basic_window("left"));
    wm.run_action(Action::ToggleFullscr, None);
    assert_eq!(wm.x11.windows[&w1].x, 0);

    // TagMon(+1) sends fullscreen window to monitor 1 and resizes it to monitor 1 bounds
    wm.run_action(Action::TagMon(1), None);
    assert_eq!(wm.clients[&w1].mon, 1);
    assert_eq!(wm.x11.windows[&w1].x, 1920);
    assert_eq!(wm.x11.windows[&w1].w, 1920);
    assert_eq!(wm.x11.windows[&w1].h, 1080);

    // FocusMon(+1) switches active monitor and moves sloppy systray
    wm.run_action(Action::FocusMon(1), None);
    assert_eq!(wm.selmon, 1);
    let tray_win = wm.systray_win.unwrap();
    assert!(wm.x11.windows[&tray_win].x >= 1920);

    // MotionNotify across monitor boundary switches selmon back to 0
    let root = wm.x11.root;
    wm.handle_event(XEvent::MotionNotify {
        win: root,
        x: 2000,
        y: 100,
        x_root: 2000,
        y_root: 100,
        time: 10,
    });
    wm.handle_event(XEvent::MotionNotify {
        win: root,
        x: 500,
        y: 100,
        x_root: 500,
        y_root: 100,
        time: 20,
    });
    assert_eq!(wm.selmon, 0);

    // EnterNotify on monitor 1 client switches selmon to 1
    wm.handle_event(XEvent::EnterNotify {
        win: w1,
        mode: NOTIFY_NORMAL,
        detail: 0,
    });
    assert_eq!(wm.selmon, 1);

    // Hot-unplug monitor 1 -> clients migrate to monitor 0, old barwin destroyed
    let old_bar1 = wm.mons[1].barwin;
    wm.x11.xinerama_screens = Some(vec![RawRect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    }]);
    wm.handle_event(XEvent::ConfigureNotify {
        win: root,
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    });
    assert_eq!(wm.mons.len(), 1);
    assert_eq!(wm.clients[&w1].mon, 0);
    assert!(!wm.x11.windows.contains_key(&old_bar1));
    assert_eq!(wm.x11.windows[&w1].x, 0);
}

#[test]
fn kill_client_graceful_vs_forced_and_unmanage() {
    let mut wm = make_wm();

    // Graceful client supporting WM_DELETE_WINDOW
    let mut mw_grace = basic_window("graceful");
    mw_grace.protocols.push(wm.wmatoms.delete);
    let w_grace = spawn_client(&mut wm, mw_grace);
    wm.x11.sent_messages.clear();
    wm.run_action(Action::KillClient, None);
    assert!(wm.x11.sent_messages.iter().any(|m| {
        m.win == w_grace && m.msg_type == wm.wmatoms.protocols && m.data[0] == wm.wmatoms.delete
    }));
    assert!(wm.x11.killed_clients.is_empty());

    // UnmapNotify (synthetic vs real)
    wm.handle_event(XEvent::UnmapNotify {
        win: w_grace,
        send_event: true,
    });
    assert_eq!(wm.x11.windows[&w_grace].wm_state, Some(WITHDRAWN_STATE));
    assert!(wm.clients.contains_key(&w_grace));

    wm.handle_event(XEvent::UnmapNotify {
        win: w_grace,
        send_event: false,
    });
    assert!(!wm.clients.contains_key(&w_grace));
    assert_eq!(wm.x11.error_handler_mode, ErrorHandlerMode::Normal);
    assert!(!wm.x11.server_grabbed);

    // Stubborn client without WM_DELETE_WINDOW -> XKillClient
    let w_stub = spawn_client(&mut wm, basic_window("stubborn"));
    wm.run_action(Action::KillClient, None);
    assert_eq!(wm.x11.killed_clients, vec![w_stub]);
    assert_eq!(wm.x11.close_down_destroy_all_count, 1);

    wm.handle_event(XEvent::DestroyNotify { win: w_stub });
    assert!(!wm.clients.contains_key(&w_stub));
}

#[test]
fn interactive_move_mouse_and_resize_mouse() {
    let mut backend = MockBackend::new(3840, 1080);
    backend.xinerama_screens = Some(vec![
        RawRect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        },
        RawRect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1080,
        },
    ]);
    backend.pointer_pos = Some((100, 100));
    let mut wm = make_wm_with(backend, Config::default());
    wm.run_action(Action::SetLayout(Some(LayoutKind::Tile)), None);

    // Create a tiled window and drag it past snap threshold -> auto-floats, moves to mon 1
    let w = spawn_client(&mut wm, basic_window("drag-me"));
    assert!(!wm.clients[&w].isfloating);

    wm.x11.mask_events.push_back(XEvent::MotionNotify {
        win: wm.x11.root,
        x: 200,
        y: 180,
        x_root: 200,
        y_root: 180,
        time: 100,
    });
    // Throttled event (within 8ms) should be skipped
    wm.x11.mask_events.push_back(XEvent::MotionNotify {
        win: wm.x11.root,
        x: 205,
        y: 185,
        x_root: 205,
        y_root: 185,
        time: 102,
    });
    // Expose mid-drag is handled cleanly
    wm.x11.mask_events.push_back(XEvent::Expose {
        win: wm.mons[0].barwin,
        count: 0,
    });
    // Drag across onto second monitor
    wm.x11.mask_events.push_back(XEvent::MotionNotify {
        win: wm.x11.root,
        x: 2400,
        y: 250,
        x_root: 2400,
        y_root: 250,
        time: 150,
    });
    wm.x11.mask_events.push_back(XEvent::ButtonRelease {
        win: wm.x11.root,
        x: 2400,
        y: 250,
        button: BUTTON1,
        state: 0,
    });

    wm.run_action(Action::MoveMouse, None);
    assert!(!wm.x11.pointer_grabbed);
    assert!(wm.clients[&w].isfloating);
    assert_eq!(wm.clients[&w].mon, 1);
    assert_eq!(wm.selmon, 1);

    // ResizeMouse on floating window
    let before_w = wm.clients[&w].w;
    let cx = wm.clients[&w].x;
    let cy = wm.clients[&w].y;
    wm.x11.mask_events.push_back(XEvent::MotionNotify {
        win: wm.x11.root,
        x: cx + before_w + 100,
        y: cy + 400,
        x_root: cx + before_w + 100,
        y_root: cy + 400,
        time: 200,
    });
    wm.x11.mask_events.push_back(XEvent::ButtonRelease {
        win: wm.x11.root,
        x: cx + before_w + 100,
        y: cy + 400,
        button: BUTTON3,
        state: 0,
    });
    wm.run_action(Action::ResizeMouse, None);
    assert!(wm.clients[&w].w > before_w);
    assert!(!wm.x11.warps.is_empty());
    assert!(wm.x11.drain_enter_count > 0);
}

#[test]
fn button_press_key_press_configure_request_and_property_notify() {
    let mut wm = make_wm();
    let w1 = spawn_client(&mut wm, basic_window("one"));
    wm.run_action(Action::View(1 << 2), None);
    let w2 = spawn_client(&mut wm, basic_window("two"));
    wm.run_action(Action::View(1 << 0), None);
    assert_eq!(wm.mons[0].cur_tagset(), 1 << 0);

    // Click on second visible tag box (tag 2, since vacant tag 1 is hidden!)
    let tag0_w = wm.x11.char_width as i32 + wm.lrpad;
    wm.handle_event(XEvent::ButtonPress {
        win: wm.mons[0].barwin,
        x: tag0_w + 5,
        y: 5,
        button: BUTTON1,
        state: 0,
    });
    assert_eq!(wm.mons[0].cur_tagset(), 1 << 2);
    assert_eq!(wm.mons[0].sel, Some(w2));

    // Button3 on tag 0 box toggleViews tag 0 alongside tag 2
    wm.handle_event(XEvent::ButtonPress {
        win: wm.mons[0].barwin,
        x: 5,
        y: 5,
        button: BUTTON3,
        state: 0,
    });
    assert_eq!(wm.mons[0].cur_tagset(), (1 << 2) | (1 << 0));

    // Button2 on StatusText spawns terminal
    let spawned_before = wm.x11.spawned_cmds.len();
    wm.handle_event(XEvent::ButtonPress {
        win: wm.mons[0].barwin,
        x: wm.mons[0].ww - 5,
        y: 5,
        button: BUTTON2,
        state: 0,
    });
    assert_eq!(wm.x11.spawned_cmds.len(), spawned_before + 1);
    assert_eq!(
        wm.x11.spawned_cmds.last().unwrap(),
        &vec!["ghosttmux".to_string()]
    );

    // KeyPress Super+t with NumLock + CapsLock still triggers Tile layout
    let kc_t = wm.x11.keycode_for(XK_T);
    wm.handle_event(XEvent::KeyPress {
        win: wm.x11.root,
        keycode: kc_t,
        state: MOD4_MASK | MOD2_MASK | LOCK_MASK,
    });
    assert_eq!(wm.mons[0].cur_layout(), LayoutKind::Tile);

    // MappingNotify re-grabs keys
    wm.x11.grabbed_keys.clear();
    wm.handle_event(XEvent::MappingNotify {
        win: wm.x11.root,
        request: MAPPING_KEYBOARD,
        first_keycode: 8,
        count: 248,
    });
    assert!(!wm.x11.grabbed_keys.is_empty());

    // ConfigureRequest on tiled client is rejected & sends synthetic ConfigureNotify
    let tiled_w = wm.clients[&w1].w;
    wm.x11.sent_configures.clear();
    wm.handle_event(XEvent::ConfigureRequest {
        win: w1,
        value_mask: CW_WIDTH | CW_HEIGHT,
        x: 0,
        y: 0,
        w: 333,
        h: 222,
        bw: 0,
        above: 0,
        detail: 0,
    });
    assert_eq!(wm.clients[&w1].w, tiled_w);
    assert!(wm.x11.sent_configures.iter().any(|c| c.win == w1));

    // PropertyNotify: dynamic WM_TRANSIENT_FOR floats w2, dynamic title updates name, root WM_NAME updates status
    wm.x11.windows.get_mut(&w2).unwrap().transient_for = Some(w1);
    wm.handle_event(XEvent::PropertyNotify {
        win: w2,
        atom: XA_WM_TRANSIENT_FOR,
        state: 0,
    });
    assert!(wm.clients[&w2].isfloating);

    // ConfigureRequest on floating client moves/resizes and centers offscreen request
    wm.handle_event(XEvent::ConfigureRequest {
        win: w2,
        value_mask: CW_X | CW_Y | CW_WIDTH | CW_HEIGHT,
        x: 5000,
        y: 5000,
        w: 400,
        h: 300,
        bw: 0,
        above: 0,
        detail: 0,
    });
    assert!(wm.clients[&w2].x < 1920 && wm.clients[&w2].y < 1080);

    // Root WM_NAME updates status bar text
    let root = wm.x11.root;
    wm.x11
        .windows
        .get_mut(&root)
        .unwrap()
        .text_props
        .insert(XA_WM_NAME, "CPU 12% 🚀".to_string());
    wm.handle_event(XEvent::PropertyNotify {
        win: root,
        atom: XA_WM_NAME,
        state: 0,
    });
    assert_eq!(wm.stext, "CPU 12% 🚀");

    // Client _NET_WM_NAME update & FocusIn steals focus back to sel
    let net_wm_name = wm.netatoms.wm_name;
    wm.x11
        .windows
        .get_mut(&w1)
        .unwrap()
        .text_props
        .insert(net_wm_name, "Renamed 🚀".to_string());
    wm.handle_event(XEvent::PropertyNotify {
        win: w1,
        atom: net_wm_name,
        state: 0,
    });
    assert_eq!(wm.clients[&w1].name, "Renamed 🚀");

    // _NET_ACTIVE_WINDOW client message on unfocused client sets urgency
    wm.focus(Some(w1));
    wm.x11.windows.get_mut(&w2).unwrap().wm_hints = Some(WmHints {
        flags: INPUT_HINT,
        input: true,
    });
    let active_atom = wm.netatoms.active_window;
    wm.handle_event(XEvent::ClientMessage {
        win: w2,
        message_type: active_atom,
        format: 32,
        data: [0; 5],
    });
    assert!(wm.clients[&w2].isurgent);
    // Focusing w2 clears urgency
    wm.focus(Some(w2));
    assert!(!wm.clients[&w2].isurgent);
    assert_eq!(wm.x11.windows[&w2].border_scheme, Some(ColorSchemeId::Sel));
    assert_eq!(wm.x11.windows[&w1].border_scheme, Some(ColorSchemeId::Norm));

    // FocusIn on non-selected window re-focuses selected window
    wm.x11.input_focus = w1;
    wm.handle_event(XEvent::FocusIn { win: w1 });
    assert_eq!(wm.x11.input_focus, w2);
}

#[test]
fn systray_full_lifecycle_and_edge_cases() {
    let mut wm = make_wm();
    let tray_win = wm.systray_win.unwrap();
    assert_eq!(
        wm.x11.windows[&tray_win]
            .cardinal_props
            .get(&wm.netatoms.system_tray_orientation),
        Some(&SYSTEM_TRAY_ORIENTATION_HORZ)
    );
    let op = wm.netatoms.system_tray_op;
    let xembed_info = wm.xatoms.xembed_info;

    // Dock icon 1
    let icon1 = wm.x11.add_window(MockWindow {
        w: 16,
        h: 16,
        xembed_info: Some(vec![0, XEMBED_MAPPED]),
        ..Default::default()
    });
    wm.handle_event(XEvent::ClientMessage {
        win: tray_win,
        message_type: op,
        format: 32,
        data: [0, SYSTEM_TRAY_REQUEST_DOCK, icon1, 0, 0],
    });
    assert_eq!(wm.systray_icons.len(), 1);
    assert_eq!(wm.x11.windows[&icon1].parent, tray_win);
    assert!(wm.x11.windows[&icon1].in_save_set);
    // Docking must not send XEMBED_MODALITY_ON (it makes GTK3 GtkPlug swallow all clicks)
    assert!(wm.x11.sent_messages.iter().any(|m| {
        m.win == icon1 && m.msg_type == wm.xatoms.xembed && m.data[1] == XEMBED_EMBEDDED_NOTIFY
    }));
    assert!(!wm.x11.sent_messages.iter().any(|m| {
        m.win == icon1 && m.msg_type == wm.xatoms.xembed && m.data[1] == XEMBED_MODALITY_ON
    }));
    let tray_w1 = wm.x11.windows[&tray_win].w;
    assert_eq!(tray_w1, wm.bh + 4);

    // Duplicate dock & malformed targets (tray_win, root, wmcheckwin, barwin, non-32 format) are ignored
    for bad in [
        icon1,
        NONE_WIN,
        tray_win,
        wm.x11.root,
        wm.wmcheckwin,
        wm.mons[0].barwin,
    ] {
        wm.handle_event(XEvent::ClientMessage {
            win: tray_win,
            message_type: op,
            format: 32,
            data: [0, SYSTEM_TRAY_REQUEST_DOCK, bad, 0, 0],
        });
    }
    wm.handle_event(XEvent::ClientMessage {
        win: tray_win,
        message_type: op,
        format: 8,
        data: [0, SYSTEM_TRAY_REQUEST_DOCK, 9999, 0, 0],
    });
    assert_eq!(wm.systray_icons.len(), 1);

    // Unrelated PropertyNotify (e.g. _NET_WM_USER_TIME) does not trigger bar redraw or tray restack
    wm.x11.raised_windows.clear();
    wm.x11.draw_ops.clear();
    let user_time_atom = dwm::x11::X11Backend::intern_atom(&mut wm.x11, "_NET_WM_USER_TIME", false);
    wm.handle_event(XEvent::PropertyNotify {
        win: icon1,
        atom: user_time_atom,
        state: 0,
    });
    assert!(wm.x11.raised_windows.is_empty());
    assert!(wm.x11.draw_ops.is_empty());

    // _XEMBED_INFO unmap collapses tray width; remap restores it
    wm.x11.windows.get_mut(&icon1).unwrap().xembed_info = Some(vec![0, 0]);
    wm.handle_event(XEvent::PropertyNotify {
        win: icon1,
        atom: xembed_info,
        state: 0,
    });
    assert!(!wm.systray_icons[0].mapped);
    assert_eq!(wm.x11.windows[&tray_win].w, 1);

    wm.x11.windows.get_mut(&icon1).unwrap().xembed_info = Some(vec![0, XEMBED_MAPPED]);
    wm.handle_event(XEvent::PropertyNotify {
        win: icon1,
        atom: xembed_info,
        state: 0,
    });
    assert!(wm.systray_icons[0].mapped);
    assert_eq!(wm.x11.windows[&tray_win].w, tray_w1);

    // ResizeRequest on tray icon scales width proportionally while keeping height == bh
    wm.handle_event(XEvent::ResizeRequest {
        win: icon1,
        w: 60,
        h: 30,
    });
    assert_eq!(wm.systray_icons[0].h, wm.bh);
    assert_eq!(wm.systray_icons[0].w, wm.bh * 2);

    // PropertyNotify(XA_WM_NORMAL_HINTS) on tray icon updates its size hints
    wm.x11.windows.get_mut(&icon1).unwrap().normal_hints = WmNormalHints {
        flags: P_MIN_SIZE | P_MAX_SIZE,
        minw: 20,
        minh: 20,
        maxw: 20,
        maxh: 20,
        ..Default::default()
    };
    wm.handle_event(XEvent::PropertyNotify {
        win: icon1,
        atom: XA_WM_NORMAL_HINTS,
        state: 0,
    });
    assert_eq!(wm.systray_icons[0].w, 20);

    // Unexpected UnmapNotify on mapped tray icon auto-remaps it
    wm.x11.windows.get_mut(&icon1).unwrap().mapped = false;
    wm.handle_event(XEvent::UnmapNotify {
        win: icon1,
        send_event: false,
    });
    assert!(wm.x11.windows[&icon1].mapped);

    // MapRequest on tray icon activates it
    wm.x11.sent_messages.clear();
    wm.handle_event(XEvent::MapRequest { win: icon1 });
    assert!(wm.x11.sent_messages.iter().any(|m| {
        m.win == icon1 && m.msg_type == wm.xatoms.xembed && m.data[1] == XEMBED_WINDOW_ACTIVATE
    }));

    // DestroyNotify removes icon and collapses tray
    wm.handle_event(XEvent::DestroyNotify { win: icon1 });
    assert!(wm.systray_icons.is_empty());
    assert_eq!(wm.x11.windows[&tray_win].w, 1);
}

#[test]
fn dmenu_spawn_run_loop_quit_and_cleanup() {
    let mut wm = make_wm();
    let w1 = spawn_client(&mut wm, basic_window("c1"));
    wm.run_action(
        Action::Spawn {
            cmd: vec![],
            is_dmenu: true,
        },
        None,
    );
    assert_eq!(wm.x11.ungrab_keyboard_count, 1);
    assert_eq!(wm.x11.spawned_cmds[0][0], "dmenu");
    assert_eq!(wm.x11.spawned_cmds[0][2], "0");
    assert!(wm.x11.spawned_cmds[0].iter().any(|a| a == "--run"));
    assert!(
        wm.x11.spawned_cmds[0]
            .windows(2)
            .any(|w| w[0] == "--tmux-session" && w[1] == "floaty"),
        "dmenu spawn should target floaty tmux session: {:?}",
        wm.x11.spawned_cmds[0]
    );

    // Drive run_loop until Quit
    wm.x11.events.push_back(XEvent::Other {
        ev_type: 99,
        win: wm.x11.root,
    });
    wm.run_action(Action::Quit, None);
    assert!(!wm.running);
    wm.run_loop();

    let barwin = wm.mons[0].barwin;
    let traywin = wm.systray_win.unwrap();
    let wmcheck = wm.wmcheckwin;
    wm.cleanup();
    assert!(!wm.clients.contains_key(&w1));
    assert!(!wm.x11.windows.contains_key(&barwin));
    assert!(!wm.x11.windows.contains_key(&traywin));
    assert!(!wm.x11.windows.contains_key(&wmcheck));
    assert_eq!(wm.x11.input_focus, POINTER_ROOT);
    assert!(wm.x11.grabbed_keys.is_empty());
}

#[test]
fn default_media_and_brightness_keybindings_use_osd_actions() {
    let cfg = Config::default();
    let expected = [
        (XF86XK_AUDIO_MUTE, OsdAction::VolumeMuteToggle),
        (XF86XK_AUDIO_LOWER_VOLUME, OsdAction::VolumeDown(5)),
        (XF86XK_AUDIO_RAISE_VOLUME, OsdAction::VolumeUp(5)),
        (XF86XK_MON_BRIGHTNESS_DOWN, OsdAction::BrightnessDown(10)),
        (XF86XK_MON_BRIGHTNESS_UP, OsdAction::BrightnessUp(10)),
    ];

    for (keysym, expected_osd) in expected {
        let kb = cfg
            .keys
            .iter()
            .find(|k| k.modifier == 0 && k.keysym == keysym)
            .unwrap_or_else(|| panic!("missing keybinding for keysym {keysym:#x}"));
        assert_eq!(kb.action, Action::Osd(expected_osd));
    }

    let mut wm = make_wm();
    wm.run_action(Action::Osd(OsdAction::VolumeUp(5)), None);
    assert_eq!(wm.x11.osd_actions, vec![OsdAction::VolumeUp(5)]);
    wm.cleanup();
}
