//! Native Windows Win32 platform backend.
//!
//! Features:
//! - Borderless topmost popup window (`WS_POPUP`, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`)
//! - Blits the shared pure-Rust `Canvas` directly via `SetDIBitsToDevice` (top-down 32-bit DIB)
//! - Resident Win-key daemon mode (default when stdin is a TTY):
//!   - Installs a `WH_KEYBOARD_LL` hook powered by `core::input::WinKeyDetector`
//!   - Bare `Win` tap cancels the Start Menu (via unassigned `SendInput` mask key) and toggles `dmenu`
//!   - Preserves all `Win+<key>` chords (`Win+E`, `Win+D`, `Win+L`, `Win+Shift+S`, etc.)
//!   - Indexes Start Menu `.lnk` shortcuts + `PATH` executables and launches via `ShellExecuteW`
//! - Full one-shot piped CLI mode (`dir /b | dmenu` or `--once`)
//! - Native Win32 Unicode clipboard (paste & Numbat copy) and `PostMessageW` async wakeup

use std::cell::RefCell;
use std::collections::HashSet;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem::{size_of, zeroed};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GlobalFree, ERROR_ALREADY_EXISTS, HANDLE, HGLOBAL, HWND,
    INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE};
use windows_sys::Win32::System::Console::{
    AttachConsole, FreeConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Threading::{AttachThreadInput, CreateMutexW, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, SetActiveWindow, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
    VK_MENU, VK_NEXT, VK_OEM_4, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowPos,
    SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, HHOOK, HWND_TOPMOST,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    SW_SHOWNORMAL, WA_INACTIVE, WH_KEYBOARD_LL, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_PAINT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::core::config::Config;
use crate::core::input::{Key, KeyEvent, Modifiers, WinKeyAction, WinKeyDetector};
use crate::core::item::Item;
use crate::core::layout::{MonitorRect, TextMeasurer};
use crate::core::menu::{MenuAction, MenuState};
use crate::core::result::{CompResult, Die};
use crate::platform::read_stdin_items;
use crate::render::font::FontEngine;
use crate::render::scene::render_menu;
use crate::render::Canvas;

const CF_UNICODETEXT: u32 = 13;
const WM_APP_TOGGLE: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;
/// Unassigned virtual key used to cancel Explorer's Start Menu when releasing bare Win.
const VK_START_MENU_MASK: u16 = 0xFF;

/// Global state shared exclusively with the `WH_KEYBOARD_LL` callback.
static HOOK_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static WIN_DETECTOR: OnceLock<Mutex<WinKeyDetector>> = OnceLock::new();

fn win_detector() -> &'static Mutex<WinKeyDetector> {
    WIN_DETECTOR.get_or_init(|| Mutex::new(WinKeyDetector::new()))
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn send_start_menu_mask_key() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_START_MENU_MASK,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_START_MENU_MASK,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if code >= 0 && lparam != 0 {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            let msg = wparam as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

            if is_down || is_up {
                let is_injected = (kb.flags & LLKHF_INJECTED) != 0;
                let action = if let Ok(mut det) = win_detector().lock() {
                    det.on_key(kb.vkCode, is_down, is_injected)
                } else {
                    WinKeyAction::PassThrough
                };

                if action == WinKeyAction::TriggerToggle {
                    // Cancel Explorer's Start Menu before Win-up reaches the shell, then wake UI.
                    send_start_menu_mask_key();
                    let raw_hwnd = HOOK_TARGET_HWND.load(Ordering::Acquire);
                    if raw_hwnd != 0 {
                        PostMessageW(raw_hwnd as HWND, WM_APP_TOGGLE, 0, 0);
                    }
                }
            }
        }
    }));
    CallNextHookEx(ptr::null_mut(), code, wparam, lparam)
}

struct KeyboardHook(HHOOK);

impl KeyboardHook {
    fn install() -> CompResult<Self> {
        let hook = unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), hmod, 0)
        };
        if hook.is_null() {
            return Die::stderr(format!(
                "dmenu: failed to install WH_KEYBOARD_LL hook (error {})",
                unsafe { GetLastError() }
            ));
        }
        Ok(Self(hook))
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        HOOK_TARGET_HWND.store(0, Ordering::Release);
        unsafe {
            UnhookWindowsHookEx(self.0);
        }
    }
}

