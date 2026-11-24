//! Extensive unit tests for the Rust status bar (`src/bar.rs`) and built-in autostart (`src/autostart.rs`).

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tempfile::TempDir;

use dwm::autostart::{
    self, AutostartConfig, CommandRunner, build_delayed_commands, build_immediate_commands,
    is_sleep_time, list_wallpaper_files, pick_random_wallpaper, run_chained_command,
    sleep_notifier_step,
};
use dwm::bar::{
    BarCollector, BarConfig, BarDataSource, CpuSample, average_battery_capacity,
    compute_cpu_percent, format_bar_status, format_battery, format_cpu_percent, format_ram_mb,
    format_volume, has_queue_files, interruptible_sleep, parse_cpu_temp_millic,
    parse_meminfo_used_mb, parse_proc_stat, read_battery_sysfs, should_warn_low_battery,
};

// =========================================================================
// Bar parser & formatting unit tests
// =========================================================================

#[test]
fn proc_stat_parsing_and_cpu_percent_math() {
    let sample1 = "\
cpu  1000 100 500 8000 200 50 50 100 0 0
cpu0 500 50 250 4000 100 25 25 50 0 0
";
    let s1 = parse_proc_stat(sample1).expect("valid proc stat");
    assert_eq!(s1.idle, 8200);
    assert_eq!(s1.total, 10000);

    // 1000 more total jiffies, 750 idle -> 25.0% active
    let s2 = CpuSample {
        total: 11000,
        idle: 8950,
    };
    assert!((compute_cpu_percent(s1, s2) - 25.0).abs() < 1e-9);
    assert_eq!(format_cpu_percent(25.0), "25.0%");

    // 100% busy
    let s_busy = CpuSample {
        total: 10500,
        idle: 8200,
    };
    assert!((compute_cpu_percent(s1, s_busy) - 100.0).abs() < 1e-9);

    // 0% busy (all idle)
    let s_idle = CpuSample {
        total: 10500,
        idle: 8700,
    };
    assert!((compute_cpu_percent(s1, s_idle) - 0.0).abs() < 1e-9);

    // Zero delta or counter reset -> safe 0.0%
    assert_eq!(compute_cpu_percent(s1, s1), 0.0);
    assert_eq!(
        compute_cpu_percent(s2, CpuSample { total: 50, idle: 40 }),
        0.0
    );

    // Minimal 4-field cpu line & malformed inputs
    let short = parse_proc_stat("cpu  10 20 30 40\n").unwrap();
    assert_eq!(short, CpuSample { total: 100, idle: 40 });
    assert_eq!(parse_proc_stat("not-cpu 1 2 3 4"), None);
    assert_eq!(parse_proc_stat("cpu  10 20"), None);
    assert_eq!(parse_proc_stat(""), None);
}

#[test]
fn meminfo_parsing_with_and_without_mem_available() {
    let modern = "\
MemTotal:       16150016 kB
MemFree:         1331000 kB
MemAvailable:   11644164 kB
Buffers:          226536 kB
Cached:         10142468 kB
SReclaimable:     172976 kB
";
    // (16150016 - 11644164) / 1024 = 4400
    assert_eq!(parse_meminfo_used_mb(modern), Some(4400));
    assert_eq!(format_ram_mb(4400), "4400MB");

    let legacy = "\
MemTotal:       8388608 kB
MemFree:        2097152 kB
Buffers:         524288 kB
Cached:         1048576 kB
SReclaimable:    524288 kB
";
    // (8388608 - 2097152 - 524288 - 1048576 - 524288) / 1024 = 4096
    assert_eq!(parse_meminfo_used_mb(legacy), Some(4096));

    assert_eq!(parse_meminfo_used_mb("MemFree: 100 kB\n"), None);
    assert_eq!(parse_meminfo_used_mb(""), None);
}

#[test]
fn battery_volume_temp_and_bar_formatting() {
    assert_eq!(average_battery_capacity(&[]), None);
    assert_eq!(average_battery_capacity(&[85]), Some(85));
    assert_eq!(average_battery_capacity(&[80, 90]), Some(85));

    assert_eq!(format_battery(85, true), "C85");
    assert_eq!(format_battery(85, false), "85");
    assert!(should_warn_low_battery(9, false, 10));
    assert!(!should_warn_low_battery(9, true, 10));
    assert!(!should_warn_low_battery(10, false, 10));

    assert_eq!(format_volume(true, "55"), "muted");
    assert_eq!(format_volume(false, " 72\n"), "72");

    assert_eq!(parse_cpu_temp_millic("54321\n"), Some(54));
    assert_eq!(parse_cpu_temp_millic("bad"), None);

    assert_eq!(
        format_bar_status("12.3%", "4400MB", "65", "Wed 25/11 00:10:00", "C100"),
        "| 12.3% 4400MB | 65 | Wed 25/11 00:10:00 | C100 |"
    );
}

