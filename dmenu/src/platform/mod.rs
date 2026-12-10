//! Layer 3: OS-specific windowing, input, clipboard, wakeup, and launcher backends.

use std::io::{self, Read};

use crate::core::config::Config;
use crate::core::item::Item;
use crate::core::layout::TextMeasurer;
use crate::core::result::{CompResult, Die};
use crate::render::font::FontEngine;

#[cfg(unix)]
mod linux;

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::attach_parent_console_if_needed;

/// Read newline-delimited menu items from stdin, optionally measuring their pixel widths.
///
/// Vertical menus (`lines > 0`) draw every row across the full window width and never use
/// per-item pixel widths, so skipping eager text measurement avoids measuring thousands of
/// off-screen items at startup.
pub fn read_stdin_items(
    fonts: &mut FontEngine,
    lrpad: i32,
    measure_widths: bool,
) -> CompResult<Vec<Item>> {
    let mut raw = String::new();
    if let Err(e) = io::stdin().lock().read_to_string(&mut raw) {
        return Die::stderr(format!("Could not read from stdin: {}", e));
    }

    let line_count = raw.bytes().filter(|&b| b == b'\n').count() + 1;
    let mut items = Vec::with_capacity(line_count);
    for line in raw.lines() {
        let width = if measure_widths {
            fonts.measure_text(line) + lrpad
        } else {
            0
        };
        items.push(Item::normal(line.to_owned(), width));
    }
    Ok(items)
}

/// Entry point into the active platform backend.
pub fn run(config: Config) -> CompResult<()> {
    #[cfg(unix)]
    {
        linux::run(config)
    }
    #[cfg(target_os = "windows")]
    {
        windows::run(config)
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = config;
        Die::stderr("dmenu: unsupported target platform".to_owned())
    }
}
