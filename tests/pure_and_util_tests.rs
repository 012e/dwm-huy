//! Extensive unit and property-based tests for `util`, `config`, `types`, and `pure`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use proptest::prelude::*;

use dwm::config::{self, Config};
use dwm::pure;
use dwm::types::{Client, FloatGeom, LayoutKind, Pertag, Rule};
use dwm::util;
use dwm::wm::create_mon;
use dwm::x11::consts::*;
use dwm::x11::{RawRect, WmNormalHints};

// =========================================================================
// UTF-8 decoding & numeric utilities
// =========================================================================

#[test]
fn utf8_valid_boundary_codepoints() {
    let cases: &[(&str, &[u8], u32, usize)] = &[
        ("NUL", &[0x00], 0x00, 1),
        ("ASCII A", b"A", 0x41, 1),
        ("ASCII max", &[0x7F], 0x7F, 1),
        ("2-byte min", &[0xC2, 0x80], 0x80, 2),
        ("2-byte é", "é".as_bytes(), 0xE9, 2),
        ("2-byte max", &[0xDF, 0xBF], 0x7FF, 2),
        ("3-byte min", &[0xE0, 0xA0, 0x80], 0x800, 3),
        ("3-byte €", "€".as_bytes(), 0x20AC, 3),
        ("3-byte pre-surrogate", &[0xED, 0x9F, 0xBF], 0xD7FF, 3),
        ("3-byte post-surrogate", &[0xEE, 0x80, 0x80], 0xE000, 3),
        ("3-byte max", &[0xEF, 0xBF, 0xBF], 0xFFFF, 3),
        ("4-byte min", &[0xF0, 0x90, 0x80, 0x80], 0x10000, 4),
        ("4-byte 😀", "😀".as_bytes(), 0x1F600, 4),
        ("4-byte max", &[0xF4, 0x8F, 0xBF, 0xBF], 0x10FFFF, 4),
    ];
    for &(label, bytes, cp, len) in cases {
        assert_eq!(
            util::utf8_decode(bytes, 0),
            (cp, len, false),
            "case {label}"
        );
    }
}

#[test]
fn utf8_invalid_sequences_and_stream_walk() {
    let invalid: &[(&str, &[u8], usize)] = &[
        ("overlong 2-byte NUL", &[0xC0, 0x80], 2),
        ("overlong 2-byte /", &[0xC0, 0xAF], 2),
        ("overlong 2-byte 7F", &[0xC1, 0xBF], 2),
        ("overlong 3-byte", &[0xE0, 0x9F, 0xBF], 3),
        ("overlong 4-byte", &[0xF0, 0x8F, 0xBF, 0xBF], 4),
        ("surrogate D800", &[0xED, 0xA0, 0x80], 3),
        ("surrogate DFFF", &[0xED, 0xBF, 0xBF], 3),
        ("above 10FFFF", &[0xF4, 0x90, 0x80, 0x80], 4),
        ("bad lead 0x80", &[0x80], 1),
        ("bad lead 0xBF", &[0xBF], 1),
        ("bad lead 0xF8", &[0xF8, 0x80, 0x80, 0x80], 1),
        ("bad lead 0xFE", &[0xFE], 1),
        ("bad lead 0xFF", &[0xFF], 1),
        ("truncated 2-byte", &[0xC2], 1),
        ("truncated 3-byte len 1", &[0xE2], 1),
        ("truncated 3-byte len 2", &[0xE2, 0x82], 2),
        ("truncated 4-byte len 3", &[0xF0, 0x9F, 0x98], 3),
        ("bad cont 2-byte", &[0xC2, 0x41], 1),
        ("bad cont 3-byte #1", &[0xE2, 0x28, 0xA1], 1),
        ("bad cont 3-byte #2", &[0xE2, 0x82, 0x41], 2),
        ("bad cont 4-byte #3", &[0xF0, 0x9F, 0x98, 0x20], 3),
    ];
    for &(label, bytes, expected_consumed) in invalid {
        assert_eq!(
            util::utf8_decode(bytes, 0),
            (util::UTF_INVALID, expected_consumed, true),
            "case {label}"
        );
    }

    assert_eq!(util::utf8_decode(&[], 0), (util::UTF_INVALID, 0, true));
    assert_eq!(util::utf8_decode(b"hi", 2), (util::UTF_INVALID, 0, true));

    let mixed = &[
        0x41, 0xFF, 0xC3, 0xA9, 0xE2, 0x28, 0xF0, 0x9F, 0x98, 0x80, 0xC2,
    ];
    let mut pos = 0;
    let mut decoded = Vec::new();
    while pos < mixed.len() {
        let (cp, step, is_err) = util::utf8_decode(mixed, pos);
        assert!(step >= 1);
        decoded.push((cp, is_err));
        pos += step;
    }
    assert_eq!(
        decoded,
        vec![
            (0x41, false),
            (util::UTF_INVALID, true),
            (0xE9, false),
            (util::UTF_INVALID, true),
            (0x28, false),
            (0x1F600, false),
            (util::UTF_INVALID, true),
        ]
    );
}