#[test]
fn sysfs_battery_and_queue_file_detection() {
    let tmp = TempDir::new().unwrap();
    let ps = tmp.path().join("power_supply");
    fs::create_dir_all(ps.join("BAT0")).unwrap();
    fs::create_dir_all(ps.join("BAT1")).unwrap();
    fs::create_dir_all(ps.join("ADP0")).unwrap();
    fs::write(ps.join("BAT0/capacity"), "60\n").unwrap();
    fs::write(ps.join("BAT1/capacity"), "80\n").unwrap();
    fs::write(ps.join("ADP0/online"), "1\n").unwrap();

    // Single battery + ADP0 online
    let cfg1 = BarConfig {
        power_supply_root: ps.clone(),
        batteries: vec!["BAT0".into()],
        ac_adapters: vec!["ADP0".into(), "AC".into()],
        ..Default::default()
    };
    assert_eq!(read_battery_sysfs(&cfg1), Some((60, true)));

    // Dual battery average + offline
    fs::write(ps.join("ADP0/online"), "0\n").unwrap();
    let cfg2 = BarConfig {
        power_supply_root: ps.clone(),
        batteries: vec!["BAT0".into(), "BAT1".into()],
        ac_adapters: vec!["ADP0".into()],
        ..Default::default()
    };
    assert_eq!(read_battery_sysfs(&cfg2), Some((70, false)));

    // AC fallback when ADP0 does not exist
    fs::remove_dir_all(ps.join("ADP0")).unwrap();
    fs::create_dir_all(ps.join("AC")).unwrap();
    fs::write(ps.join("AC/online"), "1\n").unwrap();
    assert_eq!(read_battery_sysfs(&cfg1), Some((60, true)));

    // Missing battery returns None
    let cfg_missing = BarConfig {
        power_supply_root: ps,
        batteries: vec!["BAT9".into()],
        ..Default::default()
    };
    assert_eq!(read_battery_sysfs(&cfg_missing), None);

    // Queue file detection
    let qdir = tmp.path().join("queue");
    fs::create_dir_all(&qdir).unwrap();
    assert!(!has_queue_files(&qdir));
    fs::write(qdir.join("unrelated-file"), "").unwrap();
    assert!(!has_queue_files(&qdir));
    fs::write(qdir.join("dwmbar-queue-123"), "").unwrap();
    assert!(has_queue_files(&qdir));
    assert!(!has_queue_files(&tmp.path().join("nonexistent")));
}

struct MockBarSource {
    cpu_samples: VecDeque<Option<CpuSample>>,
    ram_mb: Option<u64>,
    volume: String,
    date: String,
    battery: Option<(u8, bool)>,
    slept: Vec<Duration>,
    low_battery_alerts: Vec<u8>,
}

impl BarDataSource for MockBarSource {
    fn read_cpu_sample(&mut self) -> Option<CpuSample> {
        self.cpu_samples.pop_front().flatten()
    }

    fn sleep(&mut self, dur: Duration) {
        self.slept.push(dur);
    }

    fn read_ram_used_mb(&mut self) -> Option<u64> {
        self.ram_mb
    }

    fn read_volume(&mut self) -> String {
        self.volume.clone()
    }

    fn read_date(&mut self) -> String {
        self.date.clone()
    }

    fn read_battery(&mut self, _cfg: &BarConfig) -> Option<(u8, bool)> {
        self.battery
    }

    fn notify_low_battery(&mut self, capacity: u8) {
        self.low_battery_alerts.push(capacity);
    }
}

