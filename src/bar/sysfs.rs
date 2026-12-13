//! Linux `/proc` and `/sys` probes and production [`SystemBarDataSource`].

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use chrono::{Datelike, Local, Timelike};

use super::collector::BarDataSource;
use super::pulse::{PulseVolumeClient, parse_pamixer_human};
use super::{BarConfig, CpuSample};

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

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
            "MemTotal:" => {
                mem_total = Some(val);
                if mem_available.is_some() {
                    break;
                }
            }
            "MemAvailable:" => {
                mem_available = Some(val);
                if mem_total.is_some() {
                    break;
                }
            }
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

/// Parse millidegrees Celsius (e.g. `/sys/class/thermal/thermal_zone0/temp`) into integer `°C`.
pub fn parse_cpu_temp_millic(content: &str) -> Option<i32> {
    let raw = content.trim().parse::<i32>().ok()?;
    Some(raw / 1000)
}

/// Read up to `buf.len()` bytes from the beginning of an open file handle into `buf`.
fn read_file_from_start(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    file.seek(SeekFrom::Start(0))?;
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// Read a single-read snapshot from the start of an open procfs/sysfs file without looping to EOF.
fn read_proc_prefix(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    file.seek(SeekFrom::Start(0))?;
    loop {
        match file.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Read a small sysfs ASCII file into a stack buffer and parse `u8`.
fn read_sysfs_u8(path: &Path) -> Option<u8> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 32];
    let n = read_proc_prefix(&mut file, &mut buf).ok()?;
    std::str::from_utf8(&buf[..n])
        .ok()?
        .trim()
        .parse::<u8>()
        .ok()
}

/// Read battery capacities and AC online status from sysfs under `cfg.power_supply_root`.
pub fn read_battery_sysfs(cfg: &BarConfig) -> Option<(u8, bool)> {
    let mut sum = 0u32;
    let mut count = 0u32;
    let mut path = PathBuf::with_capacity(cfg.power_supply_root.as_os_str().len() + 24);
    for bat in &cfg.batteries {
        path.clear();
        path.push(&cfg.power_supply_root);
        path.push(bat);
        path.push("capacity");
        if let Some(val) = read_sysfs_u8(&path) {
            sum += u32::from(val);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let cap = (sum / count) as u8;
    let mut online = false;
    for ac in &cfg.ac_adapters {
        path.clear();
        path.push(&cfg.power_supply_root);
        path.push(ac);
        path.push("online");
        if let Some(val) = read_sysfs_u8(&path) {
            online = val == 1;
            break;
        }
    }
    Some((cap, online))
}

#[derive(Debug, Default)]
struct CachedBatteryHandles {
    root: PathBuf,
    batteries: Vec<String>,
    ac_adapters: Vec<String>,
    bat_files: Vec<File>,
    ac_file: Option<File>,
    initialized: bool,
}

impl CachedBatteryHandles {
    fn matches(&self, cfg: &BarConfig) -> bool {
        self.initialized
            && self.root == cfg.power_supply_root
            && self.batteries == cfg.batteries
            && self.ac_adapters == cfg.ac_adapters
    }

    fn init(&mut self, cfg: &BarConfig) {
        self.root.clone_from(&cfg.power_supply_root);
        self.batteries.clone_from(&cfg.batteries);
        self.ac_adapters.clone_from(&cfg.ac_adapters);
        self.bat_files.clear();
        self.ac_file = None;

        let mut path = PathBuf::with_capacity(cfg.power_supply_root.as_os_str().len() + 24);
        for bat in &cfg.batteries {
            path.clear();
            path.push(&cfg.power_supply_root);
            path.push(bat);
            path.push("capacity");
            if let Ok(f) = File::open(&path) {
                self.bat_files.push(f);
            }
        }
        for ac in &cfg.ac_adapters {
            path.clear();
            path.push(&cfg.power_supply_root);
            path.push(ac);
            path.push("online");
            if let Ok(f) = File::open(&path) {
                self.ac_file = Some(f);
                break;
            }
        }
        self.initialized = true;
    }

    fn read(&mut self, cfg: &BarConfig) -> Option<(u8, bool)> {
        if !self.matches(cfg) {
            self.init(cfg);
        }
        if self.bat_files.is_empty() {
            return None;
        }
        let mut buf = [0u8; 32];
        let mut sum = 0u32;
        let mut count = 0u32;
        let mut needs_reinit = false;
        for f in &mut self.bat_files {
            match read_proc_prefix(f, &mut buf) {
                Ok(n) => {
                    if let Ok(s) = std::str::from_utf8(&buf[..n])
                        && let Ok(val) = s.trim().parse::<u8>()
                    {
                        sum += u32::from(val);
                        count += 1;
                    }
                }
                Err(_) => {
                    needs_reinit = true;
                    break;
                }
            }
        }
        if needs_reinit {
            self.initialized = false;
            return read_battery_sysfs(cfg);
        }
        if count == 0 {
            return None;
        }
        let cap = (sum / count) as u8;
        let online = match self.ac_file.as_mut() {
            Some(f) => match read_proc_prefix(f, &mut buf) {
                Ok(n) => std::str::from_utf8(&buf[..n]).is_ok_and(|s| s.trim() == "1"),
                Err(_) => {
                    self.initialized = false;
                    return read_battery_sysfs(cfg);
                }
            },
            None => false,
        };
        Some((cap, online))
    }
}

/// Production Linux data source reading `/proc/stat`, `/proc/meminfo`, `/sys/class/power_supply`,
/// PulseAudio/PipeWire native socket (with `pamixer --get-volume-human` fallback),
/// `chrono::Local`, and `notify-send` (reaped via [`crate::util::spawn_detached`]).
#[derive(Debug, Default)]
pub struct SystemBarDataSource {
    proc_stat: Option<File>,
    proc_meminfo: Option<File>,
    battery: CachedBatteryHandles,
    pulse: PulseVolumeClient,
}

impl SystemBarDataSource {
    pub fn new() -> Self {
        Self::default()
    }

    fn write_volume_pamixer_fallback(out: &mut String) {
        let output = Command::new("pamixer")
            .arg("--get-volume-human")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success());

        let Some(output) = output else {
            out.push('-');
            return;
        };
        let Ok(text) = std::str::from_utf8(&output.stdout) else {
            out.push('-');
            return;
        };
        match parse_pamixer_human(text) {
            Some((true, _)) => out.push_str("muted"),
            Some((false, vol)) => out.push_str(vol),
            None => out.push('-'),
        }
    }
}

impl BarDataSource for SystemBarDataSource {
    fn read_cpu_sample(&mut self) -> Option<CpuSample> {
        let mut buf = [0u8; 256];
        for _ in 0..2 {
            let file = match self.proc_stat.as_mut() {
                Some(f) => f,
                None => self.proc_stat.insert(File::open("/proc/stat").ok()?),
            };
            if let Ok(n) = read_proc_prefix(file, &mut buf) {
                let slice = &buf[..n];
                let line_end = slice.iter().position(|&b| b == b'\n').unwrap_or(n);
                if let Ok(line) = std::str::from_utf8(&slice[..line_end])
                    && let Some(sample) = parse_proc_stat(line)
                {
                    return Some(sample);
                }
            }
            self.proc_stat = None;
        }
        None
    }

    fn sleep(&mut self, dur: Duration) {
        thread::sleep(dur);
    }

    fn read_ram_used_mb(&mut self) -> Option<u64> {
        let mut fast_buf = [0u8; 512];
        for _ in 0..2 {
            let file = match self.proc_meminfo.as_mut() {
                Some(f) => f,
                None => self.proc_meminfo.insert(File::open("/proc/meminfo").ok()?),
            };
            if let Ok(n) = read_proc_prefix(file, &mut fast_buf)
                && let Ok(text) = std::str::from_utf8(&fast_buf[..n])
                && let Some(mb) = parse_meminfo_used_mb(text)
            {
                return Some(mb);
            }
            // Fallback for older kernels without MemAvailable in the first 512 bytes.
            let mut full_buf = [0u8; 4096];
            if let Ok(n) = read_file_from_start(file, &mut full_buf)
                && let Ok(text) = std::str::from_utf8(&full_buf[..n])
                && let Some(mb) = parse_meminfo_used_mb(text)
            {
                return Some(mb);
            }
            self.proc_meminfo = None;
        }
        None
    }

    fn write_volume(&mut self, out: &mut String) {
        if let Some((muted, pct)) = self.pulse.read_volume() {
            if muted {
                out.push_str("muted");
            } else {
                let _ = write!(out, "{pct}");
            }
            return;
        }
        Self::write_volume_pamixer_fallback(out);
    }

    fn read_volume(&mut self) -> String {
        let mut s = String::with_capacity(8);
        self.write_volume(&mut s);
        s
    }

    fn write_date(&mut self, out: &mut String) {
        let now = Local::now();
        let wd = WEEKDAYS[now.weekday().num_days_from_monday() as usize];
        let _ = write!(
            out,
            "{wd} {:02}/{:02} {:02}:{:02}:{:02}",
            now.day(),
            now.month(),
            now.hour(),
            now.minute(),
            now.second()
        );
    }

    fn read_date(&mut self) -> String {
        let mut s = String::with_capacity(20);
        self.write_date(&mut s);
        s
    }

    fn read_battery(&mut self, cfg: &BarConfig) -> Option<(u8, bool)> {
        self.battery.read(cfg)
    }

    fn notify_low_battery(&mut self, capacity: u8) {
        crate::util::spawn_detached(&[
            "notify-send".to_string(),
            "-u".to_string(),
            "critical".to_string(),
            "Low battery".to_string(),
            format!("Battery is at {capacity}%. Please plug in the charger."),
        ]);
    }
}
