//! Fullscreen `override_redirect` X11 overlay with zero-spin `poll(2)` loop,
//! live cursor switching, dirty-rect blitting, and native `arboard` clipboard integration.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::{read, write};
use rustix::pipe::{PipeFlags, pipe_with};
use x11_overlay::clipboard::copy_text;
use x11_overlay::font::OverlayFont;
use x11_overlay::geom::Rect;
use x11_overlay::theme::{Theme, default_dwm_font};
use x11_overlay::x11::{
    OverlayWindow, XC_CROSSHAIR, active_monitor_rect, capture_root_bgra, send_notification,
};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::KeyButMask;
use x11rb::rust_connection::RustConnection;

use crate::layout::{Granularity, OcrDocument, Selection};
use crate::ocr::{OcrConfig, OcrEngine, WordBox};
use crate::render::{OverlayCanvas, RenderParams};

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
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let base_bgra = capture_root_bgra(&conn, screen_num)?;
    let cap_ms = t_cap.elapsed().as_millis();

    let t_ocr = Instant::now();
    let engine = OcrEngine::new(opts.ocr);
    let words = engine.run(
        &base_bgra,
        width,
        height,
        Rect::new(0, 0, width as i32, height as i32),
    )?;
    let ocr_ms = t_ocr.elapsed().as_millis();
    Ok((cap_ms, ocr_ms, words))
}

struct OverlayState {
    width: usize,
    height: usize,
    full_rect: Rect,
    model_label: &'static str,
    engine: Arc<OcrEngine>,
    shared_bgra: Arc<Vec<u8>>,
    tx: Sender<OcrJobResult>,
    rx: Receiver<OcrJobResult>,
    wake_wr: Arc<OwnedFd>,
    canvas: OverlayCanvas,
    doc: OcrDocument,
    selection: Selection,
    hover_word: Option<usize>,
    show_all_boxes: bool,
    scanning: bool,
    region_scanning: bool,
    error_msg: Option<String>,
    dragging: bool,
    drag_origin: (i32, i32),
    drag_is_box: bool,
    last_click_time: Option<Instant>,
    last_click_pos: (i32, i32),
    click_streak: u8,
    pending_dirty: Rect,
    prev_sel_bounds: Rect,
    prev_status: String,
    prev_hud: Rect,
    copied_text: Option<String>,
    running: bool,
}

