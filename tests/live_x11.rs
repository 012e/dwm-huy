//! Direct live X11 / Drw / process integration tests (100% safe Rust).
//!
//! Marked `#[ignore]` so `cargo test` runs cleanly without an X display.
//! Invoked by `scripts/e2e.py` under a headless Xwayland/Xvfb server via:
//! `cargo test --test live_x11 -- --ignored --nocapture`

#![forbid(unsafe_code)]

use std::path::Path;

use x11rb::protocol::xproto::{AtomEnum, PropMode};
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;

use dwm::config::Config;
use dwm::util;
use dwm::x11::consts::*;
use dwm::x11::drw::Drw;
use dwm::x11::x11rb_backend::X11rbBackend;
use dwm::x11::{ColorSchemeId, X11Backend};

#[test]
#[ignore]
fn live_x11_drw_and_posix_roundtrips() {
    let _ = util::set_locale_ctype();
    util::setup_sigchld();

    let cfg = Config {
        fonts: vec![
            "nonexistent-font-xyz-99999:size=10".to_string(),
            "monospace:size=10".to_string(),
        ],
        ..Default::default()
    };

    let mut backend =
        X11rbBackend::connect(None, &cfg, false).expect("live_x11 test requires an active DISPLAY");

    let sw = backend.display_width();
    let sh = backend.display_height();
    assert!(sw > 0 && sh > 0);

    let conn = backend.connection();
    let screen = backend.screen() as usize;
    let root = backend.root();

    // 1. Drw creation, font loading, color schemes, text width & clamping, emoji/CJK/combining fallback
    let mut drw = Drw::create(conn.clone(), screen, root, 400, 30);
    let loaded = drw.fontset_create(&cfg.fonts);
    assert!(loaded > 0, "drw should load fallback font");
    let scm = drw
        .scm_create(&cfg.norm_colors.0, &cfg.norm_colors.1, &cfg.norm_colors.2)
        .expect("allocate norm scheme");

    assert_eq!(drw.fontset_get_width(""), 0);
    let ascii_w = drw.fontset_get_width("Hello, world!");
    assert!(ascii_w > 0);
    assert_eq!(drw.fontset_get_width_clamp("Hello, world!", 0), 0);
    let clamp_small = drw.fontset_get_width_clamp("Hello, world!", 10);
    assert!(clamp_small > 0 && clamp_small <= 10);
    assert_eq!(drw.fontset_get_width_clamp("Hello, world!", 5000), ascii_w);

    let emoji_w = drw.fontset_get_width("🚀 café 日本語 e\u{0301}");
    assert!(emoji_w > 0);

    // Render normal, inverted, overflow with ellipsis, w < lpad, w < ellipsis_w, w == 0
    assert_eq!(
        drw.text(Some(&scm), 0, 0, 200, 24, 8, "Hello, world!", false),
        200
    );
    assert_eq!(
        drw.text(Some(&scm), 10, 0, 200, 24, 8, "Hello, world!", true),
        210
    );
    assert_eq!(
        drw.text(
            Some(&scm),
            0,
            0,
            30,
            24,
            4,
            "A very long window title that must trigger ellipsis truncation 🚀",
            false
        ),
        30
    );
    assert_eq!(drw.text(Some(&scm), 5, 0, 4, 24, 10, "tiny", false), 9);
    assert_eq!(drw.text(Some(&scm), 0, 0, 1, 24, 0, "tiny", false), 1);
    assert_eq!(drw.text(Some(&scm), 0, 0, 0, 24, 0, "zero-w", false), 0);

    // Shapes + resize clamping
    drw.rect(&scm, 0, 0, 20, 10, true, false);
    drw.rect(&scm, 2, 2, 16, 8, false, true);
    drw.polygon(&scm, 0, 0, 4, 8, 8, 16, &cfg.sticky_icon, NONCONVEX, true);
    drw.polygon(&scm, 10, 0, 4, 8, 8, 16, &cfg.sticky_icon, NONCONVEX, false);
    drw.resize(0, -5);
    assert_eq!((drw.width(), drw.height()), (1, 1));
    drw.resize(320, 28);

    // 2. X11 property, text, hints, transient, protocols, and state round-trips
    let w = backend.create_simple_window(root, 10, 20, 300, 200, 2, 0, 0);
    backend.sync(false);

    let utf8_atom = backend.intern_atom("UTF8_STRING", false);
    let net_wm_name = backend.intern_atom("_NET_WM_NAME", false);
    let wm_state_atom = backend.intern_atom("WM_STATE", false);
    let xembed_info_atom = backend.intern_atom("_XEMBED_INFO", false);
    let wm_delete_atom = backend.intern_atom("WM_DELETE_WINDOW", false);
    let wm_proto_atom = backend.intern_atom("WM_PROTOCOLS", false);

    assert_eq!(backend.get_text_prop(w, net_wm_name), None);
    assert_eq!(backend.get_text_prop(w, XA_WM_NAME), None);
    assert_eq!(backend.get_transient_for_hint(w), None);
    assert_eq!(backend.get_wm_hints(w), None);
    assert!(backend.get_wm_protocols(w).is_empty());
    assert_eq!(backend.get_state(w, wm_state_atom), -1);
    assert_eq!(backend.get_xembed_info_flags(w, xembed_info_atom), None);
    assert_eq!(backend.get_class_hint(w), (String::new(), String::new()));

    // XA_STRING, UTF8_STRING, >255-byte truncation, invalid UTF-8 bytes
    conn.change_property8(
        PropMode::REPLACE,
        w as u32,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"classic-title",
    )
    .unwrap();
    assert_eq!(
        backend.get_text_prop(w, XA_WM_NAME).as_deref(),
        Some("classic-title")
    );

    backend.change_prop_string(w, net_wm_name, utf8_atom, "UTF-8 🚀 café");
    assert_eq!(
        backend.get_text_prop(w, net_wm_name).as_deref(),
        Some("UTF-8 🚀 café")
    );

    let long_title = "x".repeat(320);
    conn.change_property8(
        PropMode::REPLACE,
        w as u32,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        long_title.as_bytes(),
    )
    .unwrap();
    let trunc = backend
        .get_text_prop(w, XA_WM_NAME)
        .expect("truncated title");
    assert_eq!(trunc.len(), 255);

    // Invalid UTF-8 raw bytes -> Drw::text_bytes & Drw::fontset_get_width_bytes
    let bad_bytes = [0x61u8, 0xFF, 0xFE, 0x62];
    conn.change_property8(
        PropMode::REPLACE,
        w as u32,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        &bad_bytes,
    )
    .unwrap();
    let raw_bad = backend
        .get_text_prop_raw_bytes(w, XA_WM_NAME)
        .expect("raw invalid utf8 bytes");
    assert_eq!(raw_bad, bad_bytes);
    let bad_w = drw.fontset_get_width_bytes(&raw_bad);
    assert!(bad_w > 0);
    let bad_clamp = drw.fontset_get_width_clamp_bytes(&raw_bad, 10);
    assert!(bad_clamp > 0 && bad_clamp <= 10);
    assert_eq!(
        drw.text_bytes(Some(&scm), 0, 0, 100, 24, 4, &raw_bad, false, None),
        100
    );
    assert_eq!(
        drw.text_bytes(Some(&scm), 0, 0, 12, 24, 0, &raw_bad, false, None),
        12
    );

    // Transient-for hint: None vs root
    conn.change_property32(
        PropMode::REPLACE,
        w as u32,
        AtomEnum::WM_TRANSIENT_FOR,
        AtomEnum::WINDOW,
        &[0],
    )
    .unwrap();
    assert_eq!(backend.get_transient_for_hint(w), None);
    conn.change_property32(
        PropMode::REPLACE,
        w as u32,
        AtomEnum::WM_TRANSIENT_FOR,
        AtomEnum::WINDOW,
        &[root as u32],
    )
    .unwrap();
    assert_eq!(backend.get_transient_for_hint(w), Some(root));

    // Class hint, WM_NORMAL_HINTS, WM_STATE
    backend.set_class_hint(w, "myinst", "MyClass");
    assert_eq!(
        backend.get_class_hint(w),
        ("MyClass".to_string(), "myinst".to_string())
    );
    let mut sh = [0u32; 18];
    sh[0] = P_MIN_SIZE | P_MAX_SIZE;
    sh[5] = 333; // min_width
    sh[6] = 222; // min_height
    sh[7] = 333; // max_width
    sh[8] = 222; // max_height
    conn.change_property32(
        PropMode::REPLACE,
        w as u32,
        AtomEnum::WM_NORMAL_HINTS,
        AtomEnum::WM_SIZE_HINTS,
        &sh,
    )
    .unwrap();
    let nh = backend.get_wm_normal_hints(w);
    assert_eq!((nh.minw, nh.minh, nh.maxw, nh.maxh), (333, 222, 333, 222));

    backend.change_prop_wm_state(w, wm_state_atom, ICONIC_STATE as u64);
    assert_eq!(backend.get_state(w, wm_state_atom), ICONIC_STATE);

    // _XEMBED_INFO 1-item (malformed) vs 2-item [0, 0] vs [0, 1]
    conn.change_property32(
        PropMode::REPLACE,
        w as u32,
        xembed_info_atom as u32,
        xembed_info_atom as u32,
        &[0],
    )
    .unwrap();
    assert_eq!(backend.get_xembed_info_flags(w, xembed_info_atom), None);
    conn.change_property32(
        PropMode::REPLACE,
        w as u32,
        xembed_info_atom as u32,
        xembed_info_atom as u32,
        &[0, 0],
    )
    .unwrap();
    assert_eq!(backend.get_xembed_info_flags(w, xembed_info_atom), Some(0));
    conn.change_property32(
        PropMode::REPLACE,
        w as u32,
        xembed_info_atom as u32,
        xembed_info_atom as u32,
        &[0, 1],
    )
    .unwrap();
    assert_eq!(backend.get_xembed_info_flags(w, xembed_info_atom), Some(1));

    // WM_PROTOCOLS roundtrip
    backend.change_prop_atoms(w, wm_proto_atom, false, &[wm_delete_atom]);
    assert_eq!(backend.get_wm_protocols(w), vec![wm_delete_atom]);

    // Map drawable onto window & test scheme pixel non-zero
    assert_ne!(backend.scheme_bg_pixel(ColorSchemeId::Norm), 0);
    drw.map(w, 0, 0, 200, 28);

    // 3. Process spawn_wait roundtrips
    let st_ok = backend.spawn_wait(&["/bin/sh".into(), "-c".into(), "true && (exit 0)".into()]);
    assert_eq!(st_ok, 0);
    let st_fail = backend.spawn_wait(&["/bin/sh".into(), "-c".into(), "exit 7".into()]);
    assert_ne!(st_fail, 0);
    let st_py = backend.spawn_wait(&[
        "python3".into(),
        "-c".into(),
        "import subprocess; subprocess.run(['true'], check=True)".into(),
    ]);
    assert_eq!(st_py, 0);

    assert!(!util::is_executable(Path::new("/tmp")));
    assert!(util::is_executable(Path::new("/bin/sh")));

    backend.destroy_window(w);
    drw.scm_free(scm);
    drop(drw);
    println!("All dwm-rust live X11/Drw safe tests passed!");
}
