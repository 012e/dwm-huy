//! Native X11 fullscreen overlay combining:
//! - top-center minimal 3-option picker pill (`Screenshot` | `OCR` | `QR Scan`)
//! - built-in region selection + arrow pointer annotation editor (copy PNG / save PNG)
//! - instant full-screen QR scanning with in-place multi-QR selection overlay

mod editor;
mod picker;
mod qr_overlay;

use std::env;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use x11_overlay::clipboard;
use x11_overlay::geom::Rect;
use x11_overlay::theme::{Theme, default_dwm_font};
use x11_overlay::x11::{
    OverlayWindow, XC_CROSSHAIR, active_monitor_rect, capture_root_bgra, send_notification,
};
use x11rb::connection::Connection;

use crate::annotate::{resolve_save_dir, save_unique_screenshot, write_png_file};
use crate::render::{OverlayCanvas, PickerAction, truncate_single_line};

use self::editor::{copy_full_screen, run_screenshot_flow};
use self::picker::{PickerOutcome, run_picker_loop};
use self::qr_overlay::handle_qr_scan;

pub(super) const DRAG_THRESHOLD_PX: i32 = 6;

pub(super) const XK_BACKSPACE: u32 = 0xff08;
pub(super) const XK_ESCAPE: u32 = 0xff1b;
pub(super) const XK_RETURN: u32 = 0xff0d;
pub(super) const XK_KP_ENTER: u32 = 0xff8d;
pub(super) const XK_SPACE: u32 = 0x0020;
pub(super) const XK_TAB: u32 = 0xff09;
pub(super) const XK_ISO_LEFT_TAB: u32 = 0xfe20;
pub(super) const XK_LEFT: u32 = 0xff51;
pub(super) const XK_UP: u32 = 0xff52;
pub(super) const XK_RIGHT: u32 = 0xff53;
pub(super) const XK_DOWN: u32 = 0xff54;
pub(super) const XK_PLUS: u32 = 0x002b;
pub(super) const XK_MINUS: u32 = 0x002d;
pub(super) const XK_EQUAL: u32 = 0x003d;
pub(super) const XK_BRACKETLEFT: u32 = 0x005b;
pub(super) const XK_BRACKETRIGHT: u32 = 0x005d;
pub(super) const XK_KP_ADD: u32 = 0xffab;
pub(super) const XK_KP_SUBTRACT: u32 = 0xffad;
pub(super) const XK_1: u32 = 0x0031;
pub(super) const XK_2: u32 = 0x0032;
pub(super) const XK_3: u32 = 0x0033;
pub(super) const XK_5: u32 = 0x0035;
pub(super) const XK_9: u32 = 0x0039;
pub(super) const XK_KP_1: u32 = 0xffb1;
pub(super) const XK_KP_2: u32 = 0xffb2;
pub(super) const XK_KP_3: u32 = 0xffb3;
pub(super) const XK_KP_5: u32 = 0xffb5;
pub(super) const XK_KP_9: u32 = 0xffb9;
pub(super) const XK_C: u32 = 0x0063;
pub(super) const XK_C_UPPER: u32 = 0x0043;
pub(super) const XK_F: u32 = 0x0066;
pub(super) const XK_F_UPPER: u32 = 0x0046;
pub(super) const XK_H: u32 = 0x0068;
pub(super) const XK_H_UPPER: u32 = 0x0048;
pub(super) const XK_J: u32 = 0x006a;
pub(super) const XK_J_UPPER: u32 = 0x004a;
pub(super) const XK_K: u32 = 0x006b;
pub(super) const XK_K_UPPER: u32 = 0x004b;
pub(super) const XK_L: u32 = 0x006c;
pub(super) const XK_L_UPPER: u32 = 0x004c;
pub(super) const XK_O: u32 = 0x006f;
pub(super) const XK_O_UPPER: u32 = 0x004f;
pub(super) const XK_Q: u32 = 0x0071;
pub(super) const XK_Q_UPPER: u32 = 0x0051;
pub(super) const XK_R: u32 = 0x0072;
pub(super) const XK_R_UPPER: u32 = 0x0052;
pub(super) const XK_S: u32 = 0x0073;
pub(super) const XK_S_UPPER: u32 = 0x0053;
pub(super) const XK_U: u32 = 0x0075;
pub(super) const XK_U_UPPER: u32 = 0x0055;
pub(super) const XK_Y: u32 = 0x0079;
pub(super) const XK_Y_UPPER: u32 = 0x0059;
pub(super) const XK_Z: u32 = 0x007a;
pub(super) const XK_Z_UPPER: u32 = 0x005a;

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

/// Shared drag-to-select-rectangle state used by both the picker and standalone region selection.
#[derive(Default)]
pub(super) struct DragBoxState {
    origin: Option<(i32, i32)>,
    pub dragging: bool,
    pub rect: Rect,
    prev_rect: Rect,
    prev_badge: Rect,
}