impl OverlayState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        width: usize,
        height: usize,
        shared_bgra: Arc<Vec<u8>>,
        canvas: OverlayCanvas,
        model_label: &'static str,
        engine: Arc<OcrEngine>,
        tx: Sender<OcrJobResult>,
        rx: Receiver<OcrJobResult>,
        wake_wr: Arc<OwnedFd>,
    ) -> Self {
        let full_rect = Rect::new(0, 0, width as i32, height as i32);
        let doc = OcrDocument::default();
        let selection = Selection::None;
        let prev_status =
            build_status_text(model_label, true, false, None, &doc, &selection, false);
        let mut canvas = canvas;
        let prev_hud = canvas.hud_rect(&prev_status);

        Self {
            width,
            height,
            full_rect,
            model_label,
            engine,
            shared_bgra,
            tx,
            rx,
            wake_wr,
            canvas,
            doc,
            selection,
            hover_word: None,
            show_all_boxes: false,
            scanning: true,
            region_scanning: false,
            error_msg: None,
            dragging: false,
            drag_origin: (0, 0),
            drag_is_box: false,
            last_click_time: None,
            last_click_pos: (0, 0),
            click_streak: 0,
            pending_dirty: Rect::default(),
            prev_sel_bounds: Rect::default(),
            prev_status,
            prev_hud,
            copied_text: None,
            running: true,
        }
    }

    fn spawn_region_ocr(&mut self, rect: Rect) {
        self.region_scanning = true;
        spawn_ocr_job(
            Arc::clone(&self.engine),
            Arc::clone(&self.shared_bgra),
            self.width,
            self.height,
            Some(rect),
            self.tx.clone(),
            Arc::clone(&self.wake_wr),
        );
    }

    fn invalidate_doc_indices(&mut self) {
        self.hover_word = None;
        if matches!(self.selection, Selection::Stream { .. }) {
            self.selection = Selection::None;
            if !self.drag_is_box {
                self.dragging = false;
            }
        }
    }

    fn handle_button_press(&mut self, detail: u8, state: KeyButMask, px: i32, py: i32) {
        match detail {
            1 => {
                // Left button: click/double-click/triple-click on text, or marquee box in empty space.
                let now = Instant::now();
                let is_rapid = self.last_click_time.is_some_and(|t| {
                    now.duration_since(t) <= Duration::from_millis(380)
                        && (px - self.last_click_pos.0).abs() <= 8
                        && (py - self.last_click_pos.1).abs() <= 8
                });
                self.click_streak = if is_rapid {
                    (self.click_streak % 3) + 1
                } else {
                    1
                };
                self.last_click_time = Some(now);
                self.last_click_pos = (px, py);

                let force_box =
                    state.contains(KeyButMask::SHIFT) || state.contains(KeyButMask::MOD1);
                self.drag_origin = (px, py);
                self.dragging = true;

                if !force_box && let Some((pos, block_id)) = self.doc.text_pos_at(px, py, None) {
                    self.drag_is_box = false;
                    let granularity = match self.click_streak {
                        2 => Granularity::Word,
                        3 => Granularity::Line,
                        _ => Granularity::Char,
                    };
                    self.selection = Selection::Stream {
                        anchor: pos,
                        focus: pos,
                        anchor_block: block_id,
                        granularity,
                    };
                } else {
                    self.drag_is_box = true;
                    self.selection = Selection::Box(Rect::new(px, py, 0, 0));
                }
                self.pending_dirty = self.pending_dirty.union(self.prev_sel_bounds);
            }
            3 => {
                // Right button: toggle showing all detected text boxes.
                self.show_all_boxes = !self.show_all_boxes;
                self.pending_dirty = self.full_rect;
            }
            _ => {}
        }
    }

    fn handle_button_release(
        &mut self,
        detail: u8,
        px: i32,
        py: i32,
        latest_motion: &mut Option<(i32, i32)>,
    ) {
        if detail != 1 || !self.dragging {
            return;
        }
        if let Some((mx, my)) = latest_motion.take() {
            update_drag(
                &self.doc,
                &mut self.selection,
                self.drag_origin,
                self.drag_is_box,
                mx,
                my,
            );
        }
        update_drag(
            &self.doc,
            &mut self.selection,
            self.drag_origin,
            self.drag_is_box,
            px,
            py,
        );
        self.dragging = false;

        // If user dragged a marquee box before full-screen OCR finished (or over
        // an area with no detected words), immediately kick off fast 2x region OCR!
        if let Selection::Box(rect) = self.selection
            && rect.w >= 12
            && rect.h >= 8
            && (self.scanning || self.doc.selected_rects(&self.selection).is_empty())
            && !self.region_scanning
        {
            self.spawn_region_ocr(rect);
        }
        self.pending_dirty = self.pending_dirty.union(self.prev_sel_bounds);
    }

    fn handle_key_press(&mut self, ks: u32, ctrl: bool) {
        match ks {
            XK_ESCAPE | XK_Q => {
                self.running = false;
            }
            XK_RETURN | XK_KP_ENTER => {
                let text = self.doc.selected_text(&self.selection);
                if !text.is_empty() {
                    self.copied_text = Some(text);
                    self.running = false;
                }
            }
            XK_C if ctrl => {
                let text = self.doc.selected_text(&self.selection);
                if !text.is_empty() {
                    self.copied_text = Some(text);
                    self.running = false;
                }
            }
            XK_A if ctrl => {
                if !self.doc.is_empty() {
                    self.selection = Selection::All;
                    self.pending_dirty = self.full_rect;
                }
            }
            XK_TAB => {
                self.show_all_boxes = !self.show_all_boxes;
                self.pending_dirty = self.full_rect;
            }
            XK_R => {
                // Force high-accuracy 2x OCR re-scan on the active marquee box.
                if let Selection::Box(rect) = self.selection
                    && rect.w >= 8
                    && rect.h >= 8
                    && !self.region_scanning
                {
                    self.spawn_region_ocr(rect);
                    self.pending_dirty = self.pending_dirty.union(self.prev_hud);
                }
            }
            _ => {}
        }
    }

    fn handle_motion(&mut self, overlay: &mut OverlayWindow<'_>, px: i32, py: i32) {
        if self.dragging {
            update_drag(
                &self.doc,
                &mut self.selection,
                self.drag_origin,
                self.drag_is_box,
                px,
                py,
            );
        } else {
            let new_hover = self.doc.hit_word(px, py);
            if new_hover != self.hover_word {
                if let Some(old_hw) = self.hover_word
                    && let Some(w) = self.doc.words.get(old_hw)
                {
                    self.pending_dirty = self.pending_dirty.union(w.rect.expand(2));
                }
                if let Some(hw) = new_hover
                    && let Some(w) = self.doc.words.get(hw)
                {
                    self.pending_dirty = self.pending_dirty.union(w.rect.expand(2));
                }
                self.hover_word = new_hover;
            }
        }

        let want_cursor = if self.dragging && self.drag_is_box {
            overlay.crosshair_cursor
        } else if self.doc.is_over_text(px, py) || (self.dragging && !self.drag_is_box) {
            overlay.xterm_cursor
        } else {
            overlay.crosshair_cursor
        };
        overlay.set_cursor(want_cursor);
    }

    fn drain_ocr_results(&mut self) {
        let mut ocr_updated = false;
        while let Ok(msg) = self.rx.try_recv() {
            ocr_updated = true;
            match msg {
                OcrJobResult::FullScreen(res, _dt) => {
                    self.scanning = false;
                    match res {
                        Ok(words) => {
                            // Preserve any region-specific 2x words if user already scanned a box.
                            if self.doc.is_empty() {
                                self.doc = OcrDocument::from_words(words);
                            } else if let Selection::Box(r) = self.selection {
                                let existing_region_words: Vec<WordBox> = self
                                    .doc
                                    .words
                                    .iter()
                                    .filter(|w| w.rect.intersects(r))
                                    .cloned()
                                    .collect();
                                self.doc = OcrDocument::from_words(words);
                                self.doc.replace_region(r, existing_region_words);
                            } else {
                                self.doc = OcrDocument::from_words(words);
                            }
                            self.invalidate_doc_indices();
                            self.error_msg = None;
                        }
                        Err(e) => {
                            self.error_msg = Some(e);
                        }
                    }
                }
                OcrJobResult::Region(rect, res, _dt) => {
                    self.region_scanning = false;
                    match res {
                        Ok(words) => {
                            self.doc.replace_region(rect, words);
                            self.invalidate_doc_indices();
                            self.error_msg = None;
                        }
                        Err(e) => {
                            self.error_msg = Some(e);
                        }
                    }
                }
            }
        }
        if ocr_updated {
            self.pending_dirty = self.full_rect;
        }
    }

    fn redraw_if_dirty(&mut self, overlay: &mut OverlayWindow<'_>) -> Result<(), String> {
        let cur_sel_bounds = selection_bounds(&self.doc, &self.selection);
        if cur_sel_bounds != self.prev_sel_bounds || self.dragging {
            self.pending_dirty = self
                .pending_dirty
                .union(self.prev_sel_bounds)
                .union(cur_sel_bounds);
            self.prev_sel_bounds = cur_sel_bounds;
        }

        let cur_status = build_status_text(
            self.model_label,
            self.scanning,
            self.region_scanning,
            self.error_msg.as_deref(),
            &self.doc,
            &self.selection,
            self.show_all_boxes,
        );
        if cur_status != self.prev_status {
            let cur_hud = self.canvas.hud_rect(&cur_status);
            self.pending_dirty = self.pending_dirty.union(self.prev_hud).union(cur_hud);
            self.prev_hud = cur_hud;
            self.prev_status = cur_status;
        }

        if !self.pending_dirty.is_empty() {
            let dirty = self.pending_dirty.expand(3);
            let actual = self.canvas.composite_region(
                dirty,
                &RenderParams {
                    doc: &self.doc,
                    selection: &self.selection,
                    hover_word: self.hover_word,
                    show_all_boxes: self.show_all_boxes,
                    status_text: &self.prev_status,
                },
            );
            overlay.blit(
                &self.canvas.out_bgra,
                self.canvas.width,
                self.canvas.height,
                actual,
            )?;
            overlay.flush()?;
            self.pending_dirty = Rect::default();
        }
        Ok(())
    }
}