#[test]
fn float_to_nonneg_int_edge_cases() {
    assert_eq!(util::float_to_nonneg_int(-42.5), 0);
    assert_eq!(util::float_to_nonneg_int(-0.0), 0);
    assert_eq!(util::float_to_nonneg_int(0.0), 0);
    assert_eq!(util::float_to_nonneg_int(f64::NAN), 0);
    assert_eq!(util::float_to_nonneg_int(f64::INFINITY), 0);
    assert_eq!(util::float_to_nonneg_int(f64::NEG_INFINITY), 0);
    assert_eq!(util::float_to_nonneg_int(1.0e30), i32::MAX);
    assert_eq!(util::float_to_nonneg_int(123.9), 123);
}

#[test]
fn autostart_resolution_and_executable_check() {
    assert_eq!(util::resolve_autostart_dir(None, None, |_| true), None);
    assert_eq!(
        util::resolve_autostart_dir(Some("/home/u"), Some("/data"), |p| p
            == Path::new("/data/dwm")),
        Some(PathBuf::from("/data/dwm"))
    );
    assert_eq!(
        util::resolve_autostart_dir(Some("/home/u"), Some("/data"), |_| false),
        Some(PathBuf::from("/home/u/.dwm"))
    );
    assert_eq!(
        util::resolve_autostart_dir(Some("/home/u"), Some(""), |p| {
            p == Path::new("/home/u/.local/share/dwm")
        }),
        Some(PathBuf::from("/home/u/.local/share/dwm"))
    );
    assert_eq!(
        util::resolve_autostart_dir(Some("/home/u with space"), None, |p| {
            p == Path::new("/home/u with space/.local/share/dwm")
        }),
        Some(PathBuf::from("/home/u with space/.local/share/dwm"))
    );

    assert!(!util::is_executable(Path::new("/tmp")));
    assert!(!util::is_executable(Path::new("/nonexistent/path/xyz")));
    assert!(util::is_executable(Path::new("/bin/sh")));
}

// =========================================================================
// Config parity & defaults
// =========================================================================

#[test]
fn config_default_parity() {
    let cfg = Config::default();
    assert_eq!(cfg.tags.len(), 10);
    assert_eq!(cfg.scratchpads.len(), 3);
    assert_eq!(cfg.num_tags(), 13);
    assert_eq!(cfg.tag_mask(), (1u32 << 13) - 1);
    assert_eq!(cfg.sp_tag(0), 1u32 << 10);
    assert_eq!(cfg.sp_tag(1), 1u32 << 11);
    assert_eq!(cfg.sp_tag(2), 1u32 << 12);
    assert_eq!(cfg.sp_tag_mask(), 0x7u32 << 10);

    // Verify monitor-relative FloatGeom resolution across different display sizes
    assert_eq!(
        FloatGeom::CenteredFraction {
            w_frac: 0.5,
            h_frac: 0.5,
        }
        .resolve(1920, 1080),
        Some((480, 270, 960, 540))
    );
    assert_eq!(
        FloatGeom::CenteredFraction {
            w_frac: 0.8,
            h_frac: 0.8,
        }
        .resolve(1920, 1080),
        Some((192, 108, 1536, 864))
    );
    assert_eq!(
        FloatGeom::CenteredFraction {
            w_frac: 0.5,
            h_frac: 0.5,
        }
        .resolve(2560, 1440),
        Some((640, 360, 1280, 720))
    );

    // Verify sp_tag / sp_tag_mask never panic on oversized tag/scratchpad counts
    let mut big_cfg = cfg.clone();
    big_cfg.tags = vec!["t".into(); 32];
    assert_eq!(big_cfg.sp_tag(0), 0);
    assert_eq!(big_cfg.sp_tag_mask(), 0);

    assert_eq!(cfg.taglayouts.len(), cfg.tags.len());
    assert_eq!(cfg.taglayouts[0], LayoutKind::Monocle);
    assert_eq!(cfg.taglayouts[1], LayoutKind::Tile);

    let dmenu = cfg.dmenu_cmd(2);
    assert_eq!(dmenu[0], "dmenu");
    assert_eq!(dmenu[1], "-m");
    assert_eq!(dmenu[2], "2");
    assert!(dmenu.iter().any(|a| a == "--run"));
    assert!(
        dmenu
            .windows(2)
            .any(|w| w[0] == "--tmux-session" && w[1] == config::FLOATY_TMUX_SESSION),
        "dmenu_cmd should target the floaty scratchpad tmux session: {dmenu:?}"
    );

    let mod_p = cfg
        .keys
        .iter()
        .find(|k| k.modifier == cfg.modkey && k.keysym == dwm::x11::consts::XK_P)
        .expect("Mod+p keybind should exist");
    assert!(
        matches!(
            mod_p.action,
            dwm::types::Action::Spawn { is_dmenu: true, .. }
        ),
        "Mod+p should launch dmenu by default"
    );

    // Verify no duplicate (modifier, keysym) bindings
    let mut seen_keys = HashSet::new();
    for k in &cfg.keys {
        assert!(
            seen_keys.insert((k.modifier, k.keysym)),
            "duplicate key binding: {k:?}"
        );
    }

    // Verify no duplicate (click, mask, button) bindings
    let mut seen = HashSet::new();
    for b in &cfg.buttons {
        assert!(
            seen.insert((b.click, b.mask, b.button)),
            "duplicate button binding: {b:?}"
        );
    }

    let m0 = create_mon(0, 0, &cfg);
    assert_eq!(m0.lt0, LayoutKind::Monocle);
    assert_eq!(m0.lt1, LayoutKind::Floating);
    assert_eq!(m0.ltsymbol, "monocle");
}

