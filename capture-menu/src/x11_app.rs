//! Native X11 fullscreen overlay combining:
//! - top-center minimal 3-option picker pill (`Screenshot` | `OCR` | `QR Scan`)
//! - built-in region selection + arrow pointer annotation editor (copy PNG / save PNG)
//! - instant full-screen QR scanning with in-place multi-QR selection overlay

use std::env;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::CURRENT_TIME;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xinerama;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, GrabMode,
    GrabStatus, ImageFormat, KeyButMask, VisualClass, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::annotate::{
    ARROW_PALETTE, Arrow, DEFAULT_ARROW_THICKNESS, MAX_ARROW_THICKNESS, MIN_ARROW_THICKNESS,
    encode_annotated_region_png, next_screenshot_path, resolve_save_dir, write_png_file,
};
use crate::qr::{QrCodeMatch, Rect, scan_bgra_qr};
use crate::render::{
    EditorAction, OverlayCanvas, PickerAction, Theme, default_dwm_font, truncate_single_line,
};

const XC_CROSSHAIR: u16 = 34;
const XC_HAND2: u16 = 60;
const XC_LEFT_PTR: u16 = 68;

const DRAG_THRESHOLD_PX: i32 = 6;

const XK_BACKSPACE: u32 = 0xff08;
const XK_ESCAPE: u32 = 0xff1b;
const XK_RETURN: u32 = 0xff0d;
const XK_KP_ENTER: u32 = 0xff8d;
const XK_SPACE: u32 = 0x0020;
const XK_TAB: u32 = 0xff09;
const XK_ISO_LEFT_TAB: u32 = 0xfe20;
const XK_LEFT: u32 = 0xff51;
const XK_UP: u32 = 0xff52;
const XK_RIGHT: u32 = 0xff53;
const XK_DOWN: u32 = 0xff54;
const XK_PLUS: u32 = 0x002b;
const XK_MINUS: u32 = 0x002d;
const XK_EQUAL: u32 = 0x003d;
const XK_BRACKETLEFT: u32 = 0x005b;
const XK_BRACKETRIGHT: u32 = 0x005d;
const XK_KP_ADD: u32 = 0xffab;
const XK_KP_SUBTRACT: u32 = 0xffad;
const XK_1: u32 = 0x0031;
const XK_2: u32 = 0x0032;
const XK_3: u32 = 0x0033;
const XK_5: u32 = 0x0035;
const XK_9: u32 = 0x0039;
const XK_KP_1: u32 = 0xffb1;
const XK_KP_2: u32 = 0xffb2;
const XK_KP_3: u32 = 0xffb3;
const XK_KP_5: u32 = 0xffb5;
const XK_KP_9: u32 = 0xffb9;
const XK_C: u32 = 0x0063;
const XK_C_UPPER: u32 = 0x0043;
const XK_F: u32 = 0x0066;
const XK_F_UPPER: u32 = 0x0046;
const XK_H: u32 = 0x0068;
const XK_H_UPPER: u32 = 0x0048;
const XK_J: u32 = 0x006a;
const XK_J_UPPER: u32 = 0x004a;
const XK_K: u32 = 0x006b;
const XK_K_UPPER: u32 = 0x004b;
const XK_L: u32 = 0x006c;
const XK_L_UPPER: u32 = 0x004c;
const XK_O: u32 = 0x006f;
const XK_O_UPPER: u32 = 0x004f;
const XK_Q: u32 = 0x0071;
const XK_Q_UPPER: u32 = 0x0051;
const XK_R: u32 = 0x0072;
const XK_R_UPPER: u32 = 0x0052;
const XK_S: u32 = 0x0073;
const XK_S_UPPER: u32 = 0x0053;
const XK_U: u32 = 0x0075;
const XK_U_UPPER: u32 = 0x0055;
const XK_Y: u32 = 0x0079;
const XK_Y_UPPER: u32 = 0x0059;
const XK_Z: u32 = 0x007a;
const XK_Z_UPPER: u32 = 0x005a;

/// Runtime options for `capture-menu`.
#[derive(Debug, Clone)]
pub struct AppOptions {
    pub font: String,
    pub custom_font: bool,
    pub ocr_cmd: Option<Vec<String>>,
    pub save_dir: Option<PathBuf>,
    pub output_path: Option<PathBuf>,
    pub direct_screenshot: bool,
    pub direct_qr: bool,
    pub print_stdout: bool,
    pub notify: bool,
    pub copy_primary: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            font: default_dwm_font().to_string(),
            custom_font: false,
            ocr_cmd: None,
            save_dir: None,
            output_path: None,
            direct_screenshot: false,
            direct_qr: false,
            print_stdout: false,
            notify: true,
            copy_primary: true,
        }
    }
}

enum PickerOutcome {
    Cancelled,
    Action(PickerAction),
    ScreenshotRegion(Rect),
}

enum EditorOutcome {
    Cancelled,
    Reselect,
    Copy { region: Rect, arrows: Vec<Arrow> },
    Save { region: Rect, arrows: Vec<Arrow> },
}

struct KeyMap {
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
}

impl KeyMap {
    fn load(conn: &RustConnection) -> Result<Self, String> {
        let setup = conn.setup();
        let min_kc = setup.min_keycode;
        let max_kc = setup.max_keycode;
        let count = max_kc.saturating_sub(min_kc).saturating_add(1);
        let reply = conn
            .get_keyboard_mapping(min_kc, count)
            .map_err(|e| format!("get_keyboard_mapping failed: {e}"))?
            .reply()
            .map_err(|e| format!("get_keyboard_mapping reply failed: {e}"))?;
        Ok(Self {
            min_keycode: min_kc,
            keysyms_per_keycode: reply.keysyms_per_keycode as usize,
            keysyms: reply.keysyms,
        })
    }

