//! Fullscreen `override_redirect` X11 overlay with zero-spin `poll(2)` loop,
//! live cursor switching, dirty-rect blitting, and clipboard integration.

use std::io::Write;
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::{read, write};
use rustix::pipe::{PipeFlags, pipe_with};
use x11rb::CURRENT_TIME;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, GrabMode,
    GrabStatus, ImageFormat, KeyButMask, VisualClass, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::layout::{Granularity, OcrDocument, Selection};
use crate::ocr::{OcrConfig, OcrEngine, Rect, WordBox};
use crate::render::{HudFont, OverlayCanvas, RenderParams, Theme, default_dwm_font};

const XC_CROSSHAIR: u16 = 34;
const XC_XTERM: u16 = 152;

const XK_ESCAPE: u32 = 0xff1b;
const XK_RETURN: u32 = 0xff0d;
const XK_KP_ENTER: u32 = 0xff8d;
const XK_TAB: u32 = 0xff09;
const XK_A: u32 = 0x0061;
const XK_C: u32 = 0x0063;
const XK_Q: u32 = 0x0071;
const XK_R: u32 = 0x0072;

/// Runtime options for the X11 overlay session.
#[derive(Debug, Clone)]
pub struct AppOptions {
    pub ocr: OcrConfig,
    pub font: String,
    pub print_stdout: bool,
    pub notify: bool,
    pub copy_primary: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            ocr: OcrConfig::default(),
            font: default_dwm_font().to_string(),
            print_stdout: false,
            notify: false,
            copy_primary: true,
        }
    }
}

enum OcrJobResult {
    FullScreen(Result<Vec<WordBox>, String>, Duration),
    Region(Rect, Result<Vec<WordBox>, String>, Duration),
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
        self.keysyms.get(idx).copied().unwrap_or(0)
    }
}

