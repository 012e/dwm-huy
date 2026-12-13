//! Full-screen QR scanning and multi-QR interactive selection overlay.

use x11_overlay::geom::Rect;
use x11_overlay::theme::Theme;
use x11_overlay::x11::{OverlayWindow, XC_LEFT_PTR, send_notification};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::KeyButMask;
use x11rb::rust_connection::RustConnection;

use crate::qr::{QrCodeMatch, scan_bgra_qr};
use crate::render::OverlayCanvas;

use super::{
    AppOptions, XK_1, XK_9, XK_DOWN, XK_ESCAPE, XK_H, XK_H_UPPER, XK_ISO_LEFT_TAB, XK_J,
    XK_J_UPPER, XK_K, XK_K_UPPER, XK_KP_1, XK_KP_9, XK_KP_ENTER, XK_L, XK_L_UPPER, XK_LEFT, XK_Q,
    XK_Q_UPPER, XK_RETURN, XK_RIGHT, XK_SPACE, XK_TAB, XK_UP, finish_qr_copy,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_qr_scan<'a>(
    conn: &'a RustConnection,
    screen_num: usize,
    raw_bgra: Option<Vec<u8>>,
    width: usize,
    height: usize,
    mon: Rect,
    opts: &AppOptions,
    existing: Option<(OverlayWindow<'a>, OverlayCanvas)>,
) -> Result<(), String> {
    let qrs = match (&existing, &raw_bgra) {
        (Some((_, canvas)), _) => scan_bgra_qr(&canvas.base_bgra, width, height),
        (None, Some(bgra)) => scan_bgra_qr(bgra, width, height),
        (None, None) => return Ok(()),
    };

    match qrs.len() {
        0 => {
            drop(existing);
            eprintln!("capture-menu: no QR code found on screen");
            if opts.notify {
                send_notification("QR Scan", "No QR code found on screen", 2500);
            }
            Ok(())
        }
        1 => {
            drop(existing);
            finish_qr_copy(&qrs[0].text, opts)
        }
        _ => {
            let (mut overlay, mut canvas) = match existing {
                Some(pair) => pair,
                None => {
                    let ov = OverlayWindow::open(conn, screen_num, XC_LEFT_PTR, false)?;
                    let c = OverlayCanvas::new(
                        width,
                        height,
                        raw_bgra.expect("raw_bgra provided when existing is None"),
                        mon,
                        &opts.font,
                        Theme::from_dwm_config(),
                    );
                    (ov, c)
                }
            };

            let chosen = run_multi_qr_loop(&mut overlay, &mut canvas, &qrs, mon)?;
            overlay.close();
            if let Some(idx) = chosen {
                finish_qr_copy(&qrs[idx].text, opts)?;
            }
            Ok(())
        }
    }
}

/// Interactive loop for choosing among 2+ detected QR codes on the frozen screen.
fn run_multi_qr_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    qrs: &[QrCodeMatch],
    mon: Rect,
) -> Result<Option<usize>, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    let mut selected = 0usize;
    overlay.set_cursor(overlay.ptr_cursor);
    canvas.render_qr_overlay(qrs, selected, mon);
    overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, full)?;
    overlay.flush()?;

    loop {
        let ev = overlay
            .conn
            .wait_for_event()
            .map_err(|e| format!("X11 event error: {e}"))?;
        let mut need_redraw = false;

        match ev {
            Event::Expose(e) if e.count == 0 => {
                need_redraw = true;
            }
            Event::MotionNotify(e) => {
                let hit = canvas.hit_test_qr(qrs, e.event_x as i32, e.event_y as i32);
                if let Some(idx) = hit {
                    if idx != selected {
                        selected = idx;
                        need_redraw = true;
                    }
                    overlay.set_cursor(overlay.hand_cursor);
                } else {
                    overlay.set_cursor(overlay.ptr_cursor);
                }
            }
            Event::ButtonPress(e) => {
                if e.detail == 1 {
                    if let Some(idx) = canvas.hit_test_qr(qrs, e.event_x as i32, e.event_y as i32) {
                        return Ok(Some(idx));
                    }
                } else if e.detail == 3 {
                    return Ok(None);
                }
            }
            Event::KeyPress(e) => {
                let ks = overlay.keymap.keysym(e.detail);
                let shift = e.state.contains(KeyButMask::SHIFT);
                if (XK_1..=XK_9).contains(&ks) {
                    let idx = (ks - XK_1) as usize;
                    if idx < qrs.len() {
                        return Ok(Some(idx));
                    }
                } else if (XK_KP_1..=XK_KP_9).contains(&ks) {
                    let idx = (ks - XK_KP_1) as usize;
                    if idx < qrs.len() {
                        return Ok(Some(idx));
                    }
                } else {
                    match ks {
                        XK_ESCAPE | XK_Q | XK_Q_UPPER => return Ok(None),
                        XK_RETURN | XK_KP_ENTER | XK_SPACE => return Ok(Some(selected)),
                        XK_LEFT | XK_UP | XK_H | XK_H_UPPER | XK_K | XK_K_UPPER
                        | XK_ISO_LEFT_TAB => {
                            selected = (selected + qrs.len() - 1) % qrs.len();
                            need_redraw = true;
                        }
                        XK_TAB if shift => {
                            selected = (selected + qrs.len() - 1) % qrs.len();
                            need_redraw = true;
                        }
                        XK_RIGHT | XK_DOWN | XK_L | XK_L_UPPER | XK_J | XK_J_UPPER | XK_TAB => {
                            selected = (selected + 1) % qrs.len();
                            need_redraw = true;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }

        if need_redraw {
            canvas.render_qr_overlay(qrs, selected, mon);
            overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, full)?;
            overlay.flush()?;
        }
    }
}