// =========================================================================
// Size hints, tile layout, noborder, monocle label, polygon scaling
// =========================================================================

#[test]
fn size_hints_parsing_and_application() {
    let cfg = Config::default();
    let mut test_mon = create_mon(0, 0, &cfg);
    test_mon.mx = 0;
    test_mon.my = 0;
    test_mon.mw = 1920;
    test_mon.mh = 1080;
    test_mon.wx = 0;
    test_mon.wy = 20;
    test_mon.ww = 1920;
    test_mon.wh = 1060;

    // 1. Resize increments + base size
    let mut inc_client = Client::new(1);
    inc_client.x = 0;
    inc_client.y = 20;
    inc_client.w = 500;
    inc_client.h = 500;
    inc_client.bw = 1;
    inc_client.basew = 4;
    inc_client.baseh = 4;
    inc_client.incw = 10;
    inc_client.inch = 20;
    inc_client.minw = 14;
    inc_client.minh = 24;

    let (chg, _, _, cw, ch) = pure::apply_size_hints_pure(
        &inc_client,
        &test_mon,
        1920,
        1080,
        20,
        true,
        true,
        0,
        20,
        503,
        503,
        false,
    );
    assert!(chg);
    assert_eq!((cw, ch), (494, 484));

    // 2. Unchanged geometry returns changed = false
    let mut same_client = inc_client.clone();
    same_client.w = 494;
    same_client.h = 484;
    let (chg2, _, _, cw2, ch2) = pure::apply_size_hints_pure(
        &same_client,
        &test_mon,
        1920,
        1080,
        20,
        true,
        true,
        0,
        20,
        494,
        484,
        false,
    );
    assert_eq!((chg2, cw2, ch2), (false, 494, 484));

    // 3. Truncated modulo below basew and negative maxw/maxh ignored
    let mut sub_base = Client::new(2);
    sub_base.y = 20;
    sub_base.w = 50;
    sub_base.h = 50;
    sub_base.bw = 1;
    sub_base.basew = 40;
    sub_base.baseh = 40;
    sub_base.incw = 10;
    sub_base.inch = 10;
    sub_base.maxw = -5;
    sub_base.maxh = -5;
    let (_, _, _, sbw, sbh) = pure::apply_size_hints_pure(
        &sub_base, &test_mon, 1920, 1080, 20, true, true, 0, 20, 33, 33, false,
    );
    assert_eq!((sbw, sbh), (40, 40));

    // 4. Aspect ratio clamping
    let mut aspect_c = Client::new(3);
    aspect_c.x = 10;
    aspect_c.y = 30;
    aspect_c.w = 200;
    aspect_c.h = 200;
    aspect_c.bw = 1;
    aspect_c.mina = 1.0;
    aspect_c.maxa = 2.0;
    aspect_c.minw = 50;
    aspect_c.minh = 50;
    aspect_c.maxw = 800;
    aspect_c.maxh = 600;
    let (_, _, _, aw, ah) = pure::apply_size_hints_pure(
        &aspect_c, &test_mon, 1920, 1080, 20, true, true, 10, 30, 600, 100, false,
    );
    assert_eq!((aw, ah), (200, 100));
    let (_, _, _, aw2, ah2) = pure::apply_size_hints_pure(
        &aspect_c, &test_mon, 1920, 1080, 20, true, true, 10, 30, 100, 500, false,
    );
    assert_eq!((aw2, ah2), (100, 100));

    // 5. Max clamping & bh floor & tiny aspect ratio stays positive
    let (_, _, _, mw, mh) = pure::apply_size_hints_pure(
        &aspect_c, &test_mon, 1920, 1080, 20, true, true, 10, 30, 1000, 1000, false,
    );
    assert_eq!((mw, mh), (800, 600));

    let mut bare = Client::new(4);
    bare.y = 20;
    bare.w = 100;
    bare.h = 100;
    bare.bw = 1;
    let (_, _, _, fw, fh) = pure::apply_size_hints_pure(
        &bare, &test_mon, 1920, 1080, 24, false, true, 0, 20, 0, -10, false,
    );
    assert_eq!((fw, fh), (24, 24));

    let mut tiny_aspect = Client::new(6);
    tiny_aspect.y = 20;
    tiny_aspect.w = 50;
    tiny_aspect.h = 50;
    tiny_aspect.bw = 1;
    tiny_aspect.mina = 0.0001;
    tiny_aspect.maxa = 0.0001;
    let (_, _, _, taw, tah) = pure::apply_size_hints_pure(
        &tiny_aspect,
        &test_mon,
        1920,
        1080,
        20,
        true,
        true,
        0,
        20,
        50,
        50,
        false,
    );
    assert!(taw >= 1 && tah >= 1);

    // 6. Edge clamping: interact vs non-interact with floatborderpx
    let mut float_c = Client::new(5);
    float_c.y = 20;
    float_c.w = 200;
    float_c.h = 100;
    float_c.bw = 1;
    float_c.isfloating = true;
    float_c.hasfloatbw = true;
    float_c.floatborderpx = 5;
    let (_, cx_off, cy_off, _, _) = pure::apply_size_hints_pure(
        &float_c, &test_mon, 1920, 1080, 20, true, true, 2000, 1200, 200, 100, false,
    );
    assert_eq!((cx_off, cy_off), (1920 - 210, 1080 - 110));
    let (_, cx_neg, cy_neg, _, _) = pure::apply_size_hints_pure(
        &float_c, &test_mon, 1920, 1080, 20, true, true, -500, -500, 200, 100, false,
    );
    assert_eq!((cx_neg, cy_neg), (0, 20));
    let (_, ix_off, iy_off, _, _) = pure::apply_size_hints_pure(
        &float_c, &test_mon, 1920, 1080, 20, true, true, 2000, 1200, 200, 100, true,
    );
    assert_eq!((ix_off, iy_off), (1920 - 210, 1080 - 110));
    let (_, ix_neg, iy_neg, _, _) = pure::apply_size_hints_pure(
        &float_c, &test_mon, 1920, 1080, 20, true, true, -500, -500, 200, 100, true,
    );
    assert_eq!((ix_neg, iy_neg), (0, 0));

    // 7. apply_normal_hints parsing
    let mut parsed = Client::new(7);
    let hints = WmNormalHints {
        flags: P_MIN_SIZE | P_MAX_SIZE | P_RESIZE_INC | P_ASPECT,
        minw: 300,
        minh: 200,
        maxw: 300,
        maxh: 200,
        incw: 8,
        inch: 16,
        min_aspect_x: 4,
        min_aspect_y: 3,
        max_aspect_x: 16,
        max_aspect_y: 9,
        ..Default::default()
    };
    pure::apply_normal_hints(&mut parsed, &hints);
    assert!(parsed.isfixed);
    assert!(parsed.hintsvalid);
    assert_eq!((parsed.basew, parsed.baseh), (300, 200));
    assert_eq!((parsed.incw, parsed.inch), (8, 16));
    assert!((parsed.mina - 0.75).abs() < 1e-9);
    assert!((parsed.maxa - (16.0 / 9.0)).abs() < 1e-9);
}