/// Normalize captured X11 ZPixmap bytes into canonical `[B, G, R, 0xFF]` format.
fn normalize_captured_bgra(
    raw: Vec<u8>,
    width: usize,
    height: usize,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
    lsb_first: bool,
) -> Result<(Vec<u8>, bool), String> {
    let expected = width * height * 4;
    if raw.len() != expected {
        return Err(format!(
            "unsupported X11 framebuffer size: got {} bytes for {}x{} (expected 32bpp)",
            raw.len(),
            width,
            height
        ));
    }
    // Fast path: standard Linux x86_64 Xorg TrueColor layout (`LSB_FIRST`, BGRX).
    if lsb_first && red_mask == 0x00ff_0000 && green_mask == 0x0000_ff00 && blue_mask == 0x0000_00ff
    {
        return Ok((raw, true));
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
    Ok((out, false))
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

fn blit_rect(
    conn: &RustConnection,
    win: u32,
    gc: u32,
    depth: u8,
    canvas: &OverlayCanvas,
    rect: Rect,
    scratch: &mut Vec<u8>,
) -> Result<(), String> {
    let r = rect.clamp(canvas.width as i32, canvas.height as i32);
    if r.is_empty() {
        return Ok(());
    }
    let dw = r.w as usize;
    let dh = r.h as usize;
    let row_bytes = dw * 4;
    let max_req = conn.maximum_request_bytes().saturating_sub(64).max(row_bytes);
    let rows_per_chunk = (max_req / row_bytes).max(1).min(dh);

    let full_width = r.x == 0 && dw == canvas.width;
    let mut row_off = 0usize;
    while row_off < dh {
        let chunk_h = (dh - row_off).min(rows_per_chunk);
        let y_start = r.y as usize + row_off;

        let slice: &[u8] = if full_width {
            let start = y_start * canvas.width * 4;
            let end = (y_start + chunk_h) * canvas.width * 4;
            &canvas.out_bgra[start..end]
        } else {
            scratch.clear();
            scratch.reserve(chunk_h * row_bytes);
            let x_start = r.x as usize;
            for row in 0..chunk_h {
                let start = ((y_start + row) * canvas.width + x_start) * 4;
                scratch.extend_from_slice(&canvas.out_bgra[start..start + row_bytes]);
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

/// Copy `text` into X11 clipboard (and optionally primary selection) using `xclip` / `xsel`.
/// Redirects stdout/stderr to `/dev/null` so `xclip`'s forked selection holder never blocks `wait()`.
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

fn send_notification(text: &str) {
    let preview: String = text.chars().take(120).collect();
    let summary = format!("OCR copied ({} chars)", text.chars().count());
    let _ = Command::new("notify-send")
        .args(["-t", "2000", &summary, &preview])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn notify_wake(wake_wr: &OwnedFd) {
    let _ = write(wake_wr, &[1u8]);
}

fn drain_wake(wake_rd: &OwnedFd) {
    let mut buf = [0u8; 64];
    while matches!(read(wake_rd, &mut buf), Ok(n) if n > 0) {}
}

fn spawn_ocr_job(
    engine: Arc<OcrEngine>,
    base_bgra: Arc<Vec<u8>>,
    width: usize,
    height: usize,
    crop: Option<Rect>,
    tx: Sender<OcrJobResult>,
    wake_wr: Arc<OwnedFd>,
) {
    thread::spawn(move || {
        let t0 = Instant::now();
        let target = crop.unwrap_or_else(|| Rect::new(0, 0, width as i32, height as i32));
        let res = engine.run(&base_bgra, width, height, target);
        let dt = t0.elapsed();
        let msg = match crop {
            Some(r) => OcrJobResult::Region(r, res, dt),
            None => OcrJobResult::FullScreen(res, dt),
        };
        let _ = tx.send(msg);
        notify_wake(&wake_wr);
    });
}

fn build_status_text(
    model_label: &str,
    scanning: bool,
    region_scanning: bool,
    error_msg: Option<&str>,
    doc: &OcrDocument,
    selection: &Selection,
    show_all: bool,
) -> String {
    if let Some(err) = error_msg {
        return format!("OCR error: {err} · Esc quit");
    }
    if region_scanning {
        return format!("Re-scanning region 2x ({model_label})...");
    }
    let selected_text = doc.selected_text(selection);
    if !selected_text.is_empty() {
        let chars = selected_text.chars().count();
        let words = selected_text.split_whitespace().count();
        let extra = if matches!(selection, Selection::Box(_)) {
            " · R 2x-rescan"
        } else {
            ""
        };
        return format!("{words}w {chars}c · Enter / Ctrl+C copy{extra} · Esc quit");
    }
    if scanning {
        return format!("Scanning ({model_label})... · Drag box now or wait · Esc quit");
    }
    if doc.is_empty() {
        return format!("No text found ({model_label}) · Drag box + R to 2x-scan · Esc quit");
    }
    let hint = if show_all { "Boxes on" } else { "Tab boxes" };
    format!(
        "{} words ({}) · Drag text or box · {} · Ctrl+A all · Esc quit",
        doc.words.len(),
        model_label,
        hint
    )
}

/// Capture the root X11 screen once (without opening an overlay) and run OCR, returning
/// `(capture_ms, ocr_ms, words)` for benchmarking and diagnostics.
pub fn run_headless_bench(opts: AppOptions) -> Result<(u128, u128, Vec<WordBox>), String> {
    let t_cap = Instant::now();
    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|e| format!("cannot open X11 display: {e}"))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let lsb_first =
        conn.setup().image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST;
    let (rm, gm, bm) = find_visual_masks(&conn, screen_num);

    let img_reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            0,
            0,
            width as u16,
            height as u16,
            u32::MAX,
        )
        .map_err(|e| format!("get_image failed: {e}"))?
        .reply()
        .map_err(|e| format!("get_image reply failed: {e}"))?;
    let (base_bgra, _) =
        normalize_captured_bgra(img_reply.data, width, height, rm, gm, bm, lsb_first)?;
    let cap_ms = t_cap.elapsed().as_millis();

    let t_ocr = Instant::now();
    let engine = OcrEngine::new(opts.ocr);
    let words = engine.run(&base_bgra, width, height, Rect::new(0, 0, width as i32, height as i32))?;
    let ocr_ms = t_ocr.elapsed().as_millis();
    Ok((cap_ms, ocr_ms, words))
}

/// Launch the fullscreen Live-Text OCR overlay on the active X11 display.
pub fn run_overlay(opts: AppOptions) -> Result<(), String> {
    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|e| format!("cannot open X11 display: {e}"))?;

    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let root_depth = screen.root_depth;
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let lsb_first =
        conn.setup().image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST;
    let (rm, gm, bm) = find_visual_masks(&conn, screen_num);

    // 1. Capture the entire screen immediately (~3-5ms over local X11 Unix socket).
    let img_reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            0,
            0,
            width as u16,
            height as u16,
            u32::MAX,
        )
        .map_err(|e| format!("get_image failed: {e}"))?
        .reply()
        .map_err(|e| format!("get_image reply failed: {e}"))?;

    let (base_bgra, _native_bgrx) =
        normalize_captured_bgra(img_reply.data, width, height, rm, gm, bm, lsb_first)?;

    // Share immutable screenshot bytes with background OCR worker without copying 8MB.
    let shared_bgra = Arc::new(base_bgra.clone());
    let hud_font = HudFont::load(&opts.font);
    let mut canvas = OverlayCanvas::new(width, height, base_bgra, hud_font, Theme::from_dwm_config());

    // 2. Create cursors & borderless fullscreen override_redirect window (bypasses dwm).
    let cursor_font = conn
        .generate_id()
        .map_err(|e| format!("generate_id failed: {e}"))?;
    conn.open_font(cursor_font, b"cursor")
        .map_err(|e| format!("open_font(cursor) failed: {e}"))?;
    let crosshair_cursor = create_glyph_cursor(&conn, cursor_font, XC_CROSSHAIR)?;
    let xterm_cursor = create_glyph_cursor(&conn, cursor_font, XC_XTERM)?;
    let _ = conn.close_font(cursor_font);

    let win = conn
        .generate_id()
        .map_err(|e| format!("generate_id failed: {e}"))?;
    let gc = conn
        .generate_id()
        .map_err(|e| format!("generate_id failed: {e}"))?;

    let win_aux = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(
            EventMask::EXPOSURE
                | EventMask::KEY_PRESS
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::POINTER_MOTION,
        )
        .cursor(crosshair_cursor);

    conn.create_window(
        root_depth,
        win,
        root,
        0,
        0,
        width as u16,
        height as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &win_aux,
    )
    .map_err(|e| format!("create_window failed: {e}"))?;

    conn.create_gc(gc, win, &CreateGCAux::new())
        .map_err(|e| format!("create_gc failed: {e}"))?;
    conn.map_window(win)
        .map_err(|e| format!("map_window failed: {e}"))?;

    // Grab keyboard & pointer (brief retry handles WM hotkey grabs still unwinding).
    let ptr_mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
    for _ in 0..20 {
        let kb_ok = conn
            .grab_keyboard(false, win, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.status == GrabStatus::SUCCESS);
        let ptr_ok = conn
            .grab_pointer(
                false,
                win,
                ptr_mask,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                win,
                crosshair_cursor,
                CURRENT_TIME,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.status == GrabStatus::SUCCESS);
        if kb_ok && ptr_ok {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let keymap = KeyMap::load(&conn)?;

    // 3. Paint the frozen screen + "SCANNING..." pill immediately before OCR finishes.
    let mut doc = OcrDocument::default();
    let mut selection = Selection::None;
    let mut hover_word: Option<usize> = None;
    let mut show_all_boxes = false;
    let mut scanning = true;
    let mut region_scanning = false;
    let mut error_msg: Option<String> = None;
    let mut scratch = Vec::new();

    let model_label = opts.ocr.model.label();
    let engine = Arc::new(OcrEngine::new(opts.ocr.clone()));
    let full_rect = Rect::new(0, 0, width as i32, height as i32);
    let mut prev_status = build_status_text(
        model_label,
        scanning,
        region_scanning,
        error_msg.as_deref(),
        &doc,
        &selection,
        show_all_boxes,
    );
    let mut prev_hud = canvas.hud_rect(&prev_status);

    canvas.composite_region(
        full_rect,
        &RenderParams {
            doc: &doc,
            selection: &selection,
            hover_word,
            show_all_boxes,
            status_text: &prev_status,
        },
    );
    blit_rect(&conn, win, gc, root_depth, &canvas, full_rect, &mut scratch)?;
    conn.flush().map_err(|e| format!("flush failed: {e}"))?;

    // 4. Kick off full-screen OCR on a background thread with a wake pipe.
    let (wake_rd, wake_wr) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC)
        .map_err(|e| format!("pipe failed: {e}"))?;
    let wake_wr = Arc::new(wake_wr);
    let (tx, rx): (Sender<OcrJobResult>, Receiver<OcrJobResult>) = mpsc::channel();

    spawn_ocr_job(
        Arc::clone(&engine),
        Arc::clone(&shared_bgra),
        width,
        height,
        None,
        tx.clone(),
        Arc::clone(&wake_wr),
    );

    // 5. Interactive event loop.
    let mut dragging = false;
    let mut drag_origin = (0i32, 0i32);
    let mut drag_is_box = false;
    let mut last_click_time: Option<Instant> = None;
    let mut last_click_pos = (0i32, 0i32);
    let mut click_streak = 0u8;
    let mut current_cursor = crosshair_cursor;
    let mut pending_dirty = Rect::default();
    let mut prev_sel_bounds = Rect::default();
    let mut copied_text: Option<String> = None;

    let mut running = true;
    while running {
        // Drain all available X11 events (coalescing MotionNotify to the latest pointer position).
        let mut latest_motion: Option<(i32, i32)> = None;
        while let Some(ev) = conn
            .poll_for_event()
            .map_err(|e| format!("poll_for_event failed: {e}"))?
        {
            match ev {
                Event::Expose(e) => {
                    let er = Rect::new(e.x as i32, e.y as i32, e.width as i32, e.height as i32);
                    pending_dirty = pending_dirty.union(er);
                }
                Event::MotionNotify(e) => {
                    latest_motion = Some((e.event_x as i32, e.event_y as i32));
                }
                Event::ButtonPress(e) => {
                    latest_motion = None;
                    let (px, py) = (e.event_x as i32, e.event_y as i32);
                    match e.detail {
                        1 => {
                            // Left button: click/double-click/triple-click on text, or marquee box in empty space.
                            let now = Instant::now();
                            let is_rapid = last_click_time.is_some_and(|t| {
                                now.duration_since(t) <= Duration::from_millis(380)
                                    && (px - last_click_pos.0).abs() <= 8
                                    && (py - last_click_pos.1).abs() <= 8
                            });
                            click_streak = if is_rapid {
                                (click_streak % 3) + 1
                            } else {
                                1
                            };
                            last_click_time = Some(now);
                            last_click_pos = (px, py);

                            let force_box = e.state.contains(KeyButMask::SHIFT)
                                || e.state.contains(KeyButMask::MOD1);
                            drag_origin = (px, py);
                            dragging = true;

                            if !force_box
                                && let Some((pos, block_id)) = doc.text_pos_at(px, py, None)
                            {
                                drag_is_box = false;
                                let granularity = match click_streak {
                                    2 => Granularity::Word,
                                    3 => Granularity::Line,
                                    _ => Granularity::Char,
                                };
                                selection = Selection::Stream {
                                    anchor: pos,
                                    focus: pos,
                                    anchor_block: block_id,
                                    granularity,
                                };
                            } else {
                                drag_is_box = true;
                                selection = Selection::Box(Rect::new(px, py, 0, 0));
                            }
                            pending_dirty = pending_dirty.union(prev_sel_bounds);
                        }
                        3 => {
                            // Right button: toggle showing all detected text boxes.
                            show_all_boxes = !show_all_boxes;
                            pending_dirty = full_rect;
                        }
                        _ => {}
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1 && dragging {
                        if let Some((mx, my)) = latest_motion.take() {
                            update_drag(&doc, &mut selection, drag_origin, drag_is_box, mx, my);
                        }
                        let (px, py) = (e.event_x as i32, e.event_y as i32);
                        update_drag(&doc, &mut selection, drag_origin, drag_is_box, px, py);
                        dragging = false;

                        // If user dragged a marquee box before full-screen OCR finished (or over
                        // an area with no detected words), immediately kick off fast 2x region OCR!
                        if let Selection::Box(rect) = selection
                            && rect.w >= 12
                            && rect.h >= 8
                            && (scanning || doc.selected_rects(&selection).is_empty())
                            && !region_scanning
                        {
                            region_scanning = true;
                            spawn_ocr_job(
                                Arc::clone(&engine),
                                Arc::clone(&shared_bgra),
                                width,
                                height,
                                Some(rect),
                                tx.clone(),
                                Arc::clone(&wake_wr),
                            );
                        }
                        pending_dirty = pending_dirty.union(prev_sel_bounds);
                    }
                }
                Event::KeyPress(e) => {
                    let ks = keymap.keysym(e.detail);
                    let ctrl = e.state.contains(KeyButMask::CONTROL);
                    match ks {
                        XK_ESCAPE | XK_Q => {
                            running = false;
                            break;
                        }
                        XK_RETURN | XK_KP_ENTER => {
                            let text = doc.selected_text(&selection);
                            if !text.is_empty() {
                                copied_text = Some(text);
                                running = false;
                                break;
                            }
                        }
                        XK_C if ctrl => {
                            let text = doc.selected_text(&selection);
                            if !text.is_empty() {
                                copied_text = Some(text);
                                running = false;
                                break;
                            }
                        }
                        XK_A if ctrl => {
                            if !doc.is_empty() {
                                selection = Selection::All;
                                pending_dirty = full_rect;
                            }
                        }
                        XK_TAB => {
                            show_all_boxes = !show_all_boxes;
                            pending_dirty = full_rect;
                        }
                        XK_R => {
                            // Force high-accuracy 2x OCR re-scan on the active marquee box.
                            if let Selection::Box(rect) = selection
                                && rect.w >= 8
                                && rect.h >= 8
                                && !region_scanning
                            {
                                region_scanning = true;
                                spawn_ocr_job(
                                    Arc::clone(&engine),
                                    Arc::clone(&shared_bgra),
                                    width,
                                    height,
                                    Some(rect),
                                    tx.clone(),
                                    Arc::clone(&wake_wr),
                                );
                                pending_dirty = pending_dirty.union(prev_hud);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if !running {
            break;
        }

        // Process coalesced pointer motion.
        if let Some((px, py)) = latest_motion {
            if dragging {
                update_drag(&doc, &mut selection, drag_origin, drag_is_box, px, py);
            } else {
                let new_hover = doc.hit_word(px, py);
                if new_hover != hover_word {
                    if let Some(old_hw) = hover_word
                        && let Some(w) = doc.words.get(old_hw)
                    {
                        pending_dirty = pending_dirty.union(w.rect.expand(2));
                    }
                    if let Some(hw) = new_hover
                        && let Some(w) = doc.words.get(hw)
                    {
                        pending_dirty = pending_dirty.union(w.rect.expand(2));
                    }
                    hover_word = new_hover;
                }
            }

            let want_cursor = if dragging && drag_is_box {
                crosshair_cursor
            } else if doc.is_over_text(px, py) || (dragging && !drag_is_box) {
                xterm_cursor
            } else {
                crosshair_cursor
            };
            if want_cursor != current_cursor {
                current_cursor = want_cursor;
                let _ = conn.change_window_attributes(
                    win,
                    &ChangeWindowAttributesAux::new().cursor(want_cursor),
                );
                let _ = conn.change_active_pointer_grab(want_cursor, CURRENT_TIME, ptr_mask);
            }
        }

        // Drain completed OCR jobs from background worker(s).
        let mut ocr_updated = false;
        while let Ok(msg) = rx.try_recv() {
            ocr_updated = true;
            match msg {
                OcrJobResult::FullScreen(res, _dt) => {
                    scanning = false;
                    match res {
                        Ok(words) => {
                            // Preserve any region-specific 2x words if user already scanned a box.
                            if doc.is_empty() {
                                doc = OcrDocument::from_words(words);
                            } else if let Selection::Box(r) = selection {
                                let existing_region_words: Vec<WordBox> = doc
                                    .words
                                    .iter()
                                    .filter(|w| w.rect.intersects(r))
                                    .cloned()
                                    .collect();
                                doc = OcrDocument::from_words(words);
                                doc.replace_region(r, existing_region_words);
                            } else {
                                doc = OcrDocument::from_words(words);
                            }
                            error_msg = None;
                        }
                        Err(e) => {
                            error_msg = Some(e);
                        }
                    }
                }
                OcrJobResult::Region(rect, res, _dt) => {
                    region_scanning = false;
                    match res {
                        Ok(words) => {
                            doc.replace_region(rect, words);
                            error_msg = None;
                        }
                        Err(e) => {
                            error_msg = Some(e);
                        }
                    }
                }
            }
        }
        if ocr_updated {
            pending_dirty = full_rect;
        }

        // Compute dirty bounds from selection and HUD changes.
        let cur_sel_bounds = selection_bounds(&doc, &selection);
        if cur_sel_bounds != prev_sel_bounds || dragging {
            pending_dirty = pending_dirty
                .union(prev_sel_bounds)
                .union(cur_sel_bounds);
            prev_sel_bounds = cur_sel_bounds;
        }

        let cur_status = build_status_text(
            model_label,
            scanning,
            region_scanning,
            error_msg.as_deref(),
            &doc,
            &selection,
            show_all_boxes,
        );
        if cur_status != prev_status {
            let cur_hud = canvas.hud_rect(&cur_status);
            pending_dirty = pending_dirty.union(prev_hud).union(cur_hud);
            prev_hud = cur_hud;
            prev_status = cur_status;
        }

        if !pending_dirty.is_empty() {
            let dirty = pending_dirty.expand(3);
            let actual = canvas.composite_region(
                dirty,
                &RenderParams {
                    doc: &doc,
                    selection: &selection,
                    hover_word,
                    show_all_boxes,
                    status_text: &prev_status,
                },
            );
            blit_rect(&conn, win, gc, root_depth, &canvas, actual, &mut scratch)?;
            conn.flush().map_err(|e| format!("flush failed: {e}"))?;
            pending_dirty = Rect::default();
        }

        // Zero-CPU wait until either X11 socket or OCR wake pipe becomes readable.
        let mut fds = [
            PollFd::new(conn.stream(), PollFlags::IN),
            PollFd::new(&wake_rd, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {
                if fds[1].revents().contains(PollFlags::IN) {
                    drain_wake(&wake_rd);
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(format!("poll failed: {e}")),
        }
    }

    // 6. Cleanly ungrab and destroy overlay window before copying/printing.
    let _ = conn.ungrab_pointer(CURRENT_TIME);
    let _ = conn.ungrab_keyboard(CURRENT_TIME);
    let _ = conn.destroy_window(win);
    let _ = conn.free_gc(gc);
    let _ = conn.free_cursor(crosshair_cursor);
    let _ = conn.free_cursor(xterm_cursor);
    let _ = conn.flush();
    let _ = conn.sync();

    if let Some(text) = copied_text {
        if opts.print_stdout {
            println!("{text}");
        }
        copy_to_clipboard(&text, opts.copy_primary)?;
        if opts.notify {
            send_notification(&text);
        }
    }

    Ok(())
}

fn update_drag(
    doc: &OcrDocument,
    selection: &mut Selection,
    origin: (i32, i32),
    is_box: bool,
    px: i32,
    py: i32,
) {
    if is_box {
        *selection = Selection::Box(Rect::from_points(origin.0, origin.1, px, py));
        return;
    }
    if let Selection::Stream {
        focus,
        anchor_block,
        ..
    } = selection
        && let Some((pos, _)) = doc.text_pos_at(px, py, Some(*anchor_block))
    {
        *focus = pos;
    }
}

fn selection_bounds(doc: &OcrDocument, sel: &Selection) -> Rect {
    let mut b = Rect::default();
    if let Selection::Box(r) = *sel {
        b = b.union(r.expand(3));
    }
    for r in doc.selected_rects(sel) {
        b = b.union(r.expand(2));
    }
    b
}
