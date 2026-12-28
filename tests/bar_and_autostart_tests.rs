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
    list_wallpaper_files, pick_random_wallpaper, run_chained_command,
};
use dwm::bar::{
    BarCollector, BarConfig, BarDataSource, CpuSample, StopSignal, SystemBarDataSource,
    average_battery_capacity, compute_cpu_percent, format_bar_status, format_battery,
    format_cpu_percent, format_ram_mb, format_volume, interruptible_sleep,
    pa_cvolume_avg_to_percent, parse_cpu_temp_millic, parse_meminfo_used_mb,
    parse_pa_server_info_reply, parse_pa_sink_info_reply, parse_pamixer_human, parse_proc_stat,
    read_battery_sysfs, should_warn_low_battery, write_cpu_percent,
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
        compute_cpu_percent(
            s2,
            CpuSample {
                total: 50,
                idle: 40
            }
        ),
        0.0
    );

    // Minimal 4-field cpu line & malformed inputs
    let short = parse_proc_stat("cpu  10 20 30 40\n").unwrap();
    assert_eq!(
        short,
        CpuSample {
            total: 100,
            idle: 40
        }
    );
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
fn sysfs_battery_detection() {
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
fn bar_collector_multi_tick_and_low_battery() {
    let cfg = BarConfig {
        initial_cpu_sample_delay: Duration::from_millis(50),
        low_battery_threshold: 10,
        ..Default::default()
    };
    let source = MockBarSource {
        cpu_samples: VecDeque::from([
            Some(CpuSample {
                total: 1000,
                idle: 900,
            }),
            Some(CpuSample {
                total: 1100,
                idle: 950,
            }), // 50% on first tick
            Some(CpuSample {
                total: 1300,
                idle: 1130,
            }), // 10% on second tick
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
    let bar1 = collector.collect();
    assert_eq!(bar1, "| 50.0% 3200MB | muted | Wed 25/11 00:15:00 | 8 |");
    assert_eq!(collector.source().slept, vec![Duration::from_millis(50)]);
    assert_eq!(collector.source().low_battery_alerts, vec![8]);

    // Tick 2 reuses previous CPU sample without sleeping; low-battery alert is latched
    let bar2 = collector.collect();
    assert_eq!(bar2, "| 10.0% 3200MB | muted | Wed 25/11 00:15:00 | 8 |");
    assert_eq!(collector.source().slept.len(), 1);
    assert_eq!(collector.source().low_battery_alerts, vec![8]);

    // Plugging in charger resets the low-battery latch; unplugging below threshold alerts again
    collector.source_mut().battery = Some((8, true));
    let _ = collector.collect();
    assert_eq!(collector.source().low_battery_alerts, vec![8]);

    collector.source_mut().battery = Some((7, false));
    let _ = collector.collect();
    assert_eq!(collector.source().low_battery_alerts, vec![8, 7]);
}

#[test]
fn interruptible_sleep_stops_early_when_flag_set() {
    let stop = Arc::new(AtomicBool::new(true));
    let t0 = std::time::Instant::now();
    interruptible_sleep(Duration::from_secs(10), &stop);
    assert!(t0.elapsed() < Duration::from_millis(100));
}

#[test]
fn stop_signal_wakes_waiter_immediately() {
    let sig = Arc::new(StopSignal::new());
    let sig_clone = Arc::clone(&sig);
    let handle = std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let stopped = sig_clone.wait_timeout(Duration::from_secs(30));
        (stopped, t0.elapsed())
    });
    std::thread::sleep(Duration::from_millis(20));
    sig.stop();
    let (stopped, elapsed) = handle.join().unwrap();
    assert!(stopped);
    assert!(elapsed < Duration::from_millis(250));
}

#[test]
fn pulseaudio_wire_parsers_and_pamixer_human() {
    // pamixer --get-volume-human parsing
    assert_eq!(parse_pamixer_human("muted\n"), Some((true, "")));
    assert_eq!(parse_pamixer_human("50%\n"), Some((false, "50")));
    assert_eq!(parse_pamixer_human(" 125% "), Some((false, "125")));
    assert_eq!(parse_pamixer_human("0%"), Some((false, "0")));
    assert_eq!(parse_pamixer_human(""), None);

    // cvolume average -> percent rounding
    assert_eq!(pa_cvolume_avg_to_percent(0, 2), 0);
    assert_eq!(pa_cvolume_avg_to_percent(65536, 2), 50); // 32768 avg -> 50%
    assert_eq!(pa_cvolume_avg_to_percent(131072, 2), 100); // 65536 avg -> 100%
    assert_eq!(pa_cvolume_avg_to_percent(196608, 2), 150);
    assert_eq!(pa_cvolume_avg_to_percent(65536, 0), 0);

    // Build synthetic GET_SINK_INFO reply body
    let mut body = Vec::new();
    body.push(b'L');
    body.extend_from_slice(&56u32.to_be_bytes()); // index
    body.push(b't');
    body.extend_from_slice(b"default_sink\0"); // name
    body.push(b't');
    body.extend_from_slice(b"Headset\0"); // description
    body.push(b'a');
    body.extend_from_slice(&[3, 2, 0, 0, 0xbb, 0x80]); // sample_spec (6 bytes)
    body.push(b'm');
    body.extend_from_slice(&[2, 1, 2]); // channel_map (2 channels)
    body.push(b'L');
    body.extend_from_slice(&0u32.to_be_bytes()); // owner_module
    body.push(b'v');
    body.push(2); // 2 channels
    body.extend_from_slice(&32768u32.to_be_bytes());
    body.extend_from_slice(&32768u32.to_be_bytes());
    body.push(b'0'); // unmuted
    assert_eq!(parse_pa_sink_info_reply(&body), Some((false, 50)));

    // Muted variant
    *body.last_mut().unwrap() = b'1';
    assert_eq!(parse_pa_sink_info_reply(&body), Some((true, 50)));

    // Truncated body fails cleanly
    assert_eq!(parse_pa_sink_info_reply(&body[..10]), None);

    // Build synthetic GET_SERVER_INFO reply body
    let mut srv = Vec::new();
    for s in [b"PulseAudio\0".as_slice(), b"15.0\0", b"user\0", b"host\0"] {
        srv.push(b't');
        srv.extend_from_slice(s);
    }
    srv.push(b'a');
    srv.extend_from_slice(&[3, 2, 0, 0, 0xbb, 0x80]);
    srv.push(b't');
    srv.extend_from_slice(b"alsa_output.test\0");
    assert_eq!(
        parse_pa_server_info_reply(&srv),
        Some("alsa_output.test".to_string())
    );
}

#[test]
fn cpu_percent_integer_formatting_and_buffer_reuse() {
    assert_eq!(format_cpu_percent(0.0), "0.0%");
    assert_eq!(format_cpu_percent(12.34), "12.3%");
    assert_eq!(format_cpu_percent(12.36), "12.4%");
    assert_eq!(format_cpu_percent(99.96), "100.0%");
    assert_eq!(format_cpu_percent(100.0), "100.0%");
    assert_eq!(format_cpu_percent(-5.0), "0.0%");
    assert_eq!(format_cpu_percent(150.0), "100.0%");

    let mut out = String::with_capacity(64);
    write_cpu_percent(&mut out, 7.5);
    assert_eq!(out, "7.5%");

    // SystemBarDataSource reads procfs & formats date consistently
    let mut sys = SystemBarDataSource::new();
    assert!(sys.read_cpu_sample().is_some());
    assert!(sys.read_ram_used_mb().is_some());
    let date = sys.read_date();
    assert_eq!(date.len(), 18, "unexpected date format: {date:?}");
}

struct CountingBarSource {
    cpu_reads: usize,
    ram_reads: usize,
    vol_reads: usize,
    bat_reads: usize,
    date_reads: usize,
    cpu_samples: VecDeque<CpuSample>,
    ram_mb: u64,
    volume: String,
    battery: (u8, bool),
}

impl BarDataSource for CountingBarSource {
    fn read_cpu_sample(&mut self) -> Option<CpuSample> {
        self.cpu_reads += 1;
        self.cpu_samples.pop_front()
    }

    fn sleep(&mut self, _dur: Duration) {}

    fn read_ram_used_mb(&mut self) -> Option<u64> {
        self.ram_reads += 1;
        Some(self.ram_mb)
    }

    fn read_volume(&mut self) -> String {
        self.vol_reads += 1;
        self.volume.clone()
    }

    fn read_date(&mut self) -> String {
        self.date_reads += 1;
        format!("Wed 25/11 01:00:{:02}", self.date_reads)
    }

    fn read_battery(&mut self, _cfg: &BarConfig) -> Option<(u8, bool)> {
        self.bat_reads += 1;
        Some(self.battery)
    }

    fn notify_low_battery(&mut self, _capacity: u8) {}
}

#[test]
fn scheduled_ticks_refresh_only_time_every_second_and_stats_every_interval() {
    let cfg = BarConfig {
        interval: Duration::from_secs(5),
        time_interval: Duration::from_secs(1),
        initial_cpu_sample_delay: Duration::ZERO,
        ..Default::default()
    };
    let source = CountingBarSource {
        cpu_reads: 0,
        ram_reads: 0,
        vol_reads: 0,
        bat_reads: 0,
        date_reads: 0,
        cpu_samples: VecDeque::from([
            CpuSample {
                total: 1000,
                idle: 900,
            },
            CpuSample {
                total: 1100,
                idle: 950,
            }, // 50.0% at t=0
            CpuSample {
                total: 1300,
                idle: 1130,
            }, // 10.0% at t=5s
        ]),
        ram_mb: 4000,
        volume: "50".to_string(),
        battery: (90, true),
    };

    let mut collector = BarCollector::new(cfg, source);
    let t0 = std::time::Instant::now();

    // t = 0s: full stats + time
    assert_eq!(
        collector.collect_scheduled(t0),
        "| 50.0% 4000MB | 50 | Wed 25/11 01:00:01 | C90 |"
    );
    assert_eq!(collector.source().cpu_reads, 2);
    assert_eq!(collector.source().ram_reads, 1);
    assert_eq!(collector.source().vol_reads, 1);
    assert_eq!(collector.source().bat_reads, 1);
    assert_eq!(collector.source().date_reads, 1);

    // t = 1s, 2s, 3s, 4s: ONLY time refreshes; zero stat probes!
    for sec in 1..=4 {
        let bar = collector.collect_scheduled(t0 + Duration::from_secs(sec));
        assert_eq!(
            bar,
            format!(
                "| 50.0% 4000MB | 50 | Wed 25/11 01:00:{:02} | C90 |",
                sec + 1
            )
        );
    }
    assert_eq!(collector.source().cpu_reads, 2);
    assert_eq!(collector.source().ram_reads, 1);
    assert_eq!(collector.source().vol_reads, 1);
    assert_eq!(collector.source().bat_reads, 1);
    assert_eq!(collector.source().date_reads, 5);

    // t = 5s: full stats refresh again + time
    assert_eq!(
        collector.collect_scheduled(t0 + Duration::from_secs(5)),
        "| 10.0% 4000MB | 50 | Wed 25/11 01:00:06 | C90 |"
    );
    assert_eq!(collector.source().cpu_reads, 3);
    assert_eq!(collector.source().ram_reads, 2);
    assert_eq!(collector.source().vol_reads, 2);
    assert_eq!(collector.source().bat_reads, 2);
    assert_eq!(collector.source().date_reads, 6);
}

#[test]
fn nonblocking_prime_and_wm_builtin_bar_worker() {
    use dwm::config::Config;
    use dwm::wm::WindowManager;
    use dwm::x11::mock::MockBackend;

    let cfg = Config::default();
    let backend = MockBackend::new(1920, 1080);
    let mut wm = WindowManager::new(backend, cfg);

    let bar_cfg = BarConfig {
        initial_cpu_sample_delay: Duration::from_millis(150),
        ..Default::default()
    };
    let t0 = std::time::Instant::now();
    wm.enable_builtin_bar(bar_cfg);
    // Starting the background bar worker must be non-blocking
    assert!(t0.elapsed() < Duration::from_millis(80));

    // Wait briefly for the background worker to publish its initial status line
    let mut updated = false;
    for _ in 0..100 {
        if wm.poll_builtin_bar() {
            updated = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(updated, "background bar worker should publish status text");
    assert!(
        wm.stext.starts_with("| ")
            && wm.stext.ends_with(" |")
            && wm.stext.matches('|').count() == 5
    );
    wm.cleanup();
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
    assert!(!cfg.immediate_cmds.contains(&vec!["remapkey".into()]));
    assert!(cfg.immediate_cmds.contains(&vec![
        "xset".into(),
        "dpms".into(),
        "0".into(),
        "0".into(),
        "300".into()
    ]));
    assert!(cfg.immediate_cmds.contains(&vec![
        "conf".into(),
        "input".into(),
        "keyboard".into(),
        "repeat".into(),
        "set".into(),
        "150".into(),
        "40".into(),
    ]));
    assert!(cfg.immediate_cmds.contains(&vec!["firefox".into()]));
    assert_eq!(
        cfg.chained_cmds,
        vec![(
            vec![
                "conf".into(),
                "input".into(),
                "keyboard".into(),
                "options".into(),
                "set".into(),
                "caps:swapescape".into(),
                "altwin:swap_lalt_lwin".into(),
            ],
            vec!["ibus-daemon".into(), "-rdx".into()]
        )]
    );
    assert!(cfg.delayed_cmds.contains(&vec!["copyq".into()]));
    assert!(cfg.delayed_cmds.contains(&vec!["dunst".into()]));
    assert!(
        cfg.delayed_cmds
            .contains(&vec!["picom".into(), "--backend=glx".into()])
    );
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
fn chained_commands_logic() {
    let first_cmd = vec![
        "conf".to_string(),
        "input".to_string(),
        "keyboard".to_string(),
        "options".to_string(),
        "set".to_string(),
        "caps:swapescape".to_string(),
        "altwin:swap_lalt_lwin".to_string(),
    ];
    let second_cmd = vec!["ibus-daemon".to_string(), "-rdx".to_string()];

    // First succeeds -> second is spawned detached
    let mut runner_ok = MockRunner {
        wait_results: VecDeque::from([true]),
        waited: Vec::new(),
        detached: Vec::new(),
    };
    run_chained_command(&mut runner_ok, &first_cmd, &second_cmd);
    assert_eq!(runner_ok.waited, vec![first_cmd.clone()]);
    assert_eq!(runner_ok.detached, vec![second_cmd.clone()]);

    // First fails -> second is NOT spawned
    let mut runner_fail = MockRunner {
        wait_results: VecDeque::from([false]),
        waited: Vec::new(),
        detached: Vec::new(),
    };
    run_chained_command(&mut runner_fail, &first_cmd, &second_cmd);
    assert_eq!(runner_fail.waited, vec![first_cmd]);
    assert!(runner_fail.detached.is_empty());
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
        ..Default::default()
    };
    let mut handle = autostart::launch_builtin_autostart(&cfg, None, None);
    let t0 = std::time::Instant::now();
    handle.stop();
    assert!(t0.elapsed() < Duration::from_millis(500));
    // Verify real repo autostart directory still has wallpapers & sound script
    let repo_wp = Path::new(env!("CARGO_MANIFEST_DIR")).join("autostart/wallpaper-dark");
    assert!(!list_wallpaper_files(&repo_wp).is_empty());
}