#[test]
fn tile_geometries_invariants_and_spot_checks() {
    for n in 0..=8usize {
        for nm in 0..=4i32 {
            for mfact in [0.05, 0.25, 0.55, 0.95] {
                let bws = vec![1; n];
                let geoms = pure::compute_tile_geoms(10, 30, 1900, 1050, nm, mfact, &bws);
                assert_eq!(geoms.len(), n);
                for (gx, gy, gw, gh) in geoms {
                    assert!(gx >= 10 && gx + gw + 2 <= 1910);
                    assert!(gy >= 30 && gy + gh + 2 <= 1080);
                    assert!(gw > 0 && gh > 0);
                }
            }
        }
    }

    let geoms = pure::compute_tile_geoms(0, 20, 1920, 1060, 1, 0.55, &[1, 1, 1]);
    assert_eq!(
        geoms,
        vec![
            (0, 20, 1054, 1058),
            (1056, 20, 862, 528),
            (1056, 550, 862, 528)
        ]
    );
}

#[test]
fn noborder_monocle_label_and_polygon_scaling() {
    assert_eq!(
        pure::compute_no_border(true, LayoutKind::Tile, false, false, 100, 100, 1),
        (102, 102, 0)
    );
    assert_eq!(
        pure::compute_no_border(false, LayoutKind::Tile, false, false, 100, 100, 1),
        (100, 100, 1)
    );
    assert_eq!(
        pure::compute_no_border(false, LayoutKind::Monocle, false, false, 100, 100, 1),
        (102, 102, 0)
    );
    assert_eq!(
        pure::compute_no_border(true, LayoutKind::Tile, false, true, 100, 100, 1),
        (100, 100, 1)
    );
    assert_eq!(
        pure::compute_no_border(true, LayoutKind::Monocle, true, false, 100, 100, 0),
        (100, 100, 0)
    );
    assert_eq!(
        pure::compute_no_border(true, LayoutKind::Floating, false, false, 100, 100, 1),
        (100, 100, 1)
    );

    assert_eq!(
        pure::compute_monocle_label(&[10, 20, 30], Some(20)),
        "[M] [2/3]"
    );
    assert_eq!(
        pure::compute_monocle_label(&[10, 20], Some(99)),
        "[M] [1/2]"
    );
    assert_eq!(pure::compute_monocle_label(&[], None), "[M] [0/0]");

    let scaled = pure::scale_polygon(10, 20, 4, 8, 8, 16, true, config::STICKY_ICON);
    assert_eq!(scaled[0], (10, 20));
    assert_eq!(scaled[2], (18, 36));
    let outline = pure::scale_polygon(10, 20, 4, 8, 8, 16, false, config::STICKY_ICON);
    assert_eq!(outline[2], (17, 35));
    let zero_safe = pure::scale_polygon(5, 6, 0, 0, 10, 10, true, &[(1, 2)]);
    assert_eq!(zero_safe[0], (15, 26));
}

