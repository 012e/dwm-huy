//! Native Rust status bar collector & X11 root-name updater (port of `autostart/dwmbar`).

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use chrono::Local;
use x11::xlib;

/// Raw aggregate CPU jiffies snapshot from `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuSample {
    pub total: u64,
    pub idle: u64,
}

/// Configuration for the status bar collector and update loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarConfig {
    /// Update interval between ticks (default: 5 seconds).
    pub interval: Duration,
    /// Directory checked for `dwmbar-queue*` pause/lock files (default: `/tmp`).
    pub queue_dir: PathBuf,
    /// Power supply battery directory names under `power_supply_root` (default: `["BAT0"]`).
    pub batteries: Vec<String>,
    /// Candidate AC adapter directory names checked in order (default: `["ADP0", "AC"]`).
    pub ac_adapters: Vec<String>,
    /// Root sysfs path for power supplies (default: `/sys/class/power_supply`).
    pub power_supply_root: PathBuf,
    /// Battery percentage strictly below which a critical notification is sent (default: `10`).
    pub low_battery_threshold: u8,
    /// Initial sampling window when computing the first CPU reading (default: 150ms).
    pub initial_cpu_sample_delay: Duration,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(5),
            queue_dir: PathBuf::from("/tmp"),
            batteries: vec!["BAT0".to_string()],
            ac_adapters: vec!["ADP0".to_string(), "AC".to_string()],
            power_supply_root: PathBuf::from("/sys/class/power_supply"),
            low_battery_threshold: 10,
            initial_cpu_sample_delay: Duration::from_millis(150),
        }
    }
}

/// Parse the aggregate `cpu ` line from `/proc/stat`.
pub fn parse_proc_stat(content: &str) -> Option<CpuSample> {
    let line = content.lines().find(|l| l.starts_with("cpu "))?;
    let mut nums = line
        .split_whitespace()
        .skip(1)
        .filter_map(|tok| tok.parse::<u64>().ok());

    let user = nums.next()?;
    let nice = nums.next()?;
    let system = nums.next()?;
    let idle = nums.next()?;
    let iowait = nums.next().unwrap_or(0);
    let irq = nums.next().unwrap_or(0);
    let softirq = nums.next().unwrap_or(0);
    let steal = nums.next().unwrap_or(0);

    let idle_all = idle.saturating_add(iowait);
    let total = user
        .saturating_add(nice)
        .saturating_add(system)
        .saturating_add(idle_all)
        .saturating_add(irq)
        .saturating_add(softirq)
        .saturating_add(steal);

    Some(CpuSample {
        total,
        idle: idle_all,
    })
}

/// Compute active CPU usage percentage `[0.0, 100.0]` from two consecutive `/proc/stat` snapshots.
pub fn compute_cpu_percent(prev: CpuSample, curr: CpuSample) -> f64 {
    let total_diff = curr.total.saturating_sub(prev.total);
    let idle_diff = curr.idle.saturating_sub(prev.idle);
    if total_diff == 0 {
        return 0.0;
    }
    let active = total_diff.saturating_sub(idle_diff);
    ((active as f64 / total_diff as f64) * 100.0).clamp(0.0, 100.0)
}

/// Format CPU percentage matching `dwmbar` (e.g. `12.3%`).
pub fn format_cpu_percent(pct: f64) -> String {
    format!("{:.1}%", pct.clamp(0.0, 100.0))
}

/// Parse used RAM in MiB from `/proc/meminfo`, matching `free -m` (`MemTotal - MemAvailable`,
/// falling back to `MemTotal - MemFree - Buffers - Cached - SReclaimable`).
pub fn parse_meminfo_used_mb(content: &str) -> Option<u64> {
    let mut mem_total = None;
    let mut mem_available = None;
    let mut mem_free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    let mut sreclaimable = 0u64;

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        match key {
            "MemTotal:" => mem_total = Some(val),
            "MemAvailable:" => mem_available = Some(val),
            "MemFree:" => mem_free = val,
            "Buffers:" => buffers = val,
            "Cached:" => cached = val,
            "SReclaimable:" => sreclaimable = val,
            _ => {}
        }
    }

    let total = mem_total?;
    let used_kb = match mem_available {
        Some(avail) => total.saturating_sub(avail),
        None => total
            .saturating_sub(mem_free)
            .saturating_sub(buffers)
            .saturating_sub(cached)
            .saturating_sub(sreclaimable),
    };
    Some(used_kb / 1024)
}

/// Format used RAM in MiB matching `dwmbar` (e.g. `4399MB`).
pub fn format_ram_mb(used_mb: u64) -> String {
    format!("{used_mb}MB")
}

/// Parse millidegrees Celsius (e.g. `/sys/class/thermal/thermal_zone0/temp`) into integer `°C`.
pub fn parse_cpu_temp_millic(content: &str) -> Option<i32> {
    let raw = content.trim().parse::<i32>().ok()?;
    Some(raw / 1000)
}