/// Enumerate all monitors and pick either requested index `mon_idx` or the monitor containing
/// the mouse cursor (falling back to primary monitor).
fn detect_monitor(requested_mon: i32) -> MonitorRect {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> i32 {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let list = &mut *(data as *mut Vec<MonitorRect>);
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut info) != 0 {
                let r = info.rcWork;
                list.push(MonitorRect::new(
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                ));
            }
        }));
        1
    }

    if requested_mon >= 0 {
        let mut monitors: Vec<MonitorRect> = Vec::new();
        unsafe {
            EnumDisplayMonitors(
                ptr::null_mut(),
                ptr::null(),
                Some(enum_proc),
                &mut monitors as *mut Vec<MonitorRect> as LPARAM,
            );
        }
        if let Some(&m) = monitors.get(requested_mon as usize) {
            return m;
        }
    }

    unsafe {
        let mut pt: POINT = zeroed();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut info) != 0 {
            let r = info.rcWork;
            return MonitorRect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        }
    }

    MonitorRect::new(0, 0, 1920, 1080)
}

/// Reliably bring our popup window to the foreground and give it keyboard focus.
fn force_foreground_focus(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, ptr::null_mut())
        } else {
            0
        };

        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        BringWindowToTop(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetActiveWindow(hwnd);
        SetFocus(hwnd);
        if attached {
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
}

fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if !handle.is_null() {
            let max_units = GlobalSize(handle as HGLOBAL) / size_of::<u16>();
            let ptr = GlobalLock(handle as HGLOBAL) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < max_units && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text = String::from_utf16_lossy(slice);
                GlobalUnlock(handle as HGLOBAL);
                Some(text)
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        result
    }
}

fn write_clipboard_text(hwnd: HWND, text: &str) -> Result<(), String> {
    let wide = to_wide_null(text);
    let byte_len = wide.len() * size_of::<u16>();

    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return Err(format!("OpenClipboard failed ({})", GetLastError()));
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err("GlobalAlloc failed".to_owned());
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("GlobalLock failed".to_owned());
        }
        ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(hmem);

        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err(format!("SetClipboardData failed ({})", GetLastError()));
        }
        CloseClipboard();
        Ok(())
    }
}

fn launch_target(target: &str) {
    let verb = to_wide_null("open");
    let file = to_wide_null(target);
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Index Windows Start Menu shortcuts (`.lnk`, `.url`) and `PATH` executables for launcher mode.
fn discover_windows_apps(fonts: &mut FontEngine, lrpad: i32, measure_widths: bool) -> Vec<Item> {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    let mut start_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(appdata) = env::var("APPDATA") {
        start_dirs.push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Ok(progdata) = env::var("ProgramData") {
        start_dirs.push(
            PathBuf::from(progdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }

    for dir in start_dirs {
        collect_shortcuts_recursive(&dir, 0, &mut seen_names, &mut entries);
    }

    // Also include executables from PATH (without overriding friendly Start Menu names).
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if !matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "exe" | "bat" | "cmd" | "com"
                ) {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let key = stem.to_ascii_lowercase();
                if seen_names.insert(key) {
                    entries.push((stem.to_owned(), path.to_string_lossy().into_owned()));
                }
            }
        }
    }

    entries.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

    entries
        .into_iter()
        .map(|(display, target)| {
            let width = if measure_widths {
                fonts.measure_text(&display) + lrpad
            } else {
                0
            };
            Item::app(display, target, width)
        })
        .collect()
}

fn collect_shortcuts_recursive(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<(String, String)>,
) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_shortcuts_recursive(&path, depth + 1, seen, out);
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(ext.to_ascii_lowercase().as_str(), "lnk" | "url") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        // Skip noisy uninstaller shortcuts by default.
        let lower = stem.to_ascii_lowercase();
        if lower.starts_with("uninstall") {
            continue;
        }
        if seen.insert(lower) {
            out.push((stem.to_owned(), path.to_string_lossy().into_owned()));
        }
    }
}

struct WinRuntime {
    hwnd: HWND,
    state: MenuState,
    fonts: FontEngine,
    canvas: Canvas,
    daemon_mode: bool,
    app_launcher_mode: bool,
    visible: bool,
    high_surrogate: Option<u16>,
    exit_result: Option<CompResult<()>>,
}

enum DeferredWindowOp {
    None,
    Show {
        hwnd: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    Hide(HWND),
}

fn execute_deferred(op: DeferredWindowOp) {
    match op {
        DeferredWindowOp::None => {}
        DeferredWindowOp::Show { hwnd, x, y, w, h } => {
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    w,
                    h,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            force_foreground_focus(hwnd);
        }
        DeferredWindowOp::Hide(hwnd) => unsafe {
            ShowWindow(hwnd, SW_HIDE);
        },
    }
}

impl WinRuntime {
    fn redraw(&mut self) {
        self.state.update_matches(&mut self.fonts);
        render_menu(&self.state, &mut self.fonts, &mut self.canvas, true);
        unsafe {
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }
    }