#[test]
fn bar_collector_multi_tick_low_battery_and_queue_skip() {
    let tmp = TempDir::new().unwrap();
    let cfg = BarConfig {
        queue_dir: tmp.path().to_path_buf(),
        initial_cpu_sample_delay: Duration::from_millis(50),
        low_battery_threshold: 10,
        ..Default::default()
    };
    let source = MockBarSource {
        cpu_samples: VecDeque::from([
            Some(CpuSample { total: 1000, idle: 900 }),
            Some(CpuSample { total: 1100, idle: 950 }), // 50% on first tick
            Some(CpuSample { total: 1300, idle: 1130 }), // 10% on second tick
        ]),
        ram_mb: Some(3200),
        volume: "muted".to_string(),
        date: "Wed 25/11 00:15:00".to_string(),
        battery: Some((8, false)),
        slept: Vec::new(),
        low_battery_alerts: Vec::new(),
    };

    let mut collector = BarCollector::new(cfg, source);

    // Tick 1 sleeps once to obtain delta and triggers low-battery alert (8 < 10, offline)
    let bar1 = collector.collect_if_not_queued().expect("not queued");
    assert_eq!(bar1, "| 50.0% 3200MB | muted | Wed 25/11 00:15:00 | 8 |");
    assert_eq!(collector.source().slept, vec![Duration::from_millis(50)]);
    assert_eq!(collector.source().low_battery_alerts, vec![8]);

    // Tick 2 reuses previous CPU sample without sleeping
    let bar2 = collector.collect_if_not_queued().expect("not queued");
    assert_eq!(bar2, "| 10.0% 3200MB | muted | Wed 25/11 00:15:00 | 8 |");
    assert_eq!(collector.source().slept.len(), 1);
    assert_eq!(collector.source().low_battery_alerts, vec![8, 8]);

    // Presence of dwmbar-queue* pauses bar collection
    fs::write(tmp.path().join("dwmbar-queue-vol"), "").unwrap();
    assert_eq!(collector.collect_if_not_queued(), None);
}

#[test]
fn interruptible_sleep_stops_early_when_flag_set() {
    let stop = Arc::new(AtomicBool::new(true));
    let t0 = std::time::Instant::now();
    interruptible_sleep(Duration::from_secs(10), &stop);
    assert!(t0.elapsed() < Duration::from_millis(100));
}

// =========================================================================
// Autostart unit tests
// =========================================================================

#[test]
fn autostart_default_config_matches_original_script() {
    let cfg = AutostartConfig::default();
    assert!(cfg.enable_builtin);
    assert!(cfg.enable_bar);
    assert_eq!(cfg.delayed_wait, Duration::from_secs(3));
    assert_eq!(cfg.sleep_notifier_hour, Some(23));
    assert!(cfg.immediate_cmds.contains(&vec!["remapkey".into()]));
    assert!(cfg.immediate_cmds.contains(&vec!["xset".into(), "dpms".into(), "0".into(), "0".into(), "300".into()]));
    assert!(cfg.immediate_cmds.contains(&vec!["xset".into(), "r".into(), "rate".into(), "150".into(), "40".into()]));
    assert!(cfg.immediate_cmds.contains(&vec!["firefox".into()]));
    assert_eq!(
        cfg.chained_cmds,
        vec![(
            vec!["remapkey".into()],
            vec!["ibus-daemon".into(), "-rdx".into()]
        )]
    );
    assert!(cfg.delayed_cmds.contains(&vec!["copyq".into()]));
    assert!(cfg.delayed_cmds.contains(&vec!["dunst".into()]));
    assert!(cfg.delayed_cmds.contains(&vec!["picom".into(), "--backend=glx".into()]));
    assert!(cfg.delayed_cmds.contains(&vec![
        "ghostty".into(),
        "--initial-command=tmux new -A -s floaty".into(),
        "--x11-instance-name=floatyghostty".into(),
    ]));
}

#[test]
fn wallpaper_discovery_and_command_builders() {
    let tmp = TempDir::new().unwrap();
    let wp_dir = tmp.path().join("wallpaper-dark");
    fs::create_dir_all(wp_dir.join("nested-subdir")).unwrap();
    fs::write(wp_dir.join("a.jpg"), b"img1").unwrap();
    fs::write(wp_dir.join("b.jpg"), b"img2").unwrap();

    // Only regular files are returned (subdirs ignored, fixing bash `find` quirk)
    let files = list_wallpaper_files(&wp_dir);
    assert_eq!(files, vec![wp_dir.join("a.jpg"), wp_dir.join("b.jpg")]);

    let picked = pick_random_wallpaper(&wp_dir).expect("picked wallpaper");
    assert!(files.contains(&picked));
    assert_eq!(pick_random_wallpaper(&tmp.path().join("missing")), None);

    // Empty directory returns None
    let empty_dir = tmp.path().join("empty");
    fs::create_dir_all(&empty_dir).unwrap();
    assert_eq!(pick_random_wallpaper(&empty_dir), None);

    // Immediate commands expand xrdb + feh --bg-scale
    let cfg = AutostartConfig::default();
    let home = PathBuf::from("/home/huy");
    let imm = build_immediate_commands(&cfg, Some(&home), Some(&picked));
    assert!(imm.contains(&vec![
        "feh".into(),
        "--bg-scale".into(),
        picked.to_string_lossy().into_owned(),
    ]));
    assert!(imm.contains(&vec![
        "xrdb".into(),
        "/home/huy/.config/Xresources.d/main.Xresources".into(),
    ]));

    // Delayed commands include `uv run <script>` only when play-sound-on-connect.py exists
    let delayed_no_script = build_delayed_commands(&cfg, Some(tmp.path()));
    assert!(!delayed_no_script.iter().any(|c| c[0] == "uv"));

    let script_path = tmp.path().join("play-sound-on-connect.py");
    fs::write(&script_path, "#!/usr/bin/env python3\n").unwrap();
    let delayed_with_script = build_delayed_commands(&cfg, Some(tmp.path()));
    assert!(delayed_with_script.contains(&vec![
        "uv".into(),
        "run".into(),
        script_path.to_string_lossy().into_owned(),
    ]));
}

