//! Integration and unit tests for full stateful in-place reload.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use dwm::config::Config;
use dwm::types::{Action, LayoutKind, Pertag};
use dwm::wm::{
    ReloadState, SavedClient, SavedMonitor, SavedSystrayIcon, WindowManager,
    deserialize_reload_state, read_and_remove_reload_state, reload_state_path,
    resolve_restart_program, serialize_reload_state, write_reload_state,
};
use dwm::x11::consts::*;
use dwm::x11::mock::{MockBackend, MockWindow};
use dwm::x11::{RawRect, XEvent};

fn make_wm_with_backend(backend: MockBackend) -> WindowManager<MockBackend> {
    WindowManager::new(backend, Config::default())
}

fn client_window(title: &str) -> MockWindow {
    let mut mw = MockWindow {
        x: 50,
        y: 60,
        w: 400,
        h: 300,
        bw: 2,
        mapped: true,
        ..Default::default()
    };
    mw.text_props.insert(XA_WM_NAME, title.to_string());
    mw
}

fn spawn_client(wm: &mut WindowManager<MockBackend>, mw: MockWindow) -> u64 {
    let id = wm.x11.add_window(mw);
    wm.handle_event(XEvent::MapRequest { win: id });
    id
}

#[test]
fn reload_state_roundtrip_and_validation() {
    let state = ReloadState {
        selmon_num: 1,
        last_layout: LayoutKind::Monocle,
        stext: "cpu 12% | mem 4.3G\nλ hello ".to_string(),
        mons: vec![
            SavedMonitor {
                num: 0,
                seltags: true,
                sellt: false,
                tagset0: 0b0010,
                tagset1: 0b0100,
                showbar: false,
                topbar: false,
                mfact: 0.625,
                nmaster: 2,
                lt0: LayoutKind::Monocle,
                lt1: LayoutKind::Floating,
                pertag: Pertag {
                    cur_tag: 2,
                    prev_tag: 3,
                    nmasters: vec![1, 1, 2, 1],
                    mfacts: vec![0.55, 0.55, 0.625, 0.5],
                    sellts: vec![false, true, false, false],
                    ltidxs: vec![
                        (LayoutKind::Tile, LayoutKind::Floating),
                        (LayoutKind::Tile, LayoutKind::Monocle),
                        (LayoutKind::Monocle, LayoutKind::Floating),
                        (LayoutKind::Floating, LayoutKind::Tile),
                    ],
                },
                sel: Some(102),
                clients: vec![101, 102],
                stack: vec![102, 101],
            },
            SavedMonitor {
                num: 1,
                seltags: false,
                sellt: true,
                tagset0: 0b0001,
                tagset1: 0b0001,
                showbar: true,
                topbar: true,
                mfact: 0.55,
                nmaster: 1,
                lt0: LayoutKind::Tile,
                lt1: LayoutKind::Floating,
                pertag: Pertag {
                    cur_tag: 1,
                    prev_tag: 1,
                    nmasters: vec![1, 1],
                    mfacts: vec![0.55, 0.55],
                    sellts: vec![false, false],
                    ltidxs: vec![
                        (LayoutKind::Tile, LayoutKind::Floating),
                        (LayoutKind::Tile, LayoutKind::Floating),
                    ],
                },
                sel: None,
                clients: vec![],
                stack: vec![],
            },
        ],
        clients: vec![SavedClient {
            win: 101,
            mon_num: 0,
            tags: 0b0110,
            x: 10,
            y: 20,
            w: 800,
            h: 600,
            oldx: 5,
            oldy: 6,
            oldw: 400,
            oldh: 300,
            bw: 0,
            oldbw: 2,
            floatborderpx: 3,
            hasfloatbw: true,
            isfloating: true,
            oldstate: false,
            isfullscreen: true,
            issticky: true,
            isurgent: true,
            isfixed: false,
            neverfocus: true,
        }],
        systray_icons: vec![SavedSystrayIcon {
            win: 500,
            mon_num: 0,
            w: 18,
            h: 18,
            mapped: false,
            basew: 16,
            baseh: 16,
            incw: 1,
            inch: 1,
            maxw: 24,
            maxh: 24,
            minw: 16,
            minh: 16,
            mina: 0.5,
            maxa: 2.0,
        }],
    };

    let encoded = serialize_reload_state(&state);
    let decoded = deserialize_reload_state(&encoded).expect("valid reload state");
    assert_eq!(decoded, state);

    // Reject bad header / empty / truncated records / non-finite floats
    assert!(deserialize_reload_state("").is_err());
    assert!(deserialize_reload_state("wrong-header\n").is_err());
    assert!(deserialize_reload_state("dwm-reload-v1\n").is_err());
    assert!(deserialize_reload_state("dwm-reload-v1\nGLOBAL 0 t -\nBOGUS\n").is_err());
    assert!(
        deserialize_reload_state(
            "dwm-reload-v1\nGLOBAL 0 t -\nMON 0 0 0 1 1 1 1 NaN 1 t f 1 1 0 - - - - - -\n"
        )
        .is_err()
    );
}

