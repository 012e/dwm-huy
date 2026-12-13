//! Standardized startup micro- and stage-breakdown benchmarks for `dwm`.
//!
//! Run directly via `cargo bench --bench startup` (uses MockBackend when `DISPLAY` is unset,
//! and runs full live X11 + Drw + WindowManager stage benchmarks when `DISPLAY` is active),
//! or via `just bench` / `scripts/bench_startup.py` which provisions a headless X11 server and
//! combines these stage timings with full cold-process end-to-end startup measurements.

#![forbid(unsafe_code)]

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use dwm::config::Config;
use dwm::wm::WindowManager;
use dwm::x11::X11Backend;
use dwm::x11::drw::Drw;
use dwm::x11::mock::MockBackend;
use dwm::x11::x11rb_backend::X11rbBackend;
use x11rb::connection::Connection;
use x11rb::rust_connection::RustConnection;

struct BenchResult {
    name: &'static str,
    samples_ms: Vec<f64>,
}

struct Stats {
    min: f64,
    p50: f64,
    mean: f64,
    p95: f64,
    max: f64,
    stddev: f64,
}

fn compute_stats(samples: &[f64]) -> Stats {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let min = sorted[0];
    let max = sorted[n - 1];
    let p50 = percentile(&sorted, 0.50);
    let p95 = percentile(&sorted, 0.95);
    let mean = sorted.iter().sum::<f64>() / n as f64;
    let var = sorted.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64;
    Stats {
        min,
        p50,
        mean,
        p95,
        max,
        stddev: var.sqrt(),
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = idx - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

fn run_bench<F>(name: &'static str, warmup: usize, iters: usize, mut f: F) -> BenchResult
where
    F: FnMut() -> f64,
{
    for _ in 0..warmup {
        black_box(f());
    }
    let mut samples_ms = Vec::with_capacity(iters);
    for _ in 0..iters {
        samples_ms.push(black_box(f()));
    }
    BenchResult { name, samples_ms }
}

fn print_json(results: &[BenchResult]) {
    println!("{{");
    println!("  \"benchmarks\": {{");
    for (i, r) in results.iter().enumerate() {
        let s = compute_stats(&r.samples_ms);
        let comma = if i + 1 < results.len() { "," } else { "" };
        println!(
            "    \"{}\": {{\"min_ms\": {:.4}, \"p50_ms\": {:.4}, \"mean_ms\": {:.4}, \"p95_ms\": {:.4}, \"max_ms\": {:.4}, \"stddev_ms\": {:.4}, \"iters\": {}}}{}",
            r.name,
            s.min,
            s.p50,
            s.mean,
            s.p95,
            s.max,
            s.stddev,
            r.samples_ms.len(),
            comma
        );
    }
    println!("  }}");
    println!("}}");
}

fn print_table(results: &[BenchResult]) {
    println!(
        "{:<34} {:>9} {:>9} {:>9} {:>9} {:>9}",
        "Benchmark", "min(ms)", "p50(ms)", "mean(ms)", "p95(ms)", "max(ms)"
    );
    println!("{}", "-".repeat(84));
    for r in results {
        let s = compute_stats(&r.samples_ms);
        println!(
            "{:<34} {:>9.3} {:>9.3} {:>9.3} {:>9.3} {:>9.3}",
            r.name, s.min, s.p50, s.mean, s.p95, s.max
        );
    }
}

fn main() {
    let mut warmup: usize = 3;
    let mut iters: usize = 15;
    let mut json_output = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--warmup" => {
                if let Some(v) = args.next().and_then(|s| s.parse().ok()) {
                    warmup = v;
                }
            }
            "--iters" => {
                if let Some(v) = args.next().and_then(|s| s.parse::<usize>().ok()) {
                    iters = v.max(1);
                }
            }
            "--json" => json_output = true,
            "--bench" => {}
            _ => {}
        }
    }

    let mut results = Vec::new();

    // 1. Offline mock WM startup (always runs)
    results.push(run_bench("mock_wm_new_and_scan", warmup, iters, || {
        let cfg = Config::default();
        let backend = MockBackend::new(1920, 1080);
        let t0 = Instant::now();
        let mut wm = WindowManager::new(backend, cfg);
        wm.scan();
        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(&wm);
        elapsed
    }));

    // 2. Live X11 startup stages (when DISPLAY is available)
    let has_display = std::env::var("DISPLAY").is_ok_and(|d| !d.is_empty());
    if has_display {
        let default_cfg = Config::default();

        results.push(run_bench("x11_connect_only", warmup, iters, || {
            let t0 = Instant::now();
            let conn = RustConnection::connect(None).expect("connect to DISPLAY");
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(&conn);
            drop(conn);
            elapsed
        }));

        // Shared connection for isolated Drw / font benchmarks
        let (shared_conn, screen_num) =
            RustConnection::connect(None).expect("shared DISPLAY connection");
        let shared_conn = Arc::new(shared_conn);
        let root = u64::from(shared_conn.setup().roots[screen_num].root);
        let sw = i32::from(shared_conn.setup().roots[screen_num].width_in_pixels).max(1);
        let sh = i32::from(shared_conn.setup().roots[screen_num].height_in_pixels).max(1);

        results.push(run_bench("drw_create", warmup, iters, || {
            let t0 = Instant::now();
            let drw = Drw::create(Arc::clone(&shared_conn), screen_num, root, sw, sh)
                .expect("create drw");
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(&drw);
            drop(drw);
            elapsed
        }));

        results.push(run_bench("fontset_create_default", warmup, iters, || {
            let mut drw = Drw::create(Arc::clone(&shared_conn), screen_num, root, sw, sh)
                .expect("create drw");
            let t0 = Instant::now();
            let count = drw.fontset_create(&default_cfg.fonts);
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(count > 0);
            black_box(count);
            drop(drw);
            elapsed
        }));

        let missing_fonts = vec![
            "nonexistent-font-xyz-99999:size=13.5".to_string(),
            "monospace:size=13.5".to_string(),
        ];
        results.push(run_bench(
            "fontset_create_missing_fallback",
            warmup,
            iters,
            || {
                let mut drw = Drw::create(Arc::clone(&shared_conn), screen_num, root, sw, sh)
                    .expect("create drw");
                let t0 = Instant::now();
                let count = drw.fontset_create(&missing_fonts);
                let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
                assert!(count > 0);
                black_box(count);
                drop(drw);
                elapsed
            },
        ));

        results.push(run_bench("first_bar_text_ascii", warmup, iters, || {
            let mut drw = Drw::create(Arc::clone(&shared_conn), screen_num, root, sw, sh)
                .expect("create drw");
            let count = drw.fontset_create(&default_cfg.fonts);
            assert!(count > 0);
            let scm = drw
                .scm_create(
                    &default_cfg.norm_colors.0,
                    &default_cfg.norm_colors.1,
                    &default_cfg.norm_colors.2,
                )
                .expect("scm");
            let t0 = Instant::now();
            let w = drw.fontset_get_width("dwm-6.8");
            drw.text(Some(&scm), 0, 0, w + 16, 22, 8, "dwm-6.8", false);
            for tag in &default_cfg.tags {
                let tw = drw.fontset_get_width(tag);
                drw.text(Some(&scm), 0, 0, tw + 16, 22, 8, tag, false);
            }
            let _ = shared_conn.flush();
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(w);
            drop(drw);
            elapsed
        }));

        results.push(run_bench("first_fallback_emoji_cjk", warmup, iters, || {
            let mut drw = Drw::create(Arc::clone(&shared_conn), screen_num, root, sw, sh)
                .expect("create drw");
            let count = drw.fontset_create(&default_cfg.fonts);
            assert!(count > 0);
            let t0 = Instant::now();
            let w = drw.fontset_get_width("🚀 café 日本語");
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(w > 0);
            black_box(w);
            drop(drw);
            elapsed
        }));

        drop(shared_conn);

        results.push(run_bench("backend_connect", warmup, iters, || {
            let t0 = Instant::now();
            let backend =
                X11rbBackend::connect(None, &default_cfg, false).expect("backend connect");
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            black_box(&backend);
            drop(backend);
            elapsed
        }));

        results.push(run_bench("wm_new", warmup, iters, || {
            let backend =
                X11rbBackend::connect(None, &default_cfg, false).expect("backend connect");
            let t0 = Instant::now();
            let mut wm = WindowManager::new(backend, default_cfg.clone());
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            wm.cleanup();
            drop(wm);
            elapsed
        }));

        results.push(run_bench("wm_scan", warmup, iters, || {
            let backend =
                X11rbBackend::connect(None, &default_cfg, false).expect("backend connect");
            let mut wm = WindowManager::new(backend, default_cfg.clone());
            let t0 = Instant::now();
            wm.scan();
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            wm.cleanup();
            drop(wm);
            elapsed
        }));

        results.push(run_bench("in_process_startup_total", warmup, iters, || {
            let t0 = Instant::now();
            let backend = X11rbBackend::connect(None, &default_cfg, true).expect("backend connect");
            let mut wm = WindowManager::new(backend, default_cfg.clone());
            wm.scan();
            wm.x11.sync(false);
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            wm.cleanup();
            drop(wm);
            elapsed
        }));
    } else if !json_output {
        eprintln!(
            "Note: DISPLAY is not set; skipping live X11 stage benchmarks (run `just bench` for full suite)."
        );
    }

    if json_output {
        print_json(&results);
    } else {
        print_table(&results);
    }
}