    fn show_menu(&mut self) -> DeferredWindowOp {
        if self.daemon_mode && self.app_launcher_mode {
            let measure_widths = self.state.config.lines == 0;
            let apps = discover_windows_apps(&mut self.fonts, self.state.lrpad, measure_widths);
            self.state.reset_session(Some(apps));
        } else if self.daemon_mode {
            self.state.reset_session(None);
        }

        let mon = detect_monitor(self.state.config.mon);
        let font_h = self.fonts.primary_font_height();
        let (x, y, inner_w, inner_h, bw) = self.state.configure_geometry(mon, font_h, false);
        let outer_w = inner_w + (2 * bw) as i32;
        let outer_h = inner_h + (2 * bw) as i32;

        self.state.update_matches(&mut self.fonts);
        render_menu(&self.state, &mut self.fonts, &mut self.canvas, true);

        self.visible = true;
        DeferredWindowOp::Show {
            hwnd: self.hwnd,
            x,
            y,
            w: outer_w.max(1),
            h: outer_h.max(1),
        }
    }

    fn hide_or_exit(&mut self, res: CompResult<()>) -> DeferredWindowOp {
        if self.daemon_mode {
            self.visible = false;
            DeferredWindowOp::Hide(self.hwnd)
        } else {
            self.exit_result = Some(res);
            unsafe {
                PostQuitMessage(0);
            }
            DeferredWindowOp::None
        }
    }

    fn handle_menu_action(&mut self, action: MenuAction) -> DeferredWindowOp {
        match action {
            MenuAction::None => DeferredWindowOp::None,
            MenuAction::Redraw => {
                self.redraw();
                DeferredWindowOp::None
            }
            MenuAction::RequestPaste(_) => {
                if let Some(text) = read_clipboard_text(self.hwnd) {
                    self.state.insert_paste(&text);
                    self.redraw();
                }
                DeferredWindowOp::None
            }
            MenuAction::SubmitText { text, exit } => {
                self.state.record_frecency(&text);
                if self.app_launcher_mode {
                    if !text.trim().is_empty() {
                        launch_target(text.trim());
                    }
                } else {
                    println!("{}", text);
                }
                if exit {
                    self.hide_or_exit(Ok(()))
                } else {
                    DeferredWindowOp::None
                }
            }
            MenuAction::LaunchApp {
                display,
                target,
                exit,
            } => {
                self.state.record_frecency(&display);
                launch_target(&target);
                if exit {
                    self.hide_or_exit(Ok(()))
                } else {
                    DeferredWindowOp::None
                }
            }
            MenuAction::CopyClipboard { text, exit } => {
                if let Err(err) = write_clipboard_text(self.hwnd, &text) {
                    if !self.daemon_mode {
                        return self.hide_or_exit(Die::stderr(format!(
                            "dmenu: failed to copy numbat result: {}",
                            err
                        )));
                    }
                    eprintln!("dmenu: failed to copy numbat result: {}", err);
                }
                if exit {
                    self.hide_or_exit(Ok(()))
                } else {
                    DeferredWindowOp::None
                }
            }
            MenuAction::Cancel => self.hide_or_exit(Die::stderr(String::new())),
        }
    }

    fn on_keydown(&mut self, vk: u16) -> DeferredWindowOp {
        let mods = current_modifiers();
        let key = match vk {
            x if x == VK_ESCAPE => Some(Key::Escape),
            x if x == VK_RETURN => Some(Key::Return),
            x if x == VK_TAB => Some(Key::Tab),
            x if x == VK_HOME => Some(Key::Home),
            x if x == VK_END => Some(Key::End),
            x if x == VK_PRIOR => Some(Key::PageUp),
            x if x == VK_NEXT => Some(Key::PageDown),
            x if x == VK_LEFT => Some(Key::Left),
            x if x == VK_RIGHT => Some(Key::Right),
            x if x == VK_UP => Some(Key::Up),
            x if x == VK_DOWN => Some(Key::Down),
            x if x == VK_BACK => Some(Key::Backspace),
            x if x == VK_DELETE => Some(Key::Delete),
            x if (mods.ctrl || mods.alt) && (b'A' as u16..=b'Z' as u16).contains(&x) => {
                let base = (x as u8) as char;
                let ch = if mods.shift {
                    base
                } else {
                    base.to_ascii_lowercase()
                };
                Some(Key::Char(ch))
            }
            x if (mods.ctrl || mods.alt) && x == VK_OEM_4 => Some(Key::Char('[')),
            _ => None,
        };

        if let Some(k) = key {
            let action = self.state.handle_key(KeyEvent::new(k, mods));
            self.handle_menu_action(action)
        } else {
            DeferredWindowOp::None
        }
    }