impl DragBoxState {
    pub fn start(&mut self, x: i32, y: i32) {
        self.origin = Some((x, y));
        self.dragging = false;
        self.rect = Rect::default();
    }

    pub fn is_armed(&self) -> bool {
        self.origin.is_some()
    }

    pub fn reset(&mut self) {
        self.origin = None;
        self.dragging = false;
        self.rect = Rect::default();
        self.prev_rect = Rect::default();
        self.prev_badge = Rect::default();
    }

    /// Update pointer motion during an armed drag. Returns `(entered_drag_mode, dirty_rect)`.
    pub fn update_motion(&mut self, px: i32, py: i32, canvas: &mut OverlayCanvas) -> (bool, Rect) {
        let Some((ox, oy)) = self.origin else {
            return (false, Rect::default());
        };
        if !self.dragging {
            if (px - ox).abs().max((py - oy).abs()) >= DRAG_THRESHOLD_PX {
                self.dragging = true;
                self.rect = Rect::from_points(ox, oy, px, py);
                return (true, Rect::default());
            }
            return (false, Rect::default());
        }
        self.rect = Rect::from_points(ox, oy, px, py);
        let cur_badge = canvas.drag_badge_rect(self.rect);
        let dirty = self
            .prev_rect
            .union(self.rect)
            .expand(4)
            .union(self.prev_badge)
            .union(cur_badge);
        (false, dirty)
    }

    /// Complete a left-button release. Returns `Some(final_rect)` when a valid box was dragged,
    /// or `None` for a tiny click without dragging.
    pub fn finish(&mut self, px: i32, py: i32, max_w: i32, max_h: i32) -> Option<Rect> {
        let (ox, oy) = self.origin.take()?;
        let was_dragging = self.dragging;
        self.dragging = false;
        self.rect = Rect::default();
        let final_rect = Rect::from_points(ox, oy, px, py).clamp(max_w, max_h);
        if was_dragging && final_rect.w >= DRAG_THRESHOLD_PX && final_rect.h >= DRAG_THRESHOLD_PX {
            Some(final_rect)
        } else {
            None
        }
    }

    /// Composite and blit either the initial full-screen transition into drag mode or a dirty rect.
    pub fn composite_and_blit(
        &mut self,
        overlay: &mut OverlayWindow<'_>,
        canvas: &mut OverlayCanvas,
        full: Rect,
        full_transition: bool,
        dirty: Rect,
    ) -> Result<(), String> {
        let target = if full_transition {
            canvas.composite_drag_region(full, self.rect);
            full
        } else {
            canvas.composite_drag_region(dirty, self.rect)
        };
        self.prev_rect = self.rect;
        self.prev_badge = canvas.drag_badge_rect(self.rect);
        overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, target)?;
        overlay.flush()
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
        return handle_qr_scan(
            &conn,
            screen_num,
            Some(base_bgra),
            width,
            height,
            mon,
            &opts,
            None,
        );
    }

    let mut canvas = OverlayCanvas::new(
        width,
        height,
        base_bgra,
        mon,
        &opts.font,
        Theme::from_dwm_config(),
    );
    let mut overlay = OverlayWindow::open(&conn, screen_num, XC_CROSSHAIR, false)?;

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
        PickerOutcome::CopyFullScreen => copy_full_screen(overlay, &canvas, mon, &opts),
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
        PickerOutcome::Action(PickerAction::QrScan) => handle_qr_scan(
            &conn,
            screen_num,
            None,
            width,
            height,
            mon,
            &opts,
            Some((overlay, canvas)),
        ),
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

pub(super) fn finish_screenshot_copy(
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    region: Rect,
    arrow_count: usize,
    opts: &AppOptions,
) -> Result<(), String> {
    clipboard::copy_image_rgba(width, height, rgba)?;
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
        send_notification("Screenshot copied", &detail, 2500);
    }
    Ok(())
}

pub(super) fn finish_screenshot_save(
    png_bytes: &[u8],
    region: Rect,
    arrow_count: usize,
    opts: &AppOptions,
) -> Result<(), String> {
    let path = match &opts.output_path {
        Some(p) => {
            write_png_file(p, png_bytes)?;
            p.clone()
        }
        None => {
            let dir = resolve_save_dir(opts.save_dir.as_deref());
            save_unique_screenshot(&dir, png_bytes)?
        }
    };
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
        send_notification("Screenshot saved", &body, 2500);
    }
    Ok(())
}

pub(super) fn finish_qr_copy(text: &str, opts: &AppOptions) -> Result<(), String> {
    if opts.print_stdout {
        println!("{text}");
    }
    clipboard::copy_text(text, opts.copy_primary)?;
    if opts.notify {
        let preview = truncate_single_line(text, 120);
        let summary = format!("QR copied ({} chars)", text.chars().count());
        send_notification(&summary, &preview, 2500);
    }
    Ok(())
}
