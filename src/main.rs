//! `dwm` binary entrypoint.

#![forbid(unsafe_code)]

use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use dwm::bar::{BarCollector, BarConfig, SystemBarDataSource};
use dwm::config::Config;
use dwm::util;
use dwm::wm::{self, WindowManager};
use dwm::x11::x11rb_backend::X11rbBackend;

fn main() -> ExitCode {
    let argv0 = std::env::args().next();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let reload_file: Option<PathBuf> = match args.as_slice() {
        [flag] if flag == "-v" => {
            eprintln!("dwm-{}", util::VERSION);
            return ExitCode::from(1);
        }
        [flag] if flag == "--status" => {
            let mut collector = BarCollector::new(BarConfig::default(), SystemBarDataSource::new());
            println!("{}", collector.collect());
            return ExitCode::SUCCESS;
        }
        [flag, path] if flag == "--reload" => Some(PathBuf::from(path)),
        [] => None,
        _ => {
            eprintln!("usage: dwm [-v | --status | --reload <state-file>]");
            return ExitCode::from(1);
        }
    };

    let cfg = Config::default();
    let backend = match X11rbBackend::connect(None, &cfg, true) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };

    let mut wm = WindowManager::new(backend, cfg);
    if let Some(path) = reload_file {
        match wm::read_and_remove_reload_state(&path) {
            Ok(saved) => wm.scan_with_state(&saved),
            Err(err) => {
                eprintln!("dwm: reload state ignored: {err}");
                wm.scan();
            }
        }
        if wm.state.cfg.autostart.enable_builtin && wm.state.cfg.autostart.enable_bar {
            wm.enable_builtin_bar(wm.state.cfg.autostart.bar.clone());
        }
    } else {
        wm.scan();
        wm.run_autostart();
    }
    wm.run_loop();

    let restarting = wm.state.restarting;
    if restarting {
        let reload_state = wm.export_reload_state();
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let display = std::env::var("DISPLAY").ok();
        let state_path = wm::reload_state_path(
            runtime_dir.as_deref(),
            display.as_deref(),
            std::process::id(),
        );
        let saved_ok = match wm::write_reload_state(&state_path, &reload_state) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("dwm: failed to write reload state: {err}");
                false
            }
        };

        wm.cleanup();
        drop(wm);

        let current_exe = std::env::current_exe().ok();
        let prog = wm::resolve_restart_program(current_exe.as_deref(), argv0.as_deref());
        let mut cmd = Command::new(&prog);
        if saved_ok {
            cmd.arg("--reload").arg(&state_path);
        }
        let err = cmd.exec();
        if saved_ok {
            let _ = std::fs::remove_file(&state_path);
        }
        eprintln!("dwm: exec '{}' failed: {err}", prog.display());
        return ExitCode::from(1);
    }

    wm.cleanup();
    ExitCode::SUCCESS
}