// =========================================================================
// Rules, focus stack, monitors, systray, pertag, masks, throttling
// =========================================================================

#[test]
fn rules_matching_all_cases() {
    let cfg = Config::default();

    let r_ff = pure::apply_rules_pure(
        &cfg.rules,
        "firefox",
        "Navigator",
        "Mozilla",
        2,
        cfg.tag_mask(),
        cfg.sp_tag_mask(),
    );
    assert_eq!(r_ff.tags, 1);
    assert!(r_ff.has_rule_tags);
    assert!(!r_ff.is_floating);
    assert_eq!(r_ff.float_border_px, Some(3));
    assert_eq!(r_ff.float_geom, FloatGeom::None);

    let r_floaty = pure::apply_rules_pure(
        &cfg.rules,
        "ghostty",
        "floatyghostty",
        "tmux",
        1,
        cfg.tag_mask(),
        cfg.sp_tag_mask(),
    );
    assert_eq!(r_floaty.tags, cfg.sp_tag(1));
    assert!(r_floaty.is_floating);
    assert_eq!(
        r_floaty.float_geom.resolve(1920, 1080),
        Some((192, 108, 1536, 864))
    );

    let r_thunar = pure::apply_rules_pure(
        &cfg.rules,
        "Thunar",
        "thunar",
        "Files",
        2,
        cfg.tag_mask(),
        cfg.sp_tag_mask(),
    );
    assert_eq!(r_thunar.tags, cfg.sp_tag(0));
    assert!(r_thunar.is_floating);

    let r_default = pure::apply_rules_pure(
        &cfg.rules,
        "unknown",
        "unknown",
        "title",
        4 | cfg.sp_tag(0),
        cfg.tag_mask(),
        cfg.sp_tag_mask(),
    );
    assert_eq!(r_default.tags, 4);
    assert!(!r_default.has_rule_tags);

    let custom_rule = [Rule {
        cls: Some(String::new()),
        instance_name: None,
        title: None,
        tags: 4,
        is_floating: true,
        monitor: 2,
        float_geom: FloatGeom::None,
        float_border_px: -1,
    }];
    let r_empty = pure::apply_rules_pure(
        &custom_rule,
        "AnyClass",
        "inst",
        "title",
        1,
        cfg.tag_mask(),
        cfg.sp_tag_mask(),
    );
    assert_eq!(r_empty.tags, 4);
    assert!(r_empty.is_floating);
    assert_eq!(r_empty.target_mon_num, Some(2));
    assert_eq!(r_empty.float_geom, FloatGeom::None);
    assert_eq!(r_empty.float_border_px, None);
}

