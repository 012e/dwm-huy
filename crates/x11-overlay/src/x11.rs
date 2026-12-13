//! Native X11 fullscreen overlay window, screen capture, blitting, Xinerama, and input helpers.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::CURRENT_TIME;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xinerama;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, GrabMode,
    GrabStatus, ImageFormat, ImageOrder, VisualClass, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::geom::Rect;

pub const XC_CROSSHAIR: u16 = 34;
pub const XC_HAND2: u16 = 60;
pub const XC_LEFT_PTR: u16 = 68;
pub const XC_XTERM: u16 = 152;

const XK_KP_1: u32 = 0xffb1;
const XK_KP_9: u32 = 0xffb9;

/// Cached X11 keycode -> keysym lookup table with numpad digit support.
pub struct KeyMap {
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
}

impl KeyMap {
    pub fn load(conn: &RustConnection) -> Result<Self, String> {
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

    pub fn keysym(&self, keycode: u8) -> u32 {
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

/// Owned fullscreen `override_redirect` X11 overlay window with RAII cleanup (`Drop`).
pub struct OverlayWindow<'a> {
    pub conn: &'a RustConnection,
    pub win: u32,
    pub gc: u32,
    pub root_depth: u8,
    pub crosshair_cursor: u32,
    pub ptr_cursor: u32,
    pub hand_cursor: u32,
    pub xterm_cursor: u32,
    current_cursor: u32,
    ptr_mask: EventMask,
    pub keymap: KeyMap,
    blit_scratch: Vec<u8>,
}

impl<'a> OverlayWindow<'a> {
    /// Open a fullscreen `override_redirect` overlay window and grab keyboard + pointer.
    ///
    /// Returns `Err` if either the keyboard or pointer grab fails after retries (cleaning up the
    /// window and cursors before returning so an un-escapable overlay is never left on screen).
    pub fn open(
        conn: &'a RustConnection,
        screen_num: usize,
        initial_cursor_glyph: u16,
        confine_pointer: bool,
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
        let xterm_cursor = create_glyph_cursor(conn, cursor_font, XC_XTERM)?;
        let _ = conn.close_font(cursor_font);

        let initial_cursor = match initial_cursor_glyph {
            XC_HAND2 => hand_cursor,
            XC_LEFT_PTR => ptr_cursor,
            XC_XTERM => xterm_cursor,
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
        let keymap = KeyMap::load(conn)?;

        let overlay = Self {
            conn,
            win,
            gc,
            root_depth,
            crosshair_cursor,
            ptr_cursor,
            hand_cursor,
            xterm_cursor,
            current_cursor: initial_cursor,
            ptr_mask,
            keymap,
            blit_scratch: Vec::new(),
        };

        // Acquire grabs after constructing `overlay` so `Drop` automatically ungrabs & destroys
        // the window if either grab fails.
        let confine_to = if confine_pointer { win } else { x11rb::NONE };
        grab_inputs_with_retry(conn, win, ptr_mask, initial_cursor, confine_to)?;

        Ok(overlay)
    }

    pub fn set_cursor(&mut self, cursor: u32) {
        if self.current_cursor != cursor {
            self.current_cursor = cursor;
            let _ = self.conn.change_window_attributes(
                self.win,
                &ChangeWindowAttributesAux::new().cursor(cursor),
            );
            let _ = self
                .conn
                .change_active_pointer_grab(cursor, CURRENT_TIME, self.ptr_mask);
            let _ = self.conn.flush();
        }
    }

    pub fn blit(
        &mut self,
        bgra: &[u8],
        width: usize,
        height: usize,
        rect: Rect,
    ) -> Result<(), String> {
        blit_rect(
            self.conn,
            self.win,
            self.gc,
            self.root_depth,
            bgra,
            width,
            height,
            rect,
            &mut self.blit_scratch,
        )
    }

    pub fn flush(&self) -> Result<(), String> {
        self.conn.flush().map_err(|e| format!("flush failed: {e}"))
    }

    /// Block for at least one X11 event, then drain all queued events while coalescing
    /// consecutive `MotionNotify` events.
    pub fn drain_events(&self) -> Result<Vec<Event>, String> {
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

    /// Explicitly close the overlay (identical to dropping it).
    pub fn close(self) {}
}

impl Drop for OverlayWindow<'_> {
    fn drop(&mut self) {
        let _ = self.conn.ungrab_pointer(CURRENT_TIME);
        let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.free_gc(self.gc);
        let _ = self.conn.free_cursor(self.crosshair_cursor);
        let _ = self.conn.free_cursor(self.ptr_cursor);
        let _ = self.conn.free_cursor(self.hand_cursor);
        let _ = self.conn.free_cursor(self.xterm_cursor);
        let _ = self.conn.flush();
        let _ = self.conn.sync();
    }
}

fn grab_inputs_with_retry(
    conn: &RustConnection,
    win: u32,
    ptr_mask: EventMask,
    cursor: u32,
    confine_to: u32,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(400);
    let mut kb_status;
    loop {
        let kb = conn
            .grab_keyboard(false, win, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .map_err(|e| format!("grab_keyboard failed: {e}"))?
            .reply()
            .map_err(|e| format!("grab_keyboard reply failed: {e}"))?;
        kb_status = kb.status;
        if kb_status == GrabStatus::SUCCESS {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "failed to grab X11 keyboard after retries (status: {kb_status:?})"
            ));
        }
        thread::sleep(Duration::from_millis(8));
    }

    let deadline = Instant::now() + Duration::from_millis(400);
    let mut ptr_status;
    loop {
        let ptr = conn
            .grab_pointer(
                false,
                win,
                ptr_mask,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                confine_to,
                cursor,
                CURRENT_TIME,
            )
            .map_err(|e| format!("grab_pointer failed: {e}"))?
            .reply()
            .map_err(|e| format!("grab_pointer reply failed: {e}"))?;
        ptr_status = ptr.status;
        if ptr_status == GrabStatus::SUCCESS {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "failed to grab X11 pointer after retries (status: {ptr_status:?})"
            ));
        }
        thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

/// Create a white-on-black cursor from the standard X11 `"cursor"` font.
pub fn create_glyph_cursor(conn: &RustConnection, font: u32, glyph: u16) -> Result<u32, String> {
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

/// Find `(red_mask, green_mask, blue_mask)` for the screen's root visual.
pub fn find_visual_masks(conn: &RustConnection, screen_num: usize) -> (u32, u32, u32) {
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

/// Normalize captured 32bpp X11 `ZPixmap` bytes into canonical `[B, G, R, 0xFF]` layout.
pub fn normalize_captured_bgra(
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

/// Capture the entire root window framebuffer as canonical `[B, G, R, A]` bytes.
pub fn capture_root_bgra(conn: &RustConnection, screen_num: usize) -> Result<Vec<u8>, String> {
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let width = screen.width_in_pixels as usize;
    let height = screen.height_in_pixels as usize;
    let (red_mask, green_mask, blue_mask) = find_visual_masks(conn, screen_num);
    let lsb_first = conn.setup().image_byte_order == ImageOrder::LSB_FIRST;
    let img = conn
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
    normalize_captured_bgra(
        img.data, width, height, red_mask, green_mask, blue_mask, lsb_first,
    )
}

/// Blit `rect` from a canonical BGRA buffer to `win`, reusing `scratch` to avoid allocations.
#[allow(clippy::too_many_arguments)]
pub fn blit_rect(
    conn: &RustConnection,
    win: u32,
    gc: u32,
    depth: u8,
    bgra: &[u8],
    width: usize,
    height: usize,
    rect: Rect,
    scratch: &mut Vec<u8>,
) -> Result<(), String> {
    let r = rect.clamp(width as i32, height as i32);
    if r.is_empty() {
        return Ok(());
    }
    let dw = r.w as usize;
    let dh = r.h as usize;
    let row_bytes = dw * 4;
    let max_req = conn
        .maximum_request_bytes()
        .saturating_sub(64)
        .max(row_bytes);
    let rows_per_chunk = (max_req / row_bytes).max(1).min(dh);

    let full_width = r.x == 0 && dw == width;
    let mut row_off = 0usize;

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

/// Convenience wrapper around [`blit_rect`] when no reusable scratch buffer is held by the caller.
#[allow(clippy::too_many_arguments)]
pub fn blit_buffer(
    conn: &RustConnection,
    win: u32,
    gc: u32,
    depth: u8,
    bgra: &[u8],
    width: usize,
    height: usize,
    rect: Rect,
) -> Result<(), String> {
    let mut scratch = Vec::new();
    blit_rect(
        conn,
        win,
        gc,
        depth,
        bgra,
        width,
        height,
        rect,
        &mut scratch,
    )
}

/// Return the rectangle of the active Xinerama monitor containing the pointer, or the full
/// root screen rectangle if Xinerama is inactive or unavailable.
pub fn active_monitor_rect(conn: &RustConnection, screen_num: usize) -> Rect {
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
            let r = Rect::new(
                s.x_org as i32,
                s.y_org as i32,
                s.width as i32,
                s.height as i32,
            );
            if r.contains(px, py) {
                return r;
            }
        }
    }
    let s = &reply.screen_info[0];
    Rect::new(
        s.x_org as i32,
        s.y_org as i32,
        s.width as i32,
        s.height as i32,
    )
}

/// Spawn a detached `notify-send` desktop notification (best-effort, ignores missing binary).
pub fn send_notification(summary: &str, body: &str, timeout_ms: u32) {
    let timeout = timeout_ms.to_string();
    let _ = Command::new("notify-send")
        .args(["-t", &timeout, summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_captured_bgra_handles_fast_and_swizzled_paths() {
        let fast = normalize_captured_bgra(
            vec![10, 20, 30, 255],
            1,
            1,
            0x00ff_0000,
            0x0000_ff00,
            0x0000_00ff,
            true,
        )
        .unwrap();
        assert_eq!(fast, vec![10, 20, 30, 255]);

        // Big-endian RGBA -> canonical BGRA
        let be = normalize_captured_bgra(
            vec![0xAA, 0xBB, 0xCC, 0x00],
            1,
            1,
            0xff00_0000,
            0x00ff_0000,
            0x0000_ff00,
            false,
        )
        .unwrap();
        assert_eq!(be, vec![0xCC, 0xBB, 0xAA, 0xFF]);

        // Wrong size rejected
        assert!(
            normalize_captured_bgra(
                vec![0; 3],
                1,
                1,
                0x00ff_0000,
                0x0000_ff00,
                0x0000_00ff,
                true
            )
            .is_err()
        );
    }
}
