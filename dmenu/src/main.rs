#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod clapflags;
mod core;
mod platform;
mod render;

use crate::core::config::Config;
use crate::core::result::{CompResult, Die};

fn main() {
    #[cfg(target_os = "windows")]
    platform::attach_parent_console_if_needed();

    std::process::exit(match try_main() {
        Ok(_) => 0,
        Err(Die::Stdout(msg)) => {
            if !msg.is_empty() {
                println!("{}", msg);
            }
            0
        }
        Err(Die::Stderr(msg)) => {
            if !msg.is_empty() {
                eprintln!("{}", msg);
            }
            1
        }
    });
}

fn try_main() -> CompResult<()> {
    let mut config = Config::default();
    clapflags::validate(&mut config)?;
    platform::run(config)
}