    fn on_char(&mut self, code_unit: u16) -> DeferredWindowOp {
        let mods = current_modifiers();
        if mods.ctrl || mods.alt {
            return DeferredWindowOp::None;
        }
        // Handle UTF-16 surrogate pairs for non-BMP Unicode characters.
        if (0xD800..=0xDBFF).contains(&code_unit) {
            self.high_surrogate = Some(code_unit);
            return DeferredWindowOp::None;
        }
        let ch = if (0xDC00..=0xDFFF).contains(&code_unit) {
            let Some(hi) = self.high_surrogate.take() else {
                return DeferredWindowOp::None;
            };
            let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (code_unit as u32 - 0xDC00));
            char::from_u32(cp)
        } else {
            self.high_surrogate = None;
            char::from_u32(code_unit as u32)
        };

        let Some(c) = ch else {
            return DeferredWindowOp::None;
        };
        if c.is_control() {
            return DeferredWindowOp::None;
        }
        let action = self
            .state
            .handle_key(KeyEvent::new(Key::Char(c), Modifiers::default()));
        self.handle_menu_action(action)
    }

    fn paint(&self, hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let w = self.canvas.width();
            let h = self.canvas.height();
            if !hdc.is_null() && w > 0 && h > 0 {
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w as i32,
                        // Negative height specifies a top-down DIB matching Canvas row order.
                        biHeight: -(h as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [zeroed()],
                };
                SetDIBitsToDevice(
                    hdc,
                    0,
                    0,
                    w,
                    h,
                    0,
                    0,
                    0,
                    h,
                    self.canvas.pixels().as_ptr() as *const c_void,
                    &bmi,
                    DIB_RGB_COLORS,
                );
            }
            EndPaint(hwnd, &ps);
        }
    }
}

fn current_modifiers() -> Modifiers {
    unsafe {
        Modifiers {
            ctrl: (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0,
            alt: (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0,
            shift: (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0,
        }
    }
}

thread_local! {
    static RUNTIME: RefCell<Option<WinRuntime>> = const { RefCell::new(None) };
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    catch_unwind(AssertUnwindSafe(|| match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            RUNTIME.with(|slot| {
                if let Ok(guard) = slot.try_borrow() {
                    if let Some(rt) = guard.as_ref() {
                        rt.paint(hwnd);
                    }
                }
            });
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let op = RUNTIME.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        return rt.on_keydown(wparam as u16);
                    }
                }
                DeferredWindowOp::None
            });
            execute_deferred(op);
            0
        }
        WM_CHAR => {
            let op = RUNTIME.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        return rt.on_char(wparam as u16);
                    }
                }
                DeferredWindowOp::None
            });
            execute_deferred(op);
            0
        }
        WM_ACTIVATE => {
            let state = (wparam & 0xFFFF) as u32;
            if state == WA_INACTIVE {
                let op = RUNTIME.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut() {
                        if let Some(rt) = guard.as_mut() {
                            if rt.visible && rt.daemon_mode {
                                rt.visible = false;
                                return DeferredWindowOp::Hide(hwnd);
                            }
                        }
                    }
                    DeferredWindowOp::None
                });
                execute_deferred(op);
            }
            0
        }
        WM_APP_TOGGLE => {
            let op = RUNTIME.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if rt.visible {
                            rt.visible = false;
                            return DeferredWindowOp::Hide(hwnd);
                        }
                        return rt.show_menu();
                    }
                }
                DeferredWindowOp::None
            });
            execute_deferred(op);
            0
        }
        WM_APP_WAKE => {
            RUNTIME.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if rt.state.poll_async_ready() && rt.visible {
                            rt.redraw();
                        }
                    }
                }
            });
            0
        }
        WM_CLOSE => {
            let op = RUNTIME.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        return rt.hide_or_exit(Die::stderr(String::new()));
                    }
                }
                DeferredWindowOp::None
            });
            execute_deferred(op);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }))
    .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
}

