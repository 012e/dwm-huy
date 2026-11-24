//! Test helper client that creates a fixed-size floating window and spawns a transient child
//! after 5 seconds (Rust port of `transient.c` / `Transient.lean`).

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT};

const P_MIN_SIZE: u32 = 1 << 4;
const P_MAX_SIZE: u32 = 1 << 5;

fn main() -> ExitCode {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return ExitCode::from(1);
    };
    let root = conn.setup().roots[screen_num].root;

    let Ok(f) = conn.generate_id() else {
        return ExitCode::from(1);
    };
    let aux = CreateWindowAux::new().event_mask(EventMask::EXPOSURE);
    if conn
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            f,
            root,
            100,
            100,
            400,
            400,
            0,
            WindowClass::COPY_FROM_PARENT,
            COPY_FROM_PARENT,
            &aux,
        )
        .is_err()
    {
        return ExitCode::from(1);
    }

    let mut hints = [0u32; 18];
    hints[0] = P_MIN_SIZE | P_MAX_SIZE;
    hints[5] = 400; // min_width
    hints[6] = 400; // min_height
    hints[7] = 400; // max_width
    hints[8] = 400; // max_height
    let _ = conn.change_property32(
        PropMode::REPLACE,
        f,
        AtomEnum::WM_NORMAL_HINTS,
        AtomEnum::WM_SIZE_HINTS,
        &hints,
    );
    let _ = conn.change_property8(
        PropMode::REPLACE,
        f,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"floating",
    );
    let _ = conn.map_window(f);
    let _ = conn.flush();

    let mut t: u32 = 0;
    while conn.wait_for_event().is_ok() {
        if t == 0 {
            thread::sleep(Duration::from_secs(5));
            if let Ok(tw) = conn.generate_id() {
                t = tw;
                let _ = conn.create_window(
                    COPY_DEPTH_FROM_PARENT,
                    t,
                    root,
                    50,
                    50,
                    100,
                    100,
                    0,
                    WindowClass::COPY_FROM_PARENT,
                    COPY_FROM_PARENT,
                    &aux,
                );
                let _ = conn.change_property32(
                    PropMode::REPLACE,
                    t,
                    AtomEnum::WM_TRANSIENT_FOR,
                    AtomEnum::WINDOW,
                    &[f],
                );
                let _ = conn.change_property8(
                    PropMode::REPLACE,
                    t,
                    AtomEnum::WM_NAME,
                    AtomEnum::STRING,
                    b"transient",
                );
                let _ = conn.map_window(t);
                let _ = conn.flush();
            }
        }
    }

    ExitCode::SUCCESS
}