#[test]
fn mock_backend_mask_event_filters_by_mask() {
    use dwm::x11::mock::MockBackend;
    use dwm::x11::{X11Backend, XEvent};

    let mut mock = MockBackend::new(1920, 1080);
    mock.mask_events.push_back(XEvent::KeyPress {
        win: 1,
        keycode: 36,
        state: 0,
    });
    mock.mask_events
        .push_back(XEvent::Expose { win: 1, count: 0 });
    mock.mask_events.push_back(XEvent::ButtonRelease {
        win: 1,
        x: 0,
        y: 0,
        button: BUTTON1,
        state: 0,
    });

    assert_eq!(
        mock.mask_event(EXPOSURE_MASK),
        Some(XEvent::Expose { win: 1, count: 0 })
    );
    assert_eq!(
        mock.mask_event(BUTTON_RELEASE_MASK),
        Some(XEvent::ButtonRelease {
            win: 1,
            x: 0,
            y: 0,
            button: BUTTON1,
            state: 0,
        })
    );
    // Unmatched KeyPress remains in queue and is not returned for EXPOSURE_MASK
    assert_eq!(mock.mask_event(EXPOSURE_MASK), None);
    assert_eq!(mock.mask_events.len(), 1);
}

#[test]
fn focus_stack_monitors_systray_and_pertag() {
    assert_eq!(pure::select_focus_stack(&[1, 2, 3], 2, 1), Some(3));
    assert_eq!(pure::select_focus_stack(&[1, 2, 3], 3, 1), Some(1));
    assert_eq!(pure::select_focus_stack(&[1, 2, 3], 2, -1), Some(1));
    assert_eq!(pure::select_focus_stack(&[1, 2, 3], 1, -1), Some(3));
    assert_eq!(pure::select_focus_stack(&[1], 1, 1), Some(1));
    assert_eq!(pure::select_focus_stack(&[1], 1, -1), Some(1));
    assert_eq!(pure::select_focus_stack(&[], 1, 1), None);
    assert_eq!(pure::select_focus_stack(&[], 1, -1), None);
    assert_eq!(pure::select_focus_stack(&[10, 20], 99, 1), Some(10));
    assert_eq!(pure::select_focus_stack(&[10, 20], 99, -1), Some(20));

    assert_eq!(pure::dir_to_mon_idx(0, 0, 1), 0);
    assert_eq!(pure::dir_to_mon_idx(2, 1, 1), 0);
    assert_eq!(pure::dir_to_mon_idx(2, 0, -1), 1);
    assert_eq!(pure::dir_to_mon_idx(3, 99, -1), 2);

    let mons = [(0, 0, 1920, 1080), (1920, 0, 1920, 1080)];
    assert_eq!(pure::rect_to_mon_idx(&mons, 0, 2000, 100, 100, 100), 1);
    assert_eq!(pure::rect_to_mon_idx(&mons, 1, -500, -500, 10, 10), 1);

    assert_eq!(pure::systray_to_mon_idx(3, 2, 0, true), 2);
    assert_eq!(pure::systray_to_mon_idx(3, 0, 2, true), 1);
    assert_eq!(pure::systray_to_mon_idx(2, 1, 5, true), 0);
    assert_eq!(pure::systray_to_mon_idx(2, 0, 5, false), 1);
    assert_eq!(pure::systray_to_mon_idx(0, 0, 1, true), 0);

    assert_eq!(pure::compute_systray_width(&[20, 20], 2, false), 1);
    assert_eq!(pure::compute_systray_width(&[], 2, true), 1);
    assert_eq!(pure::compute_systray_width(&[20, 20], 2, true), 46);

    assert_eq!(
        pure::compute_bar_pos(0, 1080, 20, true, true),
        (20, 1060, 0)
    );
    assert_eq!(
        pure::compute_bar_pos(0, 1080, 20, true, false),
        (0, 1060, 1060)
    );
    assert_eq!(
        pure::compute_bar_pos(0, 1080, 20, false, true),
        (0, 1080, -20)
    );

    let cfg = Config::default();
    let pt0 = create_mon(0, 0, &cfg).pertag;
    let pt1 = pure::pertag_on_view(&pt0, 1 << 2, 1 << 2, 10);
    assert_eq!((pt1.cur_tag, pt1.prev_tag), (3, 1));
    let pt2 = pure::pertag_on_view(&pt1, 0, 0, 10);
    assert_eq!(pt2.cur_tag, 1);
    let pt_sp = pure::pertag_on_view(&pt0, cfg.sp_tag(0), cfg.sp_tag(0), 10);
    assert!(pt_sp.cur_tag <= 10);
    let pt_all = pure::pertag_on_view(&pt0, u32::MAX, cfg.tag_mask(), 10);
    assert_eq!(pt_all.cur_tag, 0);

    let tv1 = pure::pertag_on_toggle_view(&pt1, (1 << 2) | (1 << 4), 10);
    assert_eq!(tv1.cur_tag, 3);
    let tv2 = pure::pertag_on_toggle_view(&tv1, 1 << 4, 10);
    assert_eq!((tv2.cur_tag, tv2.prev_tag), (5, 3));
    let tv_from_all = pure::pertag_on_toggle_view(&pt_all, 1 << 3, 10);
    assert_eq!(tv_from_all.cur_tag, 4);
    let tv_sp_only = pure::pertag_on_toggle_view(&pt1, cfg.sp_tag(0), 10);
    assert_eq!(tv_sp_only.cur_tag, 0);
    let all_regular = (1u32 << 10) - 1;
    let tv_all_regular = pure::pertag_on_toggle_view(&pt1, all_regular, 10);
    assert_eq!(tv_all_regular.cur_tag, 0);

    let nl = MOD2_MASK;
    assert_eq!(pure::clean_mask(nl, MOD4_MASK | LOCK_MASK | nl), MOD4_MASK);
    assert_eq!(pure::intersect(0, 0, 100, 100, 50, 50, 100, 100), 2500);
    assert_eq!(pure::intersect(0, 0, 10, 10, 20, 20, 10, 10), 0);

    let rects = [
        RawRect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        },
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
    ];
    assert_eq!(pure::unique_rects(&rects).len(), 2);

    assert_eq!(pure::compute_numlock_mask(0, 2, &[0, 0, 0, 0]), 0);
    assert_eq!(
        pure::compute_numlock_mask(77, 1, &[0, 0, 0, 0, 77, 0, 0, 0]),
        MOD2_MASK
    );
    assert_eq!(
        pure::compute_numlock_mask(77, 2, &[0, 0, 0, 0, 0, 0, 0, 0, 12, 77, 0, 0, 0, 0, 0, 0]),
        MOD2_MASK
    );

    assert!(!pure::should_throttle_motion(0, 0, 120));
    assert!(!pure::should_throttle_motion(0, 5, 120));
    assert!(pure::should_throttle_motion(1000, 1008, 120));
    assert!(!pure::should_throttle_motion(1000, 1009, 120));
    assert!(pure::should_throttle_motion(0xFFFF_FFFF, 5, 120));
    assert!(!pure::should_throttle_motion(0xFFFF_FFFF, 9, 120));
    assert!(!pure::should_throttle_motion(1000, 1001, 0));
}