#[test]
fn reload_state_file_permissions_and_cleanup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = reload_state_path(Some(dir.path()), Some(":0.0"), 12345);
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("dwm-reload-_0_0-12345.state")
    );

    let state = ReloadState {
        selmon_num: 0,
        last_layout: LayoutKind::Tile,
        stext: "ready".to_string(),
        mons: vec![],
        clients: vec![],
        systray_icons: vec![],
    };
    write_reload_state(&path, &state).expect("write reload state");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let loaded = read_and_remove_reload_state(&path).expect("read reload state");
    assert_eq!(loaded, state);
    assert!(!path.exists(), "state file must be removed after reading");

    // Corrupt file is still removed after attempted read.
    std::fs::write(&path, "not valid").unwrap();
    assert!(read_and_remove_reload_state(&path).is_err());
    assert!(!path.exists(), "corrupt state file must still be removed");
}

#[test]
fn resolve_restart_program_handles_deleted_suffix_and_fallbacks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("dwm");
    std::fs::write(&bin, b"binary").unwrap();

    // Normal existing executable
    assert_eq!(resolve_restart_program(Some(&bin), Some("dwm")), bin);

    // Replaced binary reported by Linux as "<path> (deleted)"
    let deleted = Path::new(&format!("{} (deleted)", bin.display())).to_path_buf();
    assert_eq!(resolve_restart_program(Some(&deleted), Some("dwm")), bin);

    // Missing executable falls back to argv0, then "dwm"
    let missing = dir.path().join("missing");
    assert_eq!(
        resolve_restart_program(Some(&missing), Some("/usr/local/bin/dwm")),
        Path::new("/usr/local/bin/dwm")
    );
    assert_eq!(resolve_restart_program(None, None), Path::new("dwm"));
}