struct MockRunner {
    wait_results: VecDeque<bool>,
    waited: Vec<Vec<String>>,
    detached: Vec<Vec<String>>,
}

impl CommandRunner for MockRunner {
    fn spawn_detached(&mut self, argv: &[String]) {
        self.detached.push(argv.to_vec());
    }

    fn spawn_wait_ok(&mut self, argv: &[String]) -> bool {
        self.waited.push(argv.to_vec());
        self.wait_results.pop_front().unwrap_or(true)
    }
}

#[test]
fn chained_commands_and_sleep_notifier_logic() {
    // First succeeds -> second is spawned detached
    let mut runner_ok = MockRunner {
        wait_results: VecDeque::from([true]),
        waited: Vec::new(),
        detached: Vec::new(),
    };
    run_chained_command(
        &mut runner_ok,
        &["remapkey".into()],
        &["ibus-daemon".into(), "-rdx".into()],
    );
    assert_eq!(runner_ok.waited, vec![vec!["remapkey".to_string()]]);
    assert_eq!(
        runner_ok.detached,
        vec![vec!["ibus-daemon".to_string(), "-rdx".to_string()]]
    );

    // First fails -> second is NOT spawned
    let mut runner_fail = MockRunner {
        wait_results: VecDeque::from([false]),
        waited: Vec::new(),
        detached: Vec::new(),
    };
    run_chained_command(
        &mut runner_fail,
        &["remapkey".into()],
        &["ibus-daemon".into(), "-rdx".into()],
    );
    assert_eq!(runner_fail.waited, vec![vec!["remapkey".to_string()]]);
    assert!(runner_fail.detached.is_empty());

    // Sleep time threshold checks
    assert!(!is_sleep_time(0, 23));
    assert!(!is_sleep_time(22, 23));
    assert!(is_sleep_time(23, 23));

    let mut runner_sleep = MockRunner {
        wait_results: VecDeque::from([true]),
        waited: Vec::new(),
        detached: Vec::new(),
    };
    assert!(!sleep_notifier_step(&mut runner_sleep, 22, 23));
    assert!(runner_sleep.waited.is_empty());
    assert!(runner_sleep.detached.is_empty());

    assert!(sleep_notifier_step(&mut runner_sleep, 23, 23));
    assert_eq!(
        runner_sleep.waited,
        vec![vec![
            "notify-send".to_string(),
            "Good night".to_string(),
            "It's time to sleep".to_string(),
        ]]
    );
    assert_eq!(runner_sleep.detached, vec![vec!["sound".to_string()]]);
}

#[test]
fn autostart_handle_starts_and_stops_cleanly() {
    // Verify launching an empty built-in autostart with a 10s delayed task stops promptly
    let cfg = AutostartConfig {
        enable_builtin: true,
        enable_bar: false,
        immediate_cmds: vec![],
        chained_cmds: vec![],
        xresources_rel_path: None,
        wallpaper_subdir: None,
        delayed_wait: Duration::from_secs(10),
        delayed_cmds: vec![vec!["true".into()]],
        device_sound_script: None,
        sleep_notifier_hour: Some(25), // never triggers
        ..Default::default()
    };
    let mut handle = autostart::launch_builtin_autostart(&cfg, None, None, None);
    let t0 = std::time::Instant::now();
    handle.stop();
    assert!(t0.elapsed() < Duration::from_millis(500));
    // Verify real repo autostart directory still has wallpapers & sound script
    let repo_wp = Path::new(env!("CARGO_MANIFEST_DIR")).join("autostart/wallpaper-dark");
    assert!(!list_wallpaper_files(&repo_wp).is_empty());
}
