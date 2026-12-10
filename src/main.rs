//! `dwm` binary entrypoint.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use dwm::bar::{BarCollector, BarConfig, SystemBarDataSource};
use dwm::config::Config;
use dwm::util;
use dwm::wm::WindowManager;
use dwm::x11::x11rb_backend::X11rbBackend;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "-v" => {
            eprintln!("dwm-{}", util::VERSION);
            return ExitCode::from(1);
        }
        [flag] if flag == "--status" => {
            let mut collector = BarCollector::new(BarConfig::default(), SystemBarDataSource::new());
            println!("{}", collector.collect());
            return ExitCode::SUCCESS;
        }
        [] => {}
        _ => {
            eprintln!("usage: dwm [-v | --status]");
            return ExitCode::from(1);
        }
    }

    let loc_ok = util::set_locale_ctype();
    let x_sup = X11rbBackend::supports_locale();
    if !loc_ok || !x_sup {
        eprintln!("warning: no locale support");
    }

    let cfg = Config::default();
    let backend = match X11rbBackend::connect(None, &cfg, true) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };

    util::setup_sigchld();

    let mut wm = WindowManager::new(backend, cfg);
    wm.scan();
    wm.run_autostart();
    wm.run_loop();
    wm.cleanup();

    ExitCode::SUCCESS
}
