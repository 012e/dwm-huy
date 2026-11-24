//! Standalone `dwmbar` status bar binary (Rust port of `autostart/dwmbar`).

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dwm::bar::{
    BarCollector, BarConfig, RootNameWriter, StopSignal, SystemBarDataSource,
    run_bar_loop_with_signal,
};

fn main() -> ExitCode {
    let mut once = false;
    let mut to_stdout = false;
    let mut cfg = BarConfig::default();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--once" => once = true,
            "--stdout" => to_stdout = true,
            "--interval" => {
                let Some(val) = args.next().and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("usage: dwmbar [--once] [--stdout] [--interval <secs>]");
                    return ExitCode::from(1);
                };
                cfg.interval = Duration::from_secs(val.max(1));
            }
            "-h" | "--help" => {
                println!("usage: dwmbar [--once] [--stdout] [--interval <secs>]");
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("usage: dwmbar [--once] [--stdout] [--interval <secs>]");
                return ExitCode::from(1);
            }
        }
    }

    if once {
        let mut collector = BarCollector::new(cfg, SystemBarDataSource::new());
        let status = collector.collect();
        if to_stdout {
            println!("{status}");
            return ExitCode::SUCCESS;
        }
        let Some(writer) = RootNameWriter::connect(None) else {
            eprintln!("dwmbar: cannot open display");
            return ExitCode::from(1);
        };
        writer.set_name(&status);
        return ExitCode::SUCCESS;
    }

    let stop = Arc::new(StopSignal::new());
    run_bar_loop_with_signal(None, cfg, stop);
    ExitCode::SUCCESS
}
