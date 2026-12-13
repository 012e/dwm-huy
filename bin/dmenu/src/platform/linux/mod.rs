//! Native Linux/Unix X11 platform backend.
//!
//! Preserves full classic `dmenu` + `dwm` compatibility:
//! - `override_redirect` popup window + `XGrabKeyboard`
//! - Xinerama multi-monitor detection (focused window -> pointer -> `-m` override)
//! - `-w <window>` XEmbed reparenting and `-f` fast keyboard grab
//! - XIM (`XOpenIM`/`XmbLookupString`) Unicode input
//! - `PRIMARY` / `CLIPBOARD` paste via `XConvertSelection` and persistent copy via
//!   `xclip` / `xsel` / `wl-copy`
//! - Non-blocking `poll(2)` wakeup for async Numbat exchange-rate fetches & Fish completions
//! - Blits the pure-Rust `Canvas` directly via `XPutImage` (zero Xft / fontconfig C linking)

#![allow(non_upper_case_globals)]

mod clipboard;
mod launcher;
mod tmux;
mod x11;

use std::ffi::c_void;
use std::io::IsTerminal;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;

use ::x11::xlib::*;
use libc::c_int;

use crate::core::config::{Config, Schemes::*};
use crate::core::menu::{MenuAction, MenuState};
use crate::core::result::{CompResult, Die};
use crate::platform::linux::clipboard::copy_to_clipboard;
use crate::platform::linux::launcher::{discover_path_items, spawn_run_command};
use crate::platform::linux::x11::{WindowSpec, X11Context};
use crate::platform::read_stdin_items;
use crate::render::font::FontEngine;
use crate::render::scene::render_menu;
use crate::render::Canvas;

struct WakePipe {
    read_fd: OwnedFd,
    write_fd: Arc<OwnedFd>,
}

impl WakePipe {
    fn new() -> Option<Self> {
        let mut fds = [0 as c_int; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        for &fd in &fds {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                let fd_flags = libc::fcntl(fd, libc::F_GETFD);
                if fd_flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
                }
            }
        }
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = Arc::new(unsafe { OwnedFd::from_raw_fd(fds[1]) });
        Some(Self { read_fd, write_fd })
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        let fd = self.read_fd.as_raw_fd();
        unsafe { while libc::read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) > 0 {} }
    }
}

fn draw_and_present(
    state: &mut MenuState,
    fonts: &mut FontEngine,
    canvas: &mut Canvas,
    x11: &X11Context,
) {
    state.update_matches(fonts);
    render_menu(state, fonts, canvas, false);
    x11.present(canvas);
}