/// Launch the fullscreen Live-Text OCR overlay on the active X11 display.
pub fn run_overlay(opts: AppOptions) -> Result<(), String> {
    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|e| format!("cannot open X11 display: {e}"))?;

    let screen = &conn.setup().roots[screen_num];
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let mon = active_monitor_rect(&conn, screen_num);

    // 1. Capture the entire screen once and share via `Arc<Vec<u8>>` (no 8-33MB clone).
    let shared_bgra = Arc::new(capture_root_bgra(&conn, screen_num)?);
    let hud_font = OverlayFont::load(&opts.font);
    let canvas = OverlayCanvas::new(
        width,
        height,
        Arc::clone(&shared_bgra),
        mon,
        hud_font,
        Theme::from_dwm_config(),
    );

    // 2. Open borderless fullscreen override_redirect overlay with strict grab + RAII Drop.
    let mut overlay = OverlayWindow::open(&conn, screen_num, XC_CROSSHAIR, true)?;

    // 3. Kick off full-screen OCR on a background thread with a wake pipe.
    let (wake_rd, wake_wr) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC)
        .map_err(|e| format!("pipe failed: {e}"))?;
    let wake_wr = Arc::new(wake_wr);
    let (tx, rx) = mpsc::channel();

    let model_label = opts.ocr.model.label();
    let engine = Arc::new(OcrEngine::new(opts.ocr.clone()));

    let mut state = OverlayState::new(
        width,
        height,
        Arc::clone(&shared_bgra),
        canvas,
        model_label,
        Arc::clone(&engine),
        tx.clone(),
        rx,
        Arc::clone(&wake_wr),
    );

    // Paint the frozen screen + "Scanning..." pill immediately before OCR finishes.
    state.canvas.composite_region(
        state.full_rect,
        &RenderParams {
            doc: &state.doc,
            selection: &state.selection,
            hover_word: state.hover_word,
            show_all_boxes: state.show_all_boxes,
            status_text: &state.prev_status,
        },
    );
    overlay.blit(
        &state.canvas.out_bgra,
        state.canvas.width,
        state.canvas.height,
        state.full_rect,
    )?;
    overlay.flush()?;

    spawn_ocr_job(engine, shared_bgra, width, height, None, tx, wake_wr);

    // 4. Interactive event loop.
    while state.running {
        let mut latest_motion: Option<(i32, i32)> = None;
        while let Some(ev) = overlay
            .conn
            .poll_for_event()
            .map_err(|e| format!("poll_for_event failed: {e}"))?
        {
            match ev {
                Event::Expose(e) => {
                    let er = Rect::new(e.x as i32, e.y as i32, e.width as i32, e.height as i32);
                    state.pending_dirty = state.pending_dirty.union(er);
                }
                Event::MotionNotify(e) => {
                    latest_motion = Some((e.event_x as i32, e.event_y as i32));
                }
                Event::ButtonPress(e) => {
                    latest_motion = None;
                    state.handle_button_press(
                        e.detail,
                        e.state,
                        e.event_x as i32,
                        e.event_y as i32,
                    );
                }
                Event::ButtonRelease(e) => {
                    state.handle_button_release(
                        e.detail,
                        e.event_x as i32,
                        e.event_y as i32,
                        &mut latest_motion,
                    );
                }
                Event::KeyPress(e) => {
                    let ks = overlay.keymap.keysym(e.detail);
                    let ctrl = e.state.contains(KeyButMask::CONTROL);
                    state.handle_key_press(ks, ctrl);
                    if !state.running {
                        break;
                    }
                }
                _ => {}
            }
        }

        if !state.running {
            break;
        }

        if let Some((px, py)) = latest_motion {
            state.handle_motion(&mut overlay, px, py);
        }

        state.drain_ocr_results();
        state.redraw_if_dirty(&mut overlay)?;

        // Zero-CPU wait until either X11 socket or OCR wake pipe becomes readable.
        let mut fds = [
            PollFd::new(overlay.conn.stream(), PollFlags::IN),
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

    // 5. Cleanly ungrab and destroy overlay window before copying/printing.
    overlay.close();

    if let Some(text) = state.copied_text {
        if opts.print_stdout {
            println!("{text}");
        }
        copy_text(&text, opts.copy_primary)?;
        if opts.notify {
            let preview: String = text.chars().take(120).collect();
            let summary = format!("OCR copied ({} chars)", text.chars().count());
            send_notification(&summary, &preview, 2000);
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