/// Format volume segment matching `dwmbar`: `"muted"` if muted, else volume string.
pub fn format_volume(muted: bool, vol: &str) -> String {
    if muted {
        "muted".to_string()
    } else {
        vol.trim().to_string()
    }
}

/// Average battery capacities across one or more cells.
pub fn average_battery_capacity(capacities: &[u8]) -> Option<u8> {
    if capacities.is_empty() {
        return None;
    }
    let sum: u32 = capacities.iter().map(|&c| u32::from(c)).sum();
    Some((sum / capacities.len() as u32) as u8)
}

/// Whether a low-battery critical alert should fire.
#[inline]
pub const fn should_warn_low_battery(capacity: u8, ac_online: bool, threshold: u8) -> bool {
    !ac_online && capacity < threshold
}

/// Format battery segment matching `dwmbar` (`"C85"` when charging/online, `"85"` otherwise).
pub fn format_battery(capacity: u8, ac_online: bool) -> String {
    if ac_online {
        format!("C{capacity}")
    } else {
        capacity.to_string()
    }
}

/// Format the complete status bar string matching `autostart/dwmbar`:
/// `"| <cpu> <ram> | <vol> | <date> | <bat> |"`.
pub fn format_bar_status(cpu: &str, ram: &str, vol: &str, date: &str, bat: &str) -> String {
    format!("| {cpu} {ram} | {vol} | {date} | {bat} |")
}

/// Return `true` if `dir` contains any entry whose name starts with `"dwmbar-queue"`.
pub fn has_queue_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with("dwmbar-queue"))
}

/// Read battery capacities and AC online status from sysfs under `cfg.power_supply_root`.
pub fn read_battery_sysfs(cfg: &BarConfig) -> Option<(u8, bool)> {
    let mut caps = Vec::new();
    for bat in &cfg.batteries {
        let cap_path = cfg.power_supply_root.join(bat).join("capacity");
        if let Ok(raw) = fs::read_to_string(&cap_path)
            && let Ok(val) = raw.trim().parse::<u8>()
        {
            caps.push(val);
        }
    }
    let cap = average_battery_capacity(&caps)?;
    let mut online = false;
    for ac in &cfg.ac_adapters {
        let online_path = cfg.power_supply_root.join(ac).join("online");
        if let Ok(raw) = fs::read_to_string(&online_path) {
            online = raw.trim() == "1";
            break;
        }
    }
    Some((cap, online))
}

/// Abstraction over OS/hardware probes used by [`BarCollector`] so bar rendering is 100% unit-testable.
pub trait BarDataSource {
    fn read_cpu_sample(&mut self) -> Option<CpuSample>;
    fn sleep(&mut self, dur: Duration);
    fn read_ram_used_mb(&mut self) -> Option<u64>;
    fn read_volume(&mut self) -> String;
    fn read_date(&mut self) -> String;
    fn read_battery(&mut self, cfg: &BarConfig) -> Option<(u8, bool)>;
    fn notify_low_battery(&mut self, capacity: u8);
}

/// Production Linux data source reading `/proc/stat`, `/proc/meminfo`, `/sys/class/power_supply`,
/// `pamixer`, `chrono::Local`, and `notify-send`.
#[derive(Debug, Default)]
pub struct SystemBarDataSource;

impl BarDataSource for SystemBarDataSource {
    fn read_cpu_sample(&mut self) -> Option<CpuSample> {
        let content = fs::read_to_string("/proc/stat").ok()?;
        parse_proc_stat(&content)
    }

    fn sleep(&mut self, dur: Duration) {
        thread::sleep(dur);
    }

    fn read_ram_used_mb(&mut self) -> Option<u64> {
        let content = fs::read_to_string("/proc/meminfo").ok()?;
        parse_meminfo_used_mb(&content)
    }