pub fn run(config: Config) -> CompResult<()> {
    let mut x11 = X11Context::open()?;
    let parentwin = if config.embed != 0 {
        config.embed
    } else {
        x11.root
    };

    let mut fonts = FontEngine::new(&config.fontstrings)?;
    let font_h = fonts.primary_font_height();
    let mut state = MenuState::new(config, font_h);

    let wake_pipe = WakePipe::new();
    if let Some(ref pipe) = wake_pipe {
        let wfd = Arc::clone(&pipe.write_fd);
        state.set_wake_callback(Arc::new(move || {
            let byte: u8 = 1;
            unsafe {
                let _ = libc::write(wfd.as_raw_fd(), &byte as *const u8 as *const c_void, 1);
            }
        }));
    }

    let run_mode = state.config.run_mode;
    let tmux_session = state.config.tmux_session.clone();
    let measure_widths = state.config.lines == 0;
    let keyboard_grabbed;
    let items = if run_mode {
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        discover_path_items(&mut fonts, state.lrpad, measure_widths)
    } else if state.config.nostdin {
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        Vec::new()
    } else if state.config.fast && !std::io::stdin().is_terminal() {
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        read_stdin_items(&mut fonts, state.lrpad, measure_widths)?
    } else {
        let items = read_stdin_items(&mut fonts, state.lrpad, measure_widths)?;
        keyboard_grabbed = x11.try_grab_keyboard(state.config.embed);
        items
    };
    state.set_items(items);

    #[cfg(target_os = "openbsd")]
    {
        let promises = match (
            state.config.history_enabled,
            state.config.numbat_enabled,
            run_mode,
        ) {
            (_, true, true) => "stdio rpath wpath cpath proc exec unix inet dns",
            (_, true, false) => "stdio rpath wpath cpath proc exec inet dns",
            (_, false, true) => "stdio rpath wpath cpath proc exec unix",
            (true, false, false) => "stdio rpath wpath cpath",
            (false, false, false) => "stdio rpath",
        };
        pledge::pledge(promises, None).map_err(|_| Die::Stderr("Could not pledge".to_owned()))?;
    }

    let mon = x11.detect_monitor(parentwin, state.config.mon)?;
    let (win_x, win_y, win_w, win_h, win_bw) =
        state.configure_geometry(mon, font_h, state.config.embed != 0);

    let norm_bg = state.config.scheme(SchemeNorm).bg;
    let border_bg = state.config.scheme(SchemeBorder).bg;
    x11.create_window(WindowSpec {
        parentwin,
        x: win_x,
        y: win_y,
        w: win_w.max(1) as u32,
        h: win_h.max(1) as u32,
        bw: win_bw,
        bg: norm_bg,
        border: border_bg,
        embed: state.config.embed,
    })?;

    let mut canvas = Canvas::new(win_w.max(1) as u32, win_h.max(1) as u32);
    draw_and_present(&mut state, &mut fonts, &mut canvas, &x11);

    if !keyboard_grabbed {
        x11.grab_keyboard(state.config.embed)?;
    }

    let xfd = unsafe { XConnectionNumber(x11.dpy) };
    let mut ev: XEvent = unsafe { MaybeUninit::zeroed().assume_init() };
    let mut pending_launch: Option<String> = None;

    loop {
        if state.poll_async_ready() {
            if let Some(ref pipe) = wake_pipe {
                pipe.drain();
            }
            draw_and_present(&mut state, &mut fonts, &mut canvas, &x11);
        }

        if state.has_async_pending() {
            if let Some(ref pipe) = wake_pipe {
                if unsafe { XPending(x11.dpy) } == 0 {
                    let mut fds = [
                        libc::pollfd {
                            fd: xfd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: pipe.read_fd.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    let ret =
                        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                    if ret < 0 {
                        continue;
                    }
                    if (fds[1].revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
                        pipe.drain();
                        if state.poll_async_ready() {
                            draw_and_present(&mut state, &mut fonts, &mut canvas, &x11);
                        }
                    }
                    if unsafe { XPending(x11.dpy) } == 0 {
                        continue;
                    }
                }
            }
        }

        if unsafe { XNextEvent(x11.dpy, &mut ev) } != 0 {
            break;
        }
        if unsafe { XFilterEvent(&mut ev, x11.win) } != 0 {
            continue;
        }

        match unsafe { ev.type_ } {
            DestroyNotify => {
                if unsafe { ev.destroy_window.window } != x11.win {
                    break;
                }
            }
            Expose => {
                if unsafe { ev.expose.count } == 0 {
                    x11.flush_expose();
                }
            }
            FocusIn => {
                x11.grab_focus()?;
            }
            VisibilityNotify => {
                if unsafe { ev.visibility.state } != VisibilityUnobscured {
                    unsafe { XRaiseWindow(x11.dpy, x11.win) };
                }
            }
            SelectionNotify => {
                if unsafe { ev.selection.property } == x11.utf8_atom {
                    if let Some(raw) = x11.read_paste_property() {
                        state.insert_paste(&raw);
                        draw_and_present(&mut state, &mut fonts, &mut canvas, &x11);
                    }
                }
            }
            KeyPress => {
                let key_ev = unsafe { ev.key };
                if let Some(parsed) = x11.translate_key_event(key_ev) {
                    match state.handle_key(parsed) {
                        MenuAction::None => {}
                        MenuAction::Redraw => {
                            draw_and_present(&mut state, &mut fonts, &mut canvas, &x11);
                        }
                        MenuAction::RequestPaste(src) => {
                            x11.request_paste(src);
                        }
                        MenuAction::SubmitText { text, exit } => {
                            state.record_frecency(&text);
                            if run_mode {
                                if exit {
                                    pending_launch = Some(text);
                                    break;
                                }
                                spawn_run_command(&text, tmux_session.as_deref());
                            } else {
                                println!("{}", text);
                                if exit {
                                    break;
                                }
                            }
                        }
                        MenuAction::LaunchApp {
                            display,
                            target,
                            exit,
                        } => {
                            state.record_frecency(&display);
                            if run_mode {
                                if exit {
                                    pending_launch = Some(target);
                                    break;
                                }
                                spawn_run_command(&target, tmux_session.as_deref());
                            } else {
                                println!("{}", target);
                                if exit {
                                    break;
                                }
                            }
                        }
                        MenuAction::CopyClipboard { text, exit } => {
                            copy_to_clipboard(&text).map_err(|err| {
                                Die::Stderr(format!("dmenu: failed to copy numbat result: {}", err))
                            })?;
                            if exit {
                                break;
                            }
                        }
                        MenuAction::Cancel => {
                            return Die::stderr(String::new());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // Close the popup window and release the X11 keyboard grab before invoking tmux/shell.
    drop(x11);
    if let Some(cmd) = pending_launch {
        spawn_run_command(&cmd, tmux_session.as_deref());
    }

    Ok(())
}