    fn keysym(&self, keycode: u8) -> u32 {
        if keycode < self.min_keycode || self.keysyms_per_keycode == 0 {
            return 0;
        }
        let idx = (keycode - self.min_keycode) as usize * self.keysyms_per_keycode;
        let col0 = self.keysyms.get(idx).copied().unwrap_or(0);
        if self.keysyms_per_keycode > 1 {
            let col1 = self.keysyms.get(idx + 1).copied().unwrap_or(0);
            if (XK_KP_1..=XK_KP_9).contains(&col1) {
                return col1;
            }
        }
        col0
    }
}

/// Owned fullscreen X11 overlay window and its cursors/GC.
struct OverlayWindow<'a> {
    conn: &'a RustConnection,
    win: u32,
    gc: u32,
    root_depth: u8,
    crosshair_cursor: u32,
    ptr_cursor: u32,
    hand_cursor: u32,
    current_cursor: u32,
    ptr_mask: EventMask,
    keymap: KeyMap,
}

impl<'a> OverlayWindow<'a> {
    fn open(
        conn: &'a RustConnection,
        screen_num: usize,
        initial_cursor_glyph: u16,
    ) -> Result<Self, String> {
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        let root_depth = screen.root_depth;
        let width = screen.width_in_pixels;
        let height = screen.height_in_pixels;

        let win = conn
            .generate_id()
            .map_err(|e| format!("generate_id failed: {e}"))?;
        let gc = conn
            .generate_id()
            .map_err(|e| format!("generate_id failed: {e}"))?;
        let cursor_font = conn
            .generate_id()
            .map_err(|e| format!("generate_id failed: {e}"))?;
        conn.open_font(cursor_font, b"cursor")
            .map_err(|e| format!("open_font failed: {e}"))?;
        let crosshair_cursor = create_glyph_cursor(conn, cursor_font, XC_CROSSHAIR)?;
        let ptr_cursor = create_glyph_cursor(conn, cursor_font, XC_LEFT_PTR)?;
        let hand_cursor = create_glyph_cursor(conn, cursor_font, XC_HAND2)?;
        let _ = conn.close_font(cursor_font);

        let initial_cursor = match initial_cursor_glyph {
            XC_HAND2 => hand_cursor,
            XC_LEFT_PTR => ptr_cursor,
            _ => crosshair_cursor,
        };

        let win_mask = EventMask::EXPOSURE
            | EventMask::KEY_PRESS
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION;
        conn.create_window(
            root_depth,
            win,
            root,
            0,
            0,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new()
                .override_redirect(1)
                .event_mask(win_mask)
                .cursor(initial_cursor),
        )
        .map_err(|e| format!("create_window failed: {e}"))?;
        conn.create_gc(gc, win, &CreateGCAux::new())
            .map_err(|e| format!("create_gc failed: {e}"))?;
        conn.map_window(win)
            .map_err(|e| format!("map_window failed: {e}"))?;

        let ptr_mask =
            EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        grab_inputs_with_retry(conn, win, ptr_mask, initial_cursor)?;
        let keymap = KeyMap::load(conn)?;

        Ok(Self {
            conn,
            win,
            gc,
            root_depth,
            crosshair_cursor,
            ptr_cursor,
            hand_cursor,
            current_cursor: initial_cursor,
            ptr_mask,
            keymap,
        })
    }

    fn set_cursor(&mut self, cursor: u32) {
        if self.current_cursor != cursor {
            self.current_cursor = cursor;
            set_grab_cursor(self.conn, self.win, cursor, self.ptr_mask);
        }
    }

    fn blit(&self, canvas: &OverlayCanvas, rect: Rect) -> Result<(), String> {
        blit_buffer(
            self.conn,
            self.win,
            self.gc,
            self.root_depth,
            &canvas.out_bgra,
            canvas.width,
            canvas.height,
            rect,
        )
    }

    fn drain_events(&self) -> Result<Vec<Event>, String> {
        let first_ev = self
            .conn
            .wait_for_event()
            .map_err(|e| format!("X11 event error: {e}"))?;
        let mut events = vec![first_ev];
        while let Some(ev) = self
            .conn
            .poll_for_event()
            .map_err(|e| format!("X11 poll error: {e}"))?
        {
            if matches!(ev, Event::MotionNotify(_))
                && matches!(events.last(), Some(Event::MotionNotify(_)))
            {
                *events.last_mut().expect("non-empty") = ev;
            } else {
                events.push(ev);
            }
        }
        Ok(events)
    }

    fn close(self) {
        let _ = self.conn.ungrab_pointer(CURRENT_TIME);
        let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.free_gc(self.gc);
        let _ = self.conn.free_cursor(self.crosshair_cursor);
        let _ = self.conn.free_cursor(self.ptr_cursor);
        let _ = self.conn.free_cursor(self.hand_cursor);
        let _ = self.conn.flush();
        let _ = self.conn.sync();
    }
}

