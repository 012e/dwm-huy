//! Top-center 3-option picker pill loop with instant drag-anywhere screenshot selection.

use x11_overlay::geom::Rect;
use x11_overlay::x11::OverlayWindow;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::KeyButMask;

use crate::render::{OverlayCanvas, PickerAction};

use super::{
    DragBoxState, XK_1, XK_2, XK_3, XK_C, XK_C_UPPER, XK_ESCAPE, XK_H, XK_H_UPPER, XK_ISO_LEFT_TAB,
    XK_KP_1, XK_KP_2, XK_KP_3, XK_KP_ENTER, XK_L, XK_L_UPPER, XK_LEFT, XK_O, XK_O_UPPER, XK_Q,
    XK_Q_UPPER, XK_RETURN, XK_RIGHT, XK_S, XK_S_UPPER, XK_SPACE, XK_TAB,
};

pub(super) enum PickerOutcome {
    Cancelled,
    Action(PickerAction),
    ScreenshotRegion(Rect),
    CopyFullScreen,
}

/// Interactive loop for the top-center picker pill + instant drag-anywhere screenshot selection.
pub(super) fn run_picker_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
) -> Result<PickerOutcome, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    let mut selected = 0usize;
    canvas.render_picker_pill(selected);
    overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, full)?;
    overlay.flush()?;

    let mut drag = DragBoxState::default();

    loop {
        let events = overlay.drain_events()?;
        let mut dirty = Rect::default();
        let mut full_drag_transition = false;

        for ev in events {
            match ev {
                Event::Expose(e) if e.count == 0 => {
                    dirty = full;
                }
                Event::MotionNotify(e) => {
                    let px = e.event_x as i32;
                    let py = e.event_y as i32;
                    if drag.is_armed() {
                        let (entered, d) = drag.update_motion(px, py, canvas);
                        full_drag_transition |= entered;
                        dirty = dirty.union(d);
                    } else if let Some(idx) = canvas.picker.hit_test(px, py) {
                        if idx != selected {
                            selected = idx;
                            dirty = dirty.union(canvas.picker.bounds);
                        }
                        overlay.set_cursor(overlay.hand_cursor);
                    } else {
                        overlay.set_cursor(overlay.crosshair_cursor);
                    }
                }
                Event::ButtonPress(e) => {
                    let px = e.event_x as i32;
                    let py = e.event_y as i32;
                    if e.detail == 1 {
                        if !drag.dragging
                            && let Some(idx) = canvas.picker.hit_test(px, py)
                        {
                            return Ok(PickerOutcome::Action(PickerAction::ALL[idx]));
                        }
                        if !canvas.picker.bounds.contains(px, py) {
                            drag.start(px, py);
                            overlay.set_cursor(overlay.crosshair_cursor);
                        }
                    } else if e.detail == 3 {
                        return Ok(PickerOutcome::Cancelled);
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1 && drag.is_armed() {
                        if let Some(final_rect) = drag.finish(
                            e.event_x as i32,
                            e.event_y as i32,
                            canvas.width as i32,
                            canvas.height as i32,
                        ) {
                            return Ok(PickerOutcome::ScreenshotRegion(final_rect));
                        }
                        // Plain click without dragging outside the pill dismisses cleanly.
                        return Ok(PickerOutcome::Cancelled);
                    }
                }
                Event::KeyPress(e) => {
                    let ks = overlay.keymap.keysym(e.detail);
                    let shift = e.state.contains(KeyButMask::SHIFT);
                    if ks == XK_ESCAPE {
                        return Ok(PickerOutcome::Cancelled);
                    }
                    if drag.dragging {
                        continue;
                    }
                    if e.state.contains(KeyButMask::CONTROL) && matches!(ks, XK_C | XK_C_UPPER) {
                        return Ok(PickerOutcome::CopyFullScreen);
                    }
                    match ks {
                        XK_1 | XK_KP_1 | XK_S | XK_S_UPPER => {
                            return Ok(PickerOutcome::Action(PickerAction::Screenshot));
                        }
                        XK_2 | XK_KP_2 | XK_O | XK_O_UPPER => {
                            return Ok(PickerOutcome::Action(PickerAction::Ocr));
                        }
                        XK_3 | XK_KP_3 | XK_Q | XK_Q_UPPER => {
                            return Ok(PickerOutcome::Action(PickerAction::QrScan));
                        }
                        XK_RETURN | XK_KP_ENTER | XK_SPACE => {
                            return Ok(PickerOutcome::Action(PickerAction::ALL[selected]));
                        }
                        XK_LEFT | XK_H | XK_H_UPPER | XK_ISO_LEFT_TAB => {
                            selected =
                                (selected + PickerAction::ALL.len() - 1) % PickerAction::ALL.len();
                            dirty = dirty.union(canvas.picker.bounds);
                        }
                        XK_TAB if shift => {
                            selected =
                                (selected + PickerAction::ALL.len() - 1) % PickerAction::ALL.len();
                            dirty = dirty.union(canvas.picker.bounds);
                        }
                        XK_RIGHT | XK_L | XK_L_UPPER | XK_TAB => {
                            selected = (selected + 1) % PickerAction::ALL.len();
                            dirty = dirty.union(canvas.picker.bounds);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if full_drag_transition || (drag.dragging && !dirty.is_empty()) {
            drag.composite_and_blit(overlay, canvas, full, full_drag_transition, dirty)?;
        } else if !dirty.is_empty() {
            canvas.render_picker_pill(selected);
            overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, dirty)?;
            overlay.flush()?;
        }
    }
}
