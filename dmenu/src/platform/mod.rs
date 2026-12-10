//! Layer 3: OS-specific windowing, input, clipboard, wakeup, and launcher backends.

use std::io::{self, BufRead};

use crate::core::config::Config;
use crate::core::item::Item;
use crate::core::layout::TextMeasurer;
use crate::core::result::{CompResult, Die};
use crate::render::font::FontEngine;

#[cfg(unix)]
mod linux;

#[cfg(target_os = "windows")]
mod windows;

/// Read newline-delimited menu items from stdin and measure their pixel widths.
pub fn read_stdin_items(fonts: &mut FontEngine, lrpad: i32) -> CompResult<Vec<Item>> {
    let mut items = Vec::new();
    for line in io::stdin().lock().lines() {
        let text = match line {
            Ok(l) => l,
            Err(e) => return Die::stderr(format!("Could not read from stdin: {}", e)),
        };
        let width = fonts.measure_text(&text) + lrpad;
        items.push(Item::normal(text, width));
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
