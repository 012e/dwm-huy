//! Native Rust status bar collector embedded directly into `dwm`.

mod collector;
mod pulse;
mod sysfs;

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use self::collector::{BarCollector, BarDataSource, BarWorker};
pub use self::pulse::{
    pa_cvolume_avg_to_percent, parse_pa_server_info_reply, parse_pa_sink_info_reply,
    parse_pamixer_human,
};
pub use self::sysfs::{
    SystemBarDataSource, compute_cpu_percent, parse_cpu_temp_millic, parse_meminfo_used_mb,
    parse_proc_stat, read_battery_sysfs,
};

/// Raw aggregate CPU jiffies snapshot from `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuSample {
    pub total: u64,
    pub idle: u64,
}

/// Configuration for the status bar collector and update loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarConfig {
    /// Update interval between full system stats refreshes (CPU, RAM, volume, battery; default: 5s).
    pub interval: Duration,
    /// Update interval for the clock/time segment only (default: 1s).
    pub time_interval: Duration,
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
            time_interval: Duration::from_secs(1),
            batteries: vec!["BAT0".to_string()],
            ac_adapters: vec!["ADP0".to_string(), "AC".to_string()],
            power_supply_root: PathBuf::from("/sys/class/power_supply"),
            low_battery_threshold: 10,
            initial_cpu_sample_delay: Duration::from_millis(150),
        }
    }
}

/// Condvar-backed stop signal enabling zero-wakeup sleeping and instant shutdown.
#[derive(Debug, Default)]
pub struct StopSignal {
    stopped: AtomicBool,
    mu: Mutex<bool>,
    cv: Condvar,
}

impl StopSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal all waiters to stop immediately.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut guard) = self.mu.lock() {
            *guard = true;
            self.cv.notify_all();
        }
    }

    /// Return `true` if [`StopSignal::stop`] has been called.
    #[inline]
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Sleep for up to `dur` without periodic wakeups, returning `true` if stopped.
    pub fn wait_timeout(&self, dur: Duration) -> bool {
        if self.is_stopped() {
            return true;
        }
        if dur.is_zero() {
            return false;
        }
        let Ok(guard) = self.mu.lock() else {
            return self.is_stopped();
        };
        let (guard, _) = self
            .cv
            .wait_timeout_while(guard, dur, |stopped| !*stopped)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

/// Write CPU percentage matching `dwmbar` (e.g. `12.3%`) directly into `out` using integer
/// arithmetic (avoiding float-to-decimal Dragon4 formatter overhead).
pub fn write_cpu_percent(out: &mut String, pct: f64) {
    let clamped = pct.clamp(0.0, 100.0);
    let tenths = (clamped * 10.0 + 0.5) as u32;
    let tenths = tenths.min(1000);
    let _ = write!(out, "{}.{}%", tenths / 10, tenths % 10);
}

/// Format CPU percentage matching `dwmbar` (e.g. `12.3%`).
pub fn format_cpu_percent(pct: f64) -> String {
    let mut s = String::with_capacity(6);
    write_cpu_percent(&mut s, pct);
    s
}

/// Format used RAM in MiB matching `dwmbar` (e.g. `4399MB`).
pub fn format_ram_mb(used_mb: u64) -> String {
    let mut s = String::with_capacity(10);
    let _ = write!(s, "{used_mb}MB");
    s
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
    let mut s = String::with_capacity(4);
    if ac_online {
        s.push('C');
    }
    let _ = write!(s, "{capacity}");
    s
}

/// Format the complete status bar string matching `autostart/dwmbar`:
/// `"| <cpu> <ram> | <vol> | <date> | <bat> |"`.
pub fn format_bar_status(cpu: &str, ram: &str, vol: &str, date: &str, bat: &str) -> String {
    let mut s =
        String::with_capacity(cpu.len() + ram.len() + vol.len() + date.len() + bat.len() + 14);
    let _ = write!(s, "| {cpu} {ram} | {vol} | {date} | {bat} |");
    s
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

/// Compute the sleep duration until the next bar tick, aligning 1-second time ticks to the
/// wall-clock second boundary so seconds advance smoothly without drift or skipped ticks.
pub fn duration_until_next_tick(time_interval: Duration, stats_interval: Duration) -> Duration {
    let step = time_interval
        .min(stats_interval)
        .max(Duration::from_millis(1));
    if step == Duration::from_secs(1)
        && let Ok(since_epoch) = SystemTime::now().duration_since(UNIX_EPOCH)
    {
        let rem_ns = 1_000_000_000u32.saturating_sub(since_epoch.subsec_nanos());
        return Duration::from_nanos(if rem_ns == 0 {
            1_000_000_000
        } else {
            u64::from(rem_ns)
        });
    }
    step
}