// =========================================================================
// Property-based tests (verifying every invariant from Dwm/Proofs.lean)
// =========================================================================

proptest! {
    #[test]
    fn prop_clean_mask_idempotent_and_strips(nl in any::<u32>(), m in any::<u32>()) {
        let cleaned = pure::clean_mask(nl, m);
        prop_assert_eq!(pure::clean_mask(nl, cleaned), cleaned);
        prop_assert_eq!(cleaned & LOCK_MASK, 0);
        prop_assert_eq!(cleaned & nl, 0);
    }

    #[test]
    fn prop_intersect_nonneg(
        x in -100_000i32..100_000,
        y in -100_000i32..100_000,
        w in -10_000i32..100_000,
        h in -10_000i32..100_000,
        mx in -100_000i32..100_000,
        my in -100_000i32..100_000,
        mw in -10_000i32..100_000,
        mh in -10_000i32..100_000,
    ) {
        prop_assert!(pure::intersect(x, y, w, h, mx, my, mw, mh) >= 0);
    }

    #[test]
    fn prop_sp_tag_disjoint_regular(i in 0usize..3, t in 0usize..10) {
        let cfg = Config::default();
        prop_assert_eq!(cfg.sp_tag(i) & (1u32 << (t as u32)), 0);
    }

    #[test]
    fn prop_dir_to_mon_idx_in_bounds(count in 1usize..64, cur_idx in 0usize..128, dir in -10i32..10) {
        prop_assert!(pure::dir_to_mon_idx(count, cur_idx, dir) < count);
    }

    #[test]
    fn prop_utf8_decode_always_progresses_and_terminates(bytes in prop::collection::vec(any::<u8>(), 1..128)) {
        let mut pos = 0usize;
        let mut steps = 0usize;
        while pos < bytes.len() {
            let (cp, consumed, is_err) = util::utf8_decode(&bytes, pos);
            prop_assert!(consumed >= 1);
            prop_assert!(pos + consumed <= bytes.len());
            if is_err {
                prop_assert_eq!(cp, util::UTF_INVALID);
            } else {
                prop_assert!(cp <= 0x10FFFF);
                prop_assert!(!(0xD800..=0xDFFF).contains(&cp));
            }
            pos += consumed;
            steps += 1;
            prop_assert!(steps <= bytes.len());
        }
        prop_assert_eq!(pos, bytes.len());
    }

    #[test]
    fn prop_pertag_on_view_and_toggle_in_bounds(
        n in 1usize..16,
        cur in 0usize..16,
        prev in 0usize..16,
        raw_arg in any::<u32>(),
        masked in any::<u32>(),
    ) {
        let cur = cur.min(n);
        let prev = prev.min(n);
        let p = Pertag {
            cur_tag: cur,
            prev_tag: prev,
            ..Default::default()
        };
        prop_assert!(pure::pertag_on_view(&p, raw_arg, masked, n).cur_tag <= n);
        prop_assert!(pure::pertag_on_toggle_view(&p, masked, n).cur_tag <= n);
    }

    #[test]
    fn prop_float_to_nonneg_int_always_nonneg(f in any::<f64>()) {
        prop_assert!(util::float_to_nonneg_int(f) >= 0);
    }

    #[test]
    fn prop_apply_size_hints_positive_dims(
        x in -5000i32..5000,
        y in -5000i32..5000,
        w in -500i32..5000,
        h in -500i32..5000,
        incw in -10i32..32,
        inch in -10i32..32,
        basew in 0i32..200,
        baseh in 0i32..200,
        minw in 0i32..200,
        minh in 0i32..200,
        maxw in -10i32..2000,
        maxh in -10i32..2000,
        interact in any::<bool>(),
        resizehints in any::<bool>(),
    ) {
        let cfg = Config::default();
        let mut mon = create_mon(0, 0, &cfg);
        mon.mw = 1920; mon.mh = 1080; mon.ww = 1920; mon.wh = 1060; mon.wy = 20;
        let mut c = Client::new(1);
        c.w = 100; c.h = 100; c.bw = 1;
        c.basew = basew; c.baseh = baseh;
        c.incw = incw; c.inch = inch;
        c.minw = minw; c.minh = minh;
        c.maxw = maxw; c.maxh = maxh;
        let (_, _, _, rw, rh) =
            pure::apply_size_hints_pure(&c, &mon, 1920, 1080, 20, resizehints, true, x, y, w, h, interact);
        prop_assert!(rw >= 1 && rh >= 1);
    }

    #[test]
    fn prop_unique_rects_no_growth_and_distinct(
        rects in prop::collection::vec(
            (-100i32..100, -100i32..100, 1i32..100, 1i32..100)
                .prop_map(|(x, y, w, h)| RawRect { x, y, w, h }),
            0..30
        )
    ) {
        let uniq = pure::unique_rects(&rects);
        prop_assert!(uniq.len() <= rects.len());
        for (i, r) in uniq.iter().enumerate() {
            prop_assert!(!uniq[i + 1..].contains(r));
        }
    }

    #[test]
    fn prop_numlock_zero_keycode(max_k in 0usize..8, modmap in prop::collection::vec(any::<u8>(), 0..64)) {
        prop_assert_eq!(pure::compute_numlock_mask(0, max_k, &modmap), 0);
    }

    #[test]
    fn prop_select_focus_stack_single_and_empty(w in any::<u64>(), delta in -10i32..10) {
        prop_assert_eq!(pure::select_focus_stack(&[w], w, delta), Some(w));
        prop_assert_eq!(pure::select_focus_stack(&[], w, delta), None);
    }

    #[test]
    fn prop_throttle_first_and_zero_rate(t1 in any::<u64>(), t2 in any::<u64>(), rate in any::<u64>()) {
        prop_assert!(!pure::should_throttle_motion(0, t2, rate));
        prop_assert!(!pure::should_throttle_motion(t1, t2, 0));
    }
}