#[test]
fn full_stateful_reload_preserves_monitors_tags_layouts_clients_and_systray() {
    let mut b1 = MockBackend::new(3840, 1080);
    b1.xinerama_screens = Some(vec![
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
    let mut wm1 = make_wm_with_backend(b1);
    assert_eq!(wm1.mons.len(), 2);

    // Configure monitor 0 state
    wm1.stext = "status 🚀 42%".to_string();
    wm1.run_action(Action::View(1 << 1), None);
    wm1.run_action(Action::SetLayout(Some(LayoutKind::Monocle)), None);
    wm1.run_action(Action::SetMfact(0.1), None);
    wm1.run_action(Action::IncNmaster(1), None);

    let w_tiled_a = spawn_client(&mut wm1, client_window("tiled-a"));
    let w_tiled_b = spawn_client(&mut wm1, client_window("tiled-b"));
    let w_float = spawn_client(&mut wm1, client_window("floating"));
    let w_scratch = spawn_client(&mut wm1, client_window("scratch"));
    let w_dead = spawn_client(&mut wm1, client_window("will-die"));
    let w_fs = spawn_client(&mut wm1, client_window("fullscreen"));
    let w_mon2 = spawn_client(&mut wm1, client_window("mon2-win"));

    // Floating + sticky + urgent with custom geometry on w_float
    wm1.focus(Some(w_float));
    wm1.run_action(Action::ToggleFloating, None);
    wm1.run_action(Action::ToggleSticky, None);
    wm1.resize_client(w_float, 220, 180, 640, 480, false);
    wm1.clients.get_mut(&w_float).unwrap().tags = (1 << 1) | (1 << 3);

    // Scratchpad tag preserved on w_scratch
    let sp0 = wm1.cfg.sp_tag(0);
    wm1.focus(Some(w_scratch));
    wm1.run_action(Action::ToggleFloating, None);
    wm1.clients.get_mut(&w_scratch).unwrap().tags = sp0;

    // Fullscreen client on tag 2
    wm1.set_fullscreen(w_fs, true);
    let fs_saved_old = {
        let c = &wm1.clients[&w_fs];
        (c.oldx, c.oldy, c.oldw, c.oldh, c.oldbw, c.oldstate)
    };

    // Move w_mon2 to monitor 1 on tag 3 and select monitor 1 with bar hidden
    wm1.send_mon(w_mon2, 1);
    wm1.run_action(Action::FocusMon(1), None);
    wm1.run_action(Action::View(1 << 2), None);
    wm1.clients.get_mut(&w_mon2).unwrap().tags = 1 << 2;
    wm1.run_action(Action::ToggleBar, None);
    wm1.set_urgent(w_float, true);
    wm1.arrange(None);
    assert!(wm1.clients[&w_float].isurgent);

    // Dock two systray icons: one mapped, one unmapped
    let tray_win1 = wm1.systray_win.unwrap();
    let op = wm1.netatoms.system_tray_op;
    let xembed_info = wm1.xatoms.xembed_info;
    let icon_mapped = wm1.x11.add_window(MockWindow {
        w: 18,
        h: 18,
        mapped: true,
        ..Default::default()
    });
    let icon_unmapped = wm1.x11.add_window(MockWindow {
        w: 16,
        h: 16,
        mapped: true,
        xembed_info: Some(vec![0, 0]),
        ..Default::default()
    });
    for ic in [icon_mapped, icon_unmapped] {
        wm1.handle_event(XEvent::ClientMessage {
            win: tray_win1,
            message_type: op,
            format: 32,
            data: [0, SYSTEM_TRAY_REQUEST_DOCK, ic, 0, 0],
        });
    }
    wm1.handle_event(XEvent::PropertyNotify {
        win: icon_unmapped,
        atom: xembed_info,
        state: 0,
    });
    assert_eq!(wm1.systray_icons.len(), 2);

    // Trigger Restart action via keybind (MODKEY | SHIFT_MASK + XK_R)
    let mod_mask = wm1
        .cfg
        .keys
        .iter()
        .find(|k| k.action == Action::Restart)
        .unwrap()
        .modifier;
    let kc_r = wm1.x11.keycode_for(XK_R);
    wm1.handle_event(XEvent::KeyPress {
        win: wm1.x11.root,
        state: mod_mask,
        keycode: kc_r,
    });
    assert!(wm1.restarting);
    assert!(!wm1.running);

    let exported = wm1.export_reload_state();
    let wire = serialize_reload_state(&exported);
    let restored = deserialize_reload_state(&wire).expect("deserialize");

    let expected_m0_clients: Vec<u64> = wm1.mons[0]
        .clients
        .iter()
        .copied()
        .filter(|&w| w != w_dead)
        .collect();
    let expected_m0_stack: Vec<u64> = wm1.mons[0]
        .stack
        .iter()
        .copied()
        .filter(|&w| w != w_dead)
        .collect();
    let expected_m0_mfact = wm1.mons[0].mfact;
    let expected_m0_nmaster = wm1.mons[0].nmaster;
    let expected_m0_pertag = wm1.mons[0].pertag.clone();

    let bar0 = wm1.mons[0].barwin;
    let bar1 = wm1.mons[1].barwin;
    let wmcheck1 = wm1.wmcheckwin;
    let root = wm1.x11.root;

    wm1.cleanup();
    // Restart cleanup must destroy old WM windows while preserving client & tray windows.
    assert!(!wm1.x11.windows.contains_key(&bar0));
    assert!(!wm1.x11.windows.contains_key(&bar1));
    assert!(!wm1.x11.windows.contains_key(&tray_win1));
    assert!(!wm1.x11.windows.contains_key(&wmcheck1));
    assert!(wm1.x11.windows[&w_tiled_a].mapped);
    assert_eq!(wm1.x11.windows[&w_tiled_a].wm_state, Some(NORMAL_STATE));
    assert!(wm1.x11.windows.contains_key(&icon_mapped));
    assert!(wm1.x11.windows.contains_key(&icon_unmapped));
    assert_eq!(wm1.x11.windows[&icon_mapped].parent, root);
    assert_eq!(wm1.x11.windows[&icon_unmapped].parent, root);

    // Simulate one client dying and one brand-new client mapping during reload
    let mut b2 = wm1.x11;
    b2.windows.remove(&w_dead);
    b2.tree_order.retain(|&w| w != w_dead);
    let w_new = b2.add_window(client_window("brand-new"));
    b2.sent_messages.clear();

    let mut wm2 = make_wm_with_backend(b2);
    wm2.scan_with_state(&restored);

    // Global & monitor state preserved
    assert_eq!(wm2.selmon, 1);
    assert_eq!(wm2.stext, "status 🚀 42%");
    assert_eq!(wm2.mons[0].cur_tagset(), 1 << 1);
    assert_eq!(wm2.mons[0].cur_layout(), LayoutKind::Monocle);
    assert!((wm2.mons[0].mfact - expected_m0_mfact).abs() < 1e-12);
    assert_eq!(wm2.mons[0].nmaster, expected_m0_nmaster);
    assert_eq!(wm2.mons[0].pertag, expected_m0_pertag);
    assert!(!wm2.mons[1].showbar);
    assert_eq!(wm2.mons[1].cur_tagset(), 1 << 2);

    // Dead client dropped; restored order preserved (brand-new client prepended by manage)
    assert!(!wm2.clients.contains_key(&w_dead));
    let m0_restored_clients: Vec<u64> = wm2.mons[0]
        .clients
        .iter()
        .copied()
        .filter(|&w| w != w_new)
        .collect();
    let m0_restored_stack: Vec<u64> = wm2.mons[0]
        .stack
        .iter()
        .copied()
        .filter(|&w| w != w_new)
        .collect();
    assert_eq!(m0_restored_clients, expected_m0_clients);
    assert_eq!(m0_restored_stack, expected_m0_stack);
    assert!(wm2.clients.contains_key(&w_new));

    // Client flags, tags, monitor, and geometries preserved
    let cf = &wm2.clients[&w_float];
    assert_eq!(cf.mon, 0);
    assert_eq!(cf.tags, (1 << 1) | (1 << 3));
    assert!(cf.isfloating);
    assert!(cf.issticky);
    assert!(cf.isurgent);
    assert_eq!((cf.x, cf.y, cf.w, cf.h), (220, 180, 640, 480));

    let cs = &wm2.clients[&w_scratch];
    assert_eq!(cs.mon, 0);
    assert_eq!(cs.tags, sp0);
    assert!(cs.isfloating);

    let cfs = &wm2.clients[&w_fs];
    assert!(cfs.isfullscreen);
    assert_eq!(cfs.bw, 0);
    assert_eq!(
        (
            cfs.oldx,
            cfs.oldy,
            cfs.oldw,
            cfs.oldh,
            cfs.oldbw,
            cfs.oldstate
        ),
        fs_saved_old
    );
    assert_eq!(
        wm2.x11.windows[&w_fs]
            .atom_props
            .get(&wm2.netatoms.wm_state),
        Some(&vec![wm2.netatoms.wm_fullscreen])
    );

    let cm2 = &wm2.clients[&w_mon2];
    assert_eq!(cm2.mon, 1);
    assert_eq!(cm2.tags, 1 << 2);

    // Both systray icons were re-docked (not adopted as clients) with mapped state preserved
    assert!(!wm2.clients.contains_key(&icon_mapped));
    assert!(!wm2.clients.contains_key(&icon_unmapped));
    let tray_win2 = wm2.systray_win.expect("systray window recreated");
    assert_eq!(wm2.systray_icons.len(), 2);
    assert_eq!(wm2.x11.windows[&icon_mapped].parent, tray_win2);
    assert_eq!(wm2.x11.windows[&icon_unmapped].parent, tray_win2);
    assert!(wm2.win_to_systray_icon(icon_mapped).unwrap().mapped);
    assert!(!wm2.win_to_systray_icon(icon_unmapped).unwrap().mapped);
    assert!(!wm2.x11.windows[&icon_unmapped].mapped);
    assert!(wm2.x11.sent_messages.iter().any(|m| {
        m.win == icon_mapped
            && m.msg_type == wm2.xatoms.xembed
            && m.data[1] == XEMBED_EMBEDDED_NOTIFY
            && m.data[3] == tray_win2
    }));

    // Unused tiled references remain valid
    assert!(wm2.clients.contains_key(&w_tiled_a));
    assert!(wm2.clients.contains_key(&w_tiled_b));
}

#[test]
fn reload_falls_back_to_primary_monitor_when_secondary_unplugged() {
    let mut b1 = MockBackend::new(3840, 1080);
    b1.xinerama_screens = Some(vec![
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
    let mut wm1 = make_wm_with_backend(b1);
    let w = spawn_client(&mut wm1, client_window("secondary"));
    wm1.send_mon(w, 1);
    wm1.clients.get_mut(&w).unwrap().tags = 1 << 3;
    wm1.run_action(Action::Restart, None);
    let saved = wm1.export_reload_state();
    wm1.cleanup();

    // Now only one monitor is attached.
    let mut b2 = wm1.x11;
    b2.xinerama_screens = None;
    b2.width = 1920;
    b2.height = 1080;
    let mut wm2 = make_wm_with_backend(b2);
    assert_eq!(wm2.mons.len(), 1);
    wm2.scan_with_state(&saved);

    assert_eq!(wm2.selmon, 0);
    assert_eq!(wm2.clients[&w].mon, 0);
    assert_eq!(wm2.clients[&w].tags, 1 << 3);
    assert!(wm2.mons[0].clients.contains(&w));
    assert!(wm2.mons[0].stack.contains(&w));
}