/// Attach to the parent terminal console (if any) when stdout isn't already redirected,
/// so CLI invocations (`dmenu --help`, `dmenu --version`, `dir /b | dmenu`) still print output
/// even though the binary uses `windows_subsystem = "windows"`.
pub fn attach_parent_console_if_needed() {
    unsafe {
        let h_out = GetStdHandle(STD_OUTPUT_HANDLE);
        if h_out.is_null() || h_out == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    /// Returns `Ok(Some(guard))` if this process owns the daemon mutex,
    /// or `Ok(None)` if another `dmenu` Win-key daemon instance is already running.
    fn acquire() -> CompResult<Option<Self>> {
        let name = to_wide_null("Local\\DmenuWinDaemon");
        unsafe {
            let handle = CreateMutexW(ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return Die::stderr(format!(
                    "dmenu: CreateMutexW failed (error {})",
                    GetLastError()
                ));
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self(handle)))
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Returns `true` only when stdin is explicitly piped or redirected from a file
/// (e.g. `dir /b | dmenu` or `dmenu < items.txt`). Returns `false` for both interactive
/// consoles AND GUI/Startup/Explorer launches where stdin is detached (`NULL`).
fn stdin_is_piped() -> bool {
    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return false;
        }
        let ft = GetFileType(h);
        ft == FILE_TYPE_PIPE || ft == FILE_TYPE_DISK
    }
}

pub fn run(config: Config) -> CompResult<()> {
    let piped = stdin_is_piped();
    // On Windows, default to resident Win-key daemon mode unless stdin is piped
    // or `--once` was explicitly passed.
    let daemon_mode = config.daemon_mode.unwrap_or(!piped);
    let app_launcher_mode = !piped && !config.nostdin;

    let _single_instance = if daemon_mode {
        // Detach from any parent console so closing the terminal doesn't kill the background daemon.
        unsafe {
            FreeConsole();
        }
        match SingleInstanceGuard::acquire()? {
            Some(guard) => Some(guard),
            None => return Ok(()),
        }
    } else {
        None
    };

    let mut fonts = FontEngine::new(&config.fontstrings)?;
    let font_h = fonts.primary_font_height();
    let mut state = MenuState::new(config, font_h);

    let measure_widths = state.config.lines == 0;
    let initial_items = if state.config.nostdin {
        Vec::new()
    } else if app_launcher_mode {
        discover_windows_apps(&mut fonts, state.lrpad, measure_widths)
    } else {
        read_stdin_items(&mut fonts, state.lrpad, measure_widths)?
    };
    state.set_items(initial_items);

    let mon = detect_monitor(state.config.mon);
    let (x, y, inner_w, inner_h, bw) = state.configure_geometry(mon, font_h, false);
    let outer_w = inner_w + (2 * bw) as i32;
    let outer_h = inner_h + (2 * bw) as i32;

    let class_name = to_wide_null("DmenuPopupWindow");
    let title = to_wide_null("dmenu");

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            x,
            y,
            outer_w.max(1),
            outer_h.max(1),
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Die::stderr(format!(
                "dmenu: CreateWindowExW failed (error {})",
                GetLastError()
            ));
        }
        hwnd
    };

    // Wire thread-safe PostMessageW wake callback for Numbat async currency fetches.
    let hwnd_raw = hwnd as isize;
    state.set_wake_callback(Arc::new(move || unsafe {
        PostMessageW(hwnd_raw as HWND, WM_APP_WAKE, 0, 0);
    }));

    let _hook = if daemon_mode && state.config.grab_winkey {
        HOOK_TARGET_HWND.store(hwnd_raw, Ordering::Release);
        match KeyboardHook::install() {
            Ok(hook) => Some(hook),
            Err(err) => {
                HOOK_TARGET_HWND.store(0, Ordering::Release);
                unsafe {
                    DestroyWindow(hwnd);
                }
                return Err(err);
            }
        }
    } else {
        None
    };

    let canvas = Canvas::new(outer_w.max(1) as u32, outer_h.max(1) as u32);
    RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(WinRuntime {
            hwnd,
            state,
            fonts,
            canvas,
            daemon_mode,
            app_launcher_mode,
            visible: false,
            high_surrogate: None,
            exit_result: None,
        });
    });

    if !daemon_mode {
        let op = RUNTIME.with(|slot| {
            slot.borrow_mut()
                .as_mut()
                .map(WinRuntime::show_menu)
                .unwrap_or(DeferredWindowOp::None)
        });
        execute_deferred(op);
    }

    unsafe {
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        DestroyWindow(hwnd);
    }

    let final_res = RUNTIME.with(|slot| {
        slot.borrow_mut()
            .take()
            .and_then(|rt| rt.exit_result)
            .unwrap_or(Ok(()))
    });
    final_res
}
