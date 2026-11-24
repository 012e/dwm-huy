//! Test helper client that creates a fixed-size floating window and spawns a transient child
//! after 5 seconds (Rust port of `transient.c` / `Transient.lean`).

use std::ffi::CString;
use std::process::ExitCode;
use std::ptr;
use std::thread;
use std::time::Duration;

use x11::xlib;

fn main() -> ExitCode {
    // SAFETY: Standard Xlib client usage.
    unsafe {
        let dpy = xlib::XOpenDisplay(ptr::null());
        if dpy.is_null() {
            return ExitCode::from(1);
        }
        let screen = xlib::XDefaultScreen(dpy);
        let root = xlib::XRootWindow(dpy, screen);

        let f = xlib::XCreateSimpleWindow(dpy, root, 100, 100, 400, 400, 0, 0, 0);
        let mut h: xlib::XSizeHints = std::mem::zeroed();
        h.flags = xlib::PMinSize | xlib::PMaxSize;
        h.min_width = 400;
        h.max_width = 400;
        h.min_height = 400;
        h.max_height = 400;
        xlib::XSetWMNormalHints(dpy, f, &mut h);
        let title_f = CString::new("floating").unwrap();
        xlib::XStoreName(dpy, f, title_f.as_ptr());
        xlib::XMapWindow(dpy, f);
        xlib::XSelectInput(dpy, f, xlib::ExposureMask);

        let mut t: xlib::Window = 0;
        let mut ev: xlib::XEvent = std::mem::zeroed();
        while xlib::XNextEvent(dpy, &mut ev) == 0 {
            if t == 0 {
                thread::sleep(Duration::from_secs(5));
                t = xlib::XCreateSimpleWindow(dpy, root, 50, 50, 100, 100, 0, 0, 0);
                xlib::XSetTransientForHint(dpy, t, f);
                let title_t = CString::new("transient").unwrap();
                xlib::XStoreName(dpy, t, title_t.as_ptr());
                xlib::XMapWindow(dpy, t);
                xlib::XSelectInput(dpy, t, xlib::ExposureMask);
            }
        }

        xlib::XCloseDisplay(dpy);
    }
    ExitCode::SUCCESS
}