/// Entry point: capture the screen once, show the minimal floating picker (with instant
/// drag-to-screenshot + arrow pointer annotation), and execute the chosen action.
pub fn run_app(opts: AppOptions) -> Result<(), String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|e| format!("failed to connect to X11 display: {e}"))?;
    let screen = &conn.setup().roots[screen_num];
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let mon = active_monitor_rect(&conn, screen_num);
    let base_bgra = capture_root_bgra(&conn, screen_num)?;

    // Fast path: `--qr` skips the picker bar completely.
    if opts.direct_qr {
        return handle_qr_scan(&conn, screen_num, base_bgra, width, height, mon, &opts, None);
    }

    let mut canvas = OverlayCanvas::new(
        width,
        height,
        base_bgra,
        mon,
        &opts.font,
        Theme::from_dwm_config(),
    );
    let mut overlay = OverlayWindow::open(&conn, screen_num, XC_CROSSHAIR)?;

    // Fast path: `--screenshot` skips the picker bar and goes straight to region selection.
    if opts.direct_screenshot {
        return run_screenshot_flow(overlay, &mut canvas, mon, None, &opts);
    }

    let outcome = run_picker_loop(&mut overlay, &mut canvas)?;

    match outcome {
        PickerOutcome::Cancelled => {
            overlay.close();
            Ok(())
        }
        PickerOutcome::ScreenshotRegion(region) => {
            run_screenshot_flow(overlay, &mut canvas, mon, Some(region), &opts)
        }
        PickerOutcome::Action(PickerAction::Screenshot) => {
            run_screenshot_flow(overlay, &mut canvas, mon, None, &opts)
        }
        PickerOutcome::Action(PickerAction::Ocr) => {
            overlay.close();
            drop(conn);
            let cmd = resolve_ocr_command(&opts);
            exec_command(&cmd)
        }
        PickerOutcome::Action(PickerAction::QrScan) => {
            let base = canvas.base_bgra;
            handle_qr_scan(
                &conn,
                screen_num,
                base,
                width,
                height,
                mon,
                &opts,
                Some((overlay, canvas.font, canvas.sub_font, canvas.theme, canvas.picker)),
            )
        }
    }
}

/// Built-in screenshot flow: select region -> annotate with arrow pointers by default -> Copy/Save PNG.
fn run_screenshot_flow(
    mut overlay: OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    mon: Rect,
    initial_region: Option<Rect>,
    opts: &AppOptions,
) -> Result<(), String> {
    let mut pending_region = initial_region;
    loop {
        let sel = match pending_region.take() {
            Some(r) => r,
            None => match run_region_select_loop(&mut overlay, canvas, mon)? {
                Some(r) => r,
                None => {
                    overlay.close();
                    return Ok(());
                }
            },
        };

        match run_editor_loop(&mut overlay, canvas, sel, mon)? {
            EditorOutcome::Cancelled => {
                overlay.close();
                return Ok(());
            }
            EditorOutcome::Reselect => continue,
            EditorOutcome::Copy { region, arrows } => {
                let png_bytes = encode_annotated_region_png(
                    &canvas.base_bgra,
                    canvas.width,
                    canvas.height,
                    region,
                    &arrows,
                )?;
                overlay.close();
                return finish_screenshot_copy(&png_bytes, region, arrows.len(), opts);
            }
            EditorOutcome::Save { region, arrows } => {
                let png_bytes = encode_annotated_region_png(
                    &canvas.base_bgra,
                    canvas.width,
                    canvas.height,
                    region,
                    &arrows,
                )?;
                overlay.close();
                return finish_screenshot_save(&png_bytes, region, arrows.len(), opts);
            }
        }
    }
}

