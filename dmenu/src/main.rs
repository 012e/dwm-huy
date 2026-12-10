mod clapflags;
mod core;
mod platform;
mod render;

use crate::core::config::Config;
use crate::core::result::{CompResult, Die};

fn main() {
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