    fn read_volume(&mut self) -> String {
        let muted = Command::new("pamixer")
            .arg("--get-mute")
            .stderr(Stdio::null())
            .output()
            .ok()
            .is_some_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true"
            });
        if muted {
            return format_volume(true, "");
        }
        let vol = Command::new("pamixer")
            .arg("--get-volume")
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "-".to_string());
        format_volume(false, &vol)
    }

    fn read_date(&mut self) -> String {
        Local::now().format("%a %d/%m %T").to_string()
    }

    fn read_battery(&mut self, cfg: &BarConfig) -> Option<(u8, bool)> {
        read_battery_sysfs(cfg)
    }

    fn notify_low_battery(&mut self, capacity: u8) {
        let _ = Command::new("notify-send")
            .args([
                "-u",
                "critical",
                "Low battery",
                &format!("Battery is at {capacity}%. Please plug in the charger."),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// Stateful status bar collector maintaining the previous CPU sample across ticks.
pub struct BarCollector<D: BarDataSource> {
    cfg: BarConfig,
    source: D,
    prev_cpu: Option<CpuSample>,
}

impl<D: BarDataSource> BarCollector<D> {
    pub fn new(cfg: BarConfig, source: D) -> Self {
        Self {
            cfg,
            source,
            prev_cpu: None,
        }
    }

    pub fn source(&self) -> &D {
        &self.source
    }

    /// Collect all status bar segments and return the formatted bar string.
    pub fn collect(&mut self) -> String {
        let cpu = match (self.prev_cpu, self.source.read_cpu_sample()) {
            (Some(prev), Some(curr)) => {
                self.prev_cpu = Some(curr);
                format_cpu_percent(compute_cpu_percent(prev, curr))
            }
            (None, Some(first)) => {
                if !self.cfg.initial_cpu_sample_delay.is_zero() {
                    self.source.sleep(self.cfg.initial_cpu_sample_delay);
                }
                if let Some(second) = self.source.read_cpu_sample() {
                    self.prev_cpu = Some(second);
                    format_cpu_percent(compute_cpu_percent(first, second))
                } else {
                    self.prev_cpu = Some(first);
                    format_cpu_percent(0.0)
                }
            }
            (_, None) => "-".to_string(),
        };

        let ram = self
            .source
            .read_ram_used_mb()
            .map(format_ram_mb)
            .unwrap_or_else(|| "-".to_string());

        let vol = self.source.read_volume();
        let date = self.source.read_date();

        let bat = match self.source.read_battery(&self.cfg) {
            Some((cap, online)) => {
                if should_warn_low_battery(cap, online, self.cfg.low_battery_threshold) {
                    self.source.notify_low_battery(cap);
                }
                format_battery(cap, online)
            }
            None => "-".to_string(),
        };

        format_bar_status(&cpu, &ram, &vol, &date, &bat)
    }

    /// Collect and return `Some(bar)` unless `/tmp/dwmbar-queue*` pause files are present.
    pub fn collect_if_not_queued(&mut self) -> Option<String> {
        if has_queue_files(&self.cfg.queue_dir) {
            None
        } else {
            Some(self.collect())
        }
    }
}

/// Lightweight Xlib connection dedicated to setting `XA_WM_NAME` on the X11 root window.
pub struct RootNameWriter {
    dpy: *mut xlib::Display,
    root: xlib::Window,
}

impl RootNameWriter {
    /// Open an X11 display connection for setting the root window name.
    pub fn connect(display_name: Option<&str>) -> Option<Self> {
        let cname = display_name.and_then(|s| {
            if s.is_empty() {
                None
            } else {
                CString::new(s).ok()
            }
        });
        // SAFETY: Standard Xlib open/root query; closed in Drop.
        unsafe {
            let dpy = xlib::XOpenDisplay(cname.as_ref().map_or(ptr::null(), |c| c.as_ptr()));
            if dpy.is_null() {
                return None;
            }
            let fd = xlib::XConnectionNumber(dpy);
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
            let screen = xlib::XDefaultScreen(dpy);
            let root = xlib::XRootWindow(dpy, screen);
            Some(Self { dpy, root })
        }
    }

    /// Update the X11 root window `WM_NAME` property (`xsetroot -name`).
    pub fn set_name(&self, text: &str) {
        let sanitized = text.replace('\0', "");
        let Ok(cname) = CString::new(sanitized) else {
            return;
        };
        // SAFETY: `self.dpy` is valid and open.
        unsafe {
            xlib::XStoreName(self.dpy, self.root, cname.as_ptr());
            xlib::XSync(self.dpy, xlib::False);
        }
    }
}

impl Drop for RootNameWriter {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: `self.dpy` was opened in `connect`.
            unsafe {
                xlib::XCloseDisplay(self.dpy);
            }
        }
    }
}

/// Sleep up to `dur` while checking `stop` every 100ms for prompt shutdown.
pub fn interruptible_sleep(dur: Duration, stop: &AtomicBool) {
    let slice = Duration::from_millis(100);
    let mut remaining = dur;
    while !remaining.is_zero() && !stop.load(Ordering::Relaxed) {
        let step = remaining.min(slice);
        thread::sleep(step);
        remaining = remaining.saturating_sub(step);
    }
}

/// Run the continuous status bar update loop until `stop` becomes `true`.
pub fn run_bar_loop(display_name: Option<String>, cfg: BarConfig, stop: Arc<AtomicBool>) {
    let Some(writer) = RootNameWriter::connect(display_name.as_deref()) else {
        return;
    };
    let interval = cfg.interval;
    let mut collector = BarCollector::new(cfg, SystemBarDataSource);

    while !stop.load(Ordering::Relaxed) {
        if let Some(status) = collector.collect_if_not_queued() {
            writer.set_name(&status);
        }
        interruptible_sleep(interval, &stop);
    }
}