/// Standalone drag-to-select-region loop (entered from `Screenshot` pill, `--screenshot`, or `Reselect`).
fn run_region_select_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    mon: Rect,
) -> Result<Option<Rect>, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    overlay.set_cursor(overlay.crosshair_cursor);
    canvas.render_region_select_hint(mon);
    overlay.blit(canvas, full)?;
    overlay
        .conn
        .flush()
        .map_err(|e| format!("flush failed: {e}"))?;

    let mut drag_origin: Option<(i32, i32)> = None;
    let mut dragging_box = false;
    let mut drag_rect = Rect::default();
    let mut prev_drag_rect = Rect::default();
    let mut prev_badge = Rect::default();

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
                    if let Some((ox, oy)) = drag_origin {
                        if !dragging_box {
                            if (px - ox).abs().max((py - oy).abs()) >= DRAG_THRESHOLD_PX {
                                dragging_box = true;
                                drag_rect = Rect::from_points(ox, oy, px, py);
                                full_drag_transition = true;
                            }
                        } else {
                            drag_rect = Rect::from_points(ox, oy, px, py);
                            let cur_badge = canvas.drag_badge_rect(drag_rect);
                            dirty = dirty
                                .union(prev_drag_rect)
                                .union(drag_rect)
                                .expand(4)
                                .union(prev_badge)
                                .union(cur_badge);
                        }
                    }
                }
                Event::ButtonPress(e) => {
                    if e.detail == 1 {
                        drag_origin = Some((e.event_x as i32, e.event_y as i32));
                        dragging_box = false;
                        drag_rect = Rect::default();
                    } else if e.detail == 3 {
                        return Ok(None);
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1
                        && let Some((ox, oy)) = drag_origin.take()
                    {
                        let final_rect =
                            Rect::from_points(ox, oy, e.event_x as i32, e.event_y as i32)
                                .clamp(canvas.width as i32, canvas.height as i32);
                        if dragging_box
                            && final_rect.w >= DRAG_THRESHOLD_PX
                            && final_rect.h >= DRAG_THRESHOLD_PX
                        {
                            return Ok(Some(final_rect));
                        }
                        // Tiny click without drag resets cleanly so user can try again.
                        dragging_box = false;
                        drag_rect = Rect::default();
                        canvas.render_region_select_hint(mon);
                        dirty = full;
                    }
                }
                Event::KeyPress(e) => {
                    let ks = overlay.keymap.keysym(e.detail);
                    match ks {
                        XK_ESCAPE => return Ok(None),
                        XK_RETURN | XK_KP_ENTER | XK_SPACE | XK_F | XK_F_UPPER if !dragging_box => {
                            return Ok(Some(mon.clamp(canvas.width as i32, canvas.height as i32)));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if full_drag_transition {
            canvas.composite_drag_region(full, drag_rect);
            prev_drag_rect = drag_rect;
            prev_badge = canvas.drag_badge_rect(drag_rect);
            overlay.blit(canvas, full)?;
            overlay
                .conn
                .flush()
                .map_err(|e| format!("flush failed: {e}"))?;
        } else if !dirty.is_empty() {
            if dragging_box {
                let actual = canvas.composite_drag_region(dirty, drag_rect);
                prev_drag_rect = drag_rect;
                prev_badge = canvas.drag_badge_rect(drag_rect);
                overlay.blit(canvas, actual)?;
            } else {
                overlay.blit(canvas, dirty)?;
            }
            overlay
                .conn
                .flush()
                .map_err(|e| format!("flush failed: {e}"))?;
        }
    }
}

/// Interactive region editor loop with arrow pointer annotation active by default.
fn run_editor_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    sel: Rect,
    mon: Rect,
) -> Result<EditorOutcome, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    let mut arrows: Vec<Arrow> = Vec::new();
    let mut redo_stack: Vec<Arrow> = Vec::new();
    let mut color_idx = 0usize;
    let mut thickness = DEFAULT_ARROW_THICKNESS;
    let mut toolbar = canvas.compute_editor_toolbar(sel, mon, thickness);
    let mut hovered: Option<EditorAction> = None;

    let mut active_start: Option<(i32, i32)> = None;
    let mut active_arrow: Option<Arrow> = None;
    let mut prev_active_bounds = Rect::default();

    overlay.set_cursor(overlay.crosshair_cursor);
    canvas.composite_editor(
        full,
        sel,
        &arrows,
        None,
        ARROW_PALETTE[color_idx],
        thickness,
        &toolbar,
        hovered,
    );
    overlay.blit(canvas, full)?;
    overlay
        .conn
        .flush()
        .map_err(|e| format!("flush failed: {e}"))?;

    let clamp_to_sel = |px: i32, py: i32| -> (i32, i32) {
        let ex = px.clamp(sel.x, (sel.right() - 1).max(sel.x));
        let ey = py.clamp(sel.y, (sel.bottom() - 1).max(sel.y));
        (ex, ey)
    };

    loop {
        let events = overlay.drain_events()?;
        let mut dirty = Rect::default();

        for ev in events {
            match ev {
                Event::Expose(e) if e.count == 0 => {
                    dirty = full;
                }
                Event::MotionNotify(e) => {
                    let px = e.event_x as i32;
                    let py = e.event_y as i32;
                    if let Some((sx, sy)) = active_start {
                        let end = clamp_to_sel(px, py);
                        let cand = Arrow::new((sx, sy), end, ARROW_PALETTE[color_idx], thickness);
                        active_arrow = cand.is_valid().then_some(cand);
                        let cur_bounds = active_arrow.map_or(Rect::default(), |a| a.bounding_rect());
                        dirty = dirty
                            .union(prev_active_bounds)
                            .union(cur_bounds)
                            .expand(2);
                        prev_active_bounds = cur_bounds;
                        overlay.set_cursor(overlay.crosshair_cursor);
                    } else {
                        let next_hover = toolbar.hit_test(px, py);
                        if next_hover != hovered {
                            hovered = next_hover;
                            dirty = dirty.union(toolbar.bounds);
                        }
                        if next_hover.is_some() {
                            overlay.set_cursor(overlay.hand_cursor);
                        } else if sel.contains(px, py) {
                            overlay.set_cursor(overlay.crosshair_cursor);
                        } else {
                            overlay.set_cursor(overlay.ptr_cursor);
                        }
                    }
                }
                Event::ButtonPress(e) => {
                    let px = e.event_x as i32;
                    let py = e.event_y as i32;
                    match e.detail {
                        1 => {
                            if let Some(action) = toolbar.hit_test(px, py) {
                                match action {
                                    EditorAction::Color => {
                                        color_idx = (color_idx + 1) % ARROW_PALETTE.len();
                                        dirty = dirty.union(toolbar.bounds);
                                    }
                                    EditorAction::Undo => {
                                        if let Some(popped) = arrows.pop() {
                                            let old_badge =
                                                canvas.region_badge_rect(sel, arrows.len() + 1);
                                            let new_badge =
                                                canvas.region_badge_rect(sel, arrows.len());
                                            redo_stack.push(popped);
                                            dirty = dirty
                                                .union(popped.bounding_rect())
                                                .expand(2)
                                                .union(old_badge)
                                                .union(new_badge)
                                                .union(toolbar.bounds);
                                        }
                                    }
                                    EditorAction::Reselect => {
                                        return Ok(EditorOutcome::Reselect);
                                    }
                                    EditorAction::Save => {
                                        return Ok(EditorOutcome::Save {
                                            region: sel,
                                            arrows,
                                        });
                                    }
                                    EditorAction::Copy => {
                                        return Ok(EditorOutcome::Copy {
                                            region: sel,
                                            arrows,
                                        });
                                    }
                                }
                            } else if sel.contains(px, py) {
                                active_start = Some((px, py));
                                active_arrow = None;
                                prev_active_bounds = Rect::default();
                                overlay.set_cursor(overlay.crosshair_cursor);
                            }
                        }
                        3 => {
                            if active_start.take().is_some() {
                                active_arrow = None;
                                dirty = dirty.union(prev_active_bounds).expand(2);
                                prev_active_bounds = Rect::default();
                            } else {
                                return Ok(EditorOutcome::Cancelled);
                            }
                        }
                        4 => {
                            let next = (thickness + 1).min(MAX_ARROW_THICKNESS);
                            if next != thickness {
                                thickness = next;
                                let old_tb = toolbar.bounds;
                                toolbar = canvas.compute_editor_toolbar(sel, mon, thickness);
                                dirty = dirty.union(old_tb).union(toolbar.bounds);
                            }
                        }
                        5 => {
                            let next = (thickness - 1).max(MIN_ARROW_THICKNESS);
                            if next != thickness {
                                thickness = next;
                                let old_tb = toolbar.bounds;
                                toolbar = canvas.compute_editor_toolbar(sel, mon, thickness);
                                dirty = dirty.union(old_tb).union(toolbar.bounds);
                            }
                        }
                        _ => {}
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1
                        && let Some((sx, sy)) = active_start.take()
                    {
                        let end = clamp_to_sel(e.event_x as i32, e.event_y as i32);
                        let cand = Arrow::new((sx, sy), end, ARROW_PALETTE[color_idx], thickness);
                        if cand.is_valid() {
                            let old_badge = canvas.region_badge_rect(sel, arrows.len());
                            arrows.push(cand);
                            redo_stack.clear();
                            let new_badge = canvas.region_badge_rect(sel, arrows.len());
                            dirty = dirty
                                .union(prev_active_bounds)
                                .union(cand.bounding_rect())
                                .expand(2)
                                .union(old_badge)
                                .union(new_badge)
                                .union(toolbar.bounds);
                        } else {
                            dirty = dirty.union(prev_active_bounds).expand(2);
                        }
                        active_arrow = None;
                        prev_active_bounds = Rect::default();
                    }
                }
                Event::KeyPress(e) => {
                    let ks = overlay.keymap.keysym(e.detail);
                    let ctrl = e.state.contains(KeyButMask::CONTROL);
                    let shift = e.state.contains(KeyButMask::SHIFT);

                    if ks == XK_ESCAPE {
                        if active_start.take().is_some() {
                            active_arrow = None;
                            dirty = dirty.union(prev_active_bounds).expand(2);
                            prev_active_bounds = Rect::default();
                            continue;
                        }
                        return Ok(EditorOutcome::Cancelled);
                    }

                    if active_start.is_some() {
                        continue;
                    }

                    match ks {
                        XK_RETURN | XK_KP_ENTER | XK_SPACE => {
                            return Ok(EditorOutcome::Copy {
                                region: sel,
                                arrows,
                            });
                        }
                        XK_C | XK_C_UPPER if ctrl => {
                            return Ok(EditorOutcome::Copy {
                                region: sel,
                                arrows,
                            });
                        }
                        XK_S | XK_S_UPPER => {
                            return Ok(EditorOutcome::Save {
                                region: sel,
                                arrows,
                            });
                        }
                        XK_R | XK_R_UPPER => {
                            return Ok(EditorOutcome::Reselect);
                        }
                        XK_Z | XK_Z_UPPER if shift => {
                            if let Some(restored) = redo_stack.pop() {
                                let old_badge = canvas.region_badge_rect(sel, arrows.len());
                                arrows.push(restored);
                                let new_badge = canvas.region_badge_rect(sel, arrows.len());
                                dirty = dirty
                                    .union(restored.bounding_rect())
                                    .expand(2)
                                    .union(old_badge)
                                    .union(new_badge)
                                    .union(toolbar.bounds);
                            }
                        }
                        XK_Y | XK_Y_UPPER if ctrl => {
                            if let Some(restored) = redo_stack.pop() {
                                let old_badge = canvas.region_badge_rect(sel, arrows.len());
                                arrows.push(restored);
                                let new_badge = canvas.region_badge_rect(sel, arrows.len());
                                dirty = dirty
                                    .union(restored.bounding_rect())
                                    .expand(2)
                                    .union(old_badge)
                                    .union(new_badge)
                                    .union(toolbar.bounds);
                            }
                        }
                        XK_Z | XK_Z_UPPER | XK_U | XK_U_UPPER | XK_BACKSPACE => {
                            if let Some(popped) = arrows.pop() {
                                let old_badge = canvas.region_badge_rect(sel, arrows.len() + 1);
                                let new_badge = canvas.region_badge_rect(sel, arrows.len());
                                redo_stack.push(popped);
                                dirty = dirty
                                    .union(popped.bounding_rect())
                                    .expand(2)
                                    .union(old_badge)
                                    .union(new_badge)
                                    .union(toolbar.bounds);
                            }
                        }
                        XK_C | XK_C_UPPER => {
                            color_idx = (color_idx + 1) % ARROW_PALETTE.len();
                            dirty = dirty.union(toolbar.bounds);
                        }
                        XK_1..=XK_5 => {
                            let idx = (ks - XK_1) as usize;
                            if idx != color_idx && idx < ARROW_PALETTE.len() {
                                color_idx = idx;
                                dirty = dirty.union(toolbar.bounds);
                            }
                        }
                        XK_KP_1..=XK_KP_5 => {
                            let idx = (ks - XK_KP_1) as usize;
                            if idx != color_idx && idx < ARROW_PALETTE.len() {
                                color_idx = idx;
                                dirty = dirty.union(toolbar.bounds);
                            }
                        }
                        XK_PLUS | XK_EQUAL | XK_BRACKETRIGHT | XK_KP_ADD => {
                            let next = (thickness + 1).min(MAX_ARROW_THICKNESS);
                            if next != thickness {
                                thickness = next;
                                let old_tb = toolbar.bounds;
                                toolbar = canvas.compute_editor_toolbar(sel, mon, thickness);
                                dirty = dirty.union(old_tb).union(toolbar.bounds);
                            }
                        }
                        XK_MINUS | XK_BRACKETLEFT | XK_KP_SUBTRACT => {
                            let next = (thickness - 1).max(MIN_ARROW_THICKNESS);
                            if next != thickness {
                                thickness = next;
                                let old_tb = toolbar.bounds;
                                toolbar = canvas.compute_editor_toolbar(sel, mon, thickness);
                                dirty = dirty.union(old_tb).union(toolbar.bounds);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if !dirty.is_empty() {
            let actual = canvas.composite_editor(
                dirty,
                sel,
                &arrows,
                active_arrow,
                ARROW_PALETTE[color_idx],
                thickness,
                &toolbar,
                hovered,
            );
            overlay.blit(canvas, actual)?;
            overlay
                .conn
                .flush()
                .map_err(|e| format!("flush failed: {e}"))?;
        }
    }
}

type ReusableOverlay<'a> = (
    OverlayWindow<'a>,
    Option<crate::render::UiFont>,
    Option<crate::render::UiFont>,
    Theme,
    crate::render::PickerLayout,
);

#[allow(clippy::too_many_arguments)]
fn handle_qr_scan<'a>(
    conn: &'a RustConnection,
    screen_num: usize,
    base_bgra: Vec<u8>,
    width: usize,
    height: usize,
    mon: Rect,
    opts: &AppOptions,
    existing: Option<ReusableOverlay<'a>>,
) -> Result<(), String> {
    let qrs = scan_bgra_qr(&base_bgra, width, height);
    match qrs.len() {
        0 => {
            if let Some((overlay, ..)) = existing {
                overlay.close();
            }
            eprintln!("capture-menu: no QR code found on screen");
            if opts.notify {
                send_notification("QR Scan", "No QR code found on screen");
            }
            Ok(())
        }
        1 => {
            if let Some((overlay, ..)) = existing {
                overlay.close();
            }
            finish_qr_copy(&qrs[0].text, opts)
        }
        _ => {
            let (mut overlay, mut canvas) = if let Some((ov, font, sub_font, theme, picker)) = existing
            {
                let c = OverlayCanvas {
                    width,
                    height,
                    out_bgra: vec![0u8; base_bgra.len()],
                    base_bgra,
                    font,
                    sub_font,
                    theme,
                    picker,
                };
                (ov, c)
            } else {
                let ov = OverlayWindow::open(conn, screen_num, XC_LEFT_PTR)?;
                let c = OverlayCanvas::new(
                    width,
                    height,
                    base_bgra,
                    mon,
                    &opts.font,
                    Theme::from_dwm_config(),
                );
                (ov, c)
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

/// Interactive loop for the top-center picker pill + instant drag-anywhere screenshot selection.
fn run_picker_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
) -> Result<PickerOutcome, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    let mut selected = 0usize;
    canvas.render_picker_pill(selected);
    overlay.blit(canvas, full)?;
    overlay
        .conn
        .flush()
        .map_err(|e| format!("flush failed: {e}"))?;

    let mut drag_origin: Option<(i32, i32)> = None;
    let mut dragging_box = false;
    let mut drag_rect = Rect::default();
    let mut prev_drag_rect = Rect::default();
    let mut prev_badge = Rect::default();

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
                    if let Some((ox, oy)) = drag_origin {
                        if !dragging_box {
                            if (px - ox).abs().max((py - oy).abs()) >= DRAG_THRESHOLD_PX {
                                dragging_box = true;
                                drag_rect = Rect::from_points(ox, oy, px, py);
                                full_drag_transition = true;
                            }
                        } else {
                            drag_rect = Rect::from_points(ox, oy, px, py);
                            let cur_badge = canvas.drag_badge_rect(drag_rect);
                            dirty = dirty
                                .union(prev_drag_rect)
                                .union(drag_rect)
                                .expand(4)
                                .union(prev_badge)
                                .union(cur_badge);
                        }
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
                        if !dragging_box
                            && let Some(idx) = canvas.picker.hit_test(px, py)
                        {
                            return Ok(PickerOutcome::Action(PickerAction::ALL[idx]));
                        }
                        if !canvas.picker.bounds.contains(px, py) {
                            drag_origin = Some((px, py));
                            dragging_box = false;
                            drag_rect = Rect::default();
                            overlay.set_cursor(overlay.crosshair_cursor);
                        }
                    } else if e.detail == 3 {
                        return Ok(PickerOutcome::Cancelled);
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1
                        && let Some((ox, oy)) = drag_origin.take()
                    {
                        let final_rect =
                            Rect::from_points(ox, oy, e.event_x as i32, e.event_y as i32)
                                .clamp(canvas.width as i32, canvas.height as i32);
                        if dragging_box
                            && final_rect.w >= DRAG_THRESHOLD_PX
                            && final_rect.h >= DRAG_THRESHOLD_PX
                        {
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
                    if dragging_box {
                        continue;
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

        if full_drag_transition {
            canvas.composite_drag_region(full, drag_rect);
            prev_drag_rect = drag_rect;
            prev_badge = canvas.drag_badge_rect(drag_rect);
            overlay.blit(canvas, full)?;
            overlay
                .conn
                .flush()
                .map_err(|e| format!("flush failed: {e}"))?;
        } else if !dirty.is_empty() {
            if dragging_box {
                let actual = canvas.composite_drag_region(dirty, drag_rect);
                prev_drag_rect = drag_rect;
                prev_badge = canvas.drag_badge_rect(drag_rect);
                overlay.blit(canvas, actual)?;
            } else {
                canvas.render_picker_pill(selected);
                overlay.blit(canvas, dirty)?;
            }
            overlay
                .conn
                .flush()
                .map_err(|e| format!("flush failed: {e}"))?;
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
    overlay.blit(canvas, full)?;
    overlay
        .conn
        .flush()
        .map_err(|e| format!("flush failed: {e}"))?;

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
            overlay.blit(canvas, full)?;
            overlay
                .conn
                .flush()
                .map_err(|e| format!("flush failed: {e}"))?;
        }
    }
}

// --- Process & clipboard helpers ---

fn resolve_ocr_command(opts: &AppOptions) -> Vec<String> {
    if let Some(custom) = &opts.ocr_cmd {
        return custom.clone();
    }
    let bin = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join("ocr-select")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("ocr-select"));

    let mut cmd = vec![bin.to_string_lossy().into_owned()];
    if opts.custom_font {
        cmd.push("-fn".to_string());
        cmd.push(opts.font.clone());
    }
    if opts.print_stdout {
        cmd.push("--stdout".to_string());
    }
    if opts.notify {
        cmd.push("--notify".to_string());
    }
    if !opts.copy_primary {
        cmd.push("--no-primary".to_string());
    }
    cmd
}

fn exec_command(cmd: &[String]) -> Result<(), String> {
    let Some((prog, args)) = cmd.split_first() else {
        return Err("empty command".to_string());
    };
    let err = Command::new(prog).args(args).exec();
    Err(format!("failed to exec '{prog}': {err}"))
}

fn finish_screenshot_copy(
    png_bytes: &[u8],
    region: Rect,
    arrow_count: usize,
    opts: &AppOptions,
) -> Result<(), String> {
    copy_png_to_clipboard(png_bytes)?;
    let detail = match arrow_count {
        0 => format!("{}×{} PNG copied to clipboard", region.w, region.h),
        1 => format!(
            "{}×{} PNG (1 arrow) copied to clipboard",
            region.w, region.h
        ),
        n => format!(
            "{}×{} PNG ({n} arrows) copied to clipboard",
            region.w, region.h
        ),
    };
    if opts.print_stdout {
        println!("{detail}");
    }
    if opts.notify {
        send_notification("Screenshot copied", &detail);
    }
    Ok(())
}

fn finish_screenshot_save(
    png_bytes: &[u8],
    region: Rect,
    arrow_count: usize,
    opts: &AppOptions,
) -> Result<(), String> {
    let path = match &opts.output_path {
        Some(p) => p.clone(),
        None => {
            let dir = resolve_save_dir(opts.save_dir.as_deref());
            next_screenshot_path(&dir)
        }
    };
    write_png_file(&path, png_bytes)?;
    if opts.print_stdout {
        println!("{}", path.display());
    }
    if opts.notify {
        let suffix = match arrow_count {
            0 => String::new(),
            1 => " · 1 arrow".to_string(),
            n => format!(" · {n} arrows"),
        };
        let body = format!("{} ({}×{}{})", path.display(), region.w, region.h, suffix);
        send_notification("Screenshot saved", &body);
    }
    Ok(())
}

fn finish_qr_copy(text: &str, opts: &AppOptions) -> Result<(), String> {
    if opts.print_stdout {
        println!("{text}");
    }
    copy_to_clipboard(text, opts.copy_primary)?;
    if opts.notify {
        let preview = truncate_single_line(text, 120);
        let summary = format!("QR copied ({} chars)", text.chars().count());
        send_notification(&summary, &preview);
    }
    Ok(())
}

// --- X11 helpers ---

fn capture_root_bgra(conn: &RustConnection, screen_num: usize) -> Result<Vec<u8>, String> {
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let (red_mask, green_mask, blue_mask) = find_visual_masks(conn, screen_num);
    let lsb_first = conn.setup().image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST;
    let img = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            0,
            0,
            width as u16,
            height as u16,
            !0,
        )
        .map_err(|e| format!("get_image failed: {e}"))?
        .reply()
        .map_err(|e| format!("get_image reply failed: {e}"))?;
    normalize_captured_bgra(
        img.data, width, height, red_mask, green_mask, blue_mask, lsb_first,
    )
}

fn active_monitor_rect(conn: &RustConnection, screen_num: usize) -> Rect {
    let screen = &conn.setup().roots[screen_num];
    let full = Rect::new(
        0,
        0,
        screen.width_in_pixels as i32,
        screen.height_in_pixels as i32,
    );
    let ptr = conn
        .query_pointer(screen.root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| (r.root_x as i32, r.root_y as i32));

    let active = xinerama::is_active(conn)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.state != 0)
        .unwrap_or(false);
    if !active {
        return full;
    }
    let Ok(cookie) = xinerama::query_screens(conn) else {
        return full;
    };
    let Ok(reply) = cookie.reply() else {
        return full;
    };
    if reply.screen_info.is_empty() {
        return full;
    }
    if let Some((px, py)) = ptr {
        for s in &reply.screen_info {
            let r = Rect::new(s.x_org as i32, s.y_org as i32, s.width as i32, s.height as i32);
            if r.contains(px, py) {
                return r;
            }
        }
    }
    let s = &reply.screen_info[0];
    Rect::new(s.x_org as i32, s.y_org as i32, s.width as i32, s.height as i32)
}

fn grab_inputs_with_retry(
    conn: &RustConnection,
    win: u32,
    ptr_mask: EventMask,
    cursor: u32,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        let kb = conn
            .grab_keyboard(false, win, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .map_err(|e| format!("grab_keyboard failed: {e}"))?
            .reply()
            .map_err(|e| format!("grab_keyboard reply failed: {e}"))?;
        if kb.status == GrabStatus::SUCCESS || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(8));
    }

    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        let ptr = conn
            .grab_pointer(
                false,
                win,
                ptr_mask,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                x11rb::NONE,
                cursor,
                CURRENT_TIME,
            )
            .map_err(|e| format!("grab_pointer failed: {e}"))?
            .reply()
            .map_err(|e| format!("grab_pointer reply failed: {e}"))?;
        if ptr.status == GrabStatus::SUCCESS || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

fn set_grab_cursor(conn: &RustConnection, win: u32, cursor: u32, ptr_mask: EventMask) {
    let _ = conn.change_window_attributes(win, &ChangeWindowAttributesAux::new().cursor(cursor));
    let _ = conn.change_active_pointer_grab(cursor, CURRENT_TIME, ptr_mask);
    let _ = conn.flush();
}

fn create_glyph_cursor(conn: &RustConnection, font: u32, glyph: u16) -> Result<u32, String> {
    let cid = conn
        .generate_id()
        .map_err(|e| format!("generate_id failed: {e}"))?;
    conn.create_glyph_cursor(
        cid,
        font,
        font,
        glyph,
        glyph + 1,
        0xffff,
        0xffff,
        0xffff,
        0x0000,
        0x0000,
        0x0000,
    )
    .map_err(|e| format!("create_glyph_cursor failed: {e}"))?;
    Ok(cid)
}

fn find_visual_masks(conn: &RustConnection, screen_num: usize) -> (u32, u32, u32) {
    let screen = &conn.setup().roots[screen_num];
    let root_visual = screen.root_visual;
    for depth in &screen.allowed_depths {
        for vt in &depth.visuals {
            if vt.visual_id == root_visual
                && (vt.class == VisualClass::TRUE_COLOR || vt.class == VisualClass::DIRECT_COLOR)
            {
                return (vt.red_mask, vt.green_mask, vt.blue_mask);
            }
        }
    }
    (0x00ff_0000, 0x0000_ff00, 0x0000_00ff)
}

fn normalize_captured_bgra(
    raw: Vec<u8>,
    width: usize,
    height: usize,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
    lsb_first: bool,
) -> Result<Vec<u8>, String> {
    let expected = width * height * 4;
    if raw.len() != expected {
        return Err(format!(
            "unsupported X11 framebuffer size: got {} bytes for {}x{} (expected 32bpp)",
            raw.len(),
            width,
            height
        ));
    }
    if lsb_first && red_mask == 0x00ff_0000 && green_mask == 0x0000_ff00 && blue_mask == 0x0000_00ff
    {
        return Ok(raw);
    }

    let r_shift = red_mask.trailing_zeros();
    let g_shift = green_mask.trailing_zeros();
    let b_shift = blue_mask.trailing_zeros();
    let mut out = vec![0u8; expected];
    for (&src, dst) in raw
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let px = if lsb_first {
            u32::from_le_bytes(src)
        } else {
            u32::from_be_bytes(src)
        };
        dst[0] = ((px & blue_mask) >> b_shift) as u8;
        dst[1] = ((px & green_mask) >> g_shift) as u8;
        dst[2] = ((px & red_mask) >> r_shift) as u8;
        dst[3] = 0xFF;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn blit_buffer(
    conn: &RustConnection,
    win: u32,
    gc: u32,
    depth: u8,
    bgra: &[u8],
    width: usize,
    height: usize,
    rect: Rect,
) -> Result<(), String> {
    let r = rect.clamp(width as i32, height as i32);
    if r.is_empty() {
        return Ok(());
    }
    let dw = r.w as usize;
    let dh = r.h as usize;
    let row_bytes = dw * 4;
    let max_req = conn.maximum_request_bytes().saturating_sub(64).max(row_bytes);
    let rows_per_chunk = (max_req / row_bytes).max(1).min(dh);

    let mut row_off = 0usize;
    let mut scratch = Vec::new();
    let full_width = r.x == 0 && dw == width;

    while row_off < dh {
        let chunk_h = (dh - row_off).min(rows_per_chunk);
        let y_start = r.y as usize + row_off;
        let slice: &[u8] = if full_width {
            let start = y_start * width * 4;
            let end = (y_start + chunk_h) * width * 4;
            &bgra[start..end]
        } else {
            scratch.clear();
            scratch.reserve(chunk_h * row_bytes);
            let x_start = r.x as usize;
            for row in 0..chunk_h {
                let start = ((y_start + row) * width + x_start) * 4;
                scratch.extend_from_slice(&bgra[start..start + row_bytes]);
            }
            scratch.as_slice()
        };

        conn.put_image(
            ImageFormat::Z_PIXMAP,
            win,
            gc,
            dw as u16,
            chunk_h as u16,
            r.x as i16,
            y_start as i16,
            0,
            depth,
            slice,
        )
        .map_err(|e| format!("put_image failed: {e}"))?;

        row_off += chunk_h;
    }
    Ok(())
}

pub fn copy_png_to_clipboard(png_bytes: &[u8]) -> Result<(), String> {
    let mut child = Command::new("xclip")
        .args(["-in", "-selection", "clipboard", "-t", "image/png"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("xclip (required for PNG clipboard copy): {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(png_bytes)
            .map_err(|e| format!("xclip write: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("xclip wait: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("xclip exited with {status}"))
    }
}

pub fn copy_to_clipboard(text: &str, copy_primary: bool) -> Result<(), String> {
    let run_clip = |program: &str, args: &[&str]| -> Result<(), String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("{program} write: {e}"))?;
        }
        let status = child
            .wait()
            .map_err(|e| format!("{program} wait: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program} exited with {status}"))
        }
    };

    if run_clip("xclip", &["-in", "-selection", "clipboard"]).is_ok() {
        if copy_primary {
            let _ = run_clip("xclip", &["-in", "-selection", "primary"]);
        }
        return Ok(());
    }

    if run_clip("xsel", &["--clipboard", "--input"]).is_ok() {
        if copy_primary {
            let _ = run_clip("xsel", &["--primary", "--input"]);
        }
        return Ok(());
    }

    Err("neither xclip nor xsel succeeded copying to clipboard".to_string())
}

fn send_notification(summary: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-t", "2500", summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
