//! Synchronous [`BarCollector`] state machine and background [`BarWorker`] thread.

use std::fmt::Write as _;
use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::sysfs::{SystemBarDataSource, compute_cpu_percent};
use super::{
    BarConfig, CpuSample, StopSignal, duration_until_next_tick, should_warn_low_battery,
    write_cpu_percent,
};

/// Abstraction over OS/hardware probes used by [`BarCollector`] so bar rendering is 100% unit-testable.
pub trait BarDataSource {
    fn read_cpu_sample(&mut self) -> Option<CpuSample>;
    fn sleep(&mut self, dur: Duration);
    fn read_ram_used_mb(&mut self) -> Option<u64>;
    fn read_volume(&mut self) -> String;
    fn read_date(&mut self) -> String;
    fn read_battery(&mut self, cfg: &BarConfig) -> Option<(u8, bool)>;
    fn notify_low_battery(&mut self, capacity: u8);

    /// Write the formatted volume directly into `out` (avoids an extra allocation when overridden).
    fn write_volume(&mut self, out: &mut String) {
        out.push_str(&self.read_volume());
    }

    /// Write the formatted date directly into `out` (avoids an extra allocation when overridden).
    fn write_date(&mut self, out: &mut String) {
        out.push_str(&self.read_date());
    }
}

/// Tolerance window so wall-clock-aligned 1s ticks hit exact `interval` boundaries without drifting.
const STATS_SCHEDULE_LEAD: Duration = Duration::from_millis(25);

/// Stateful status bar collector maintaining the previous CPU sample and cached non-time segments.
pub struct BarCollector<D: BarDataSource> {
    cfg: BarConfig,
    source: D,
    prev_cpu: Option<CpuSample>,
    primed: bool,
    low_battery_warned: bool,
    cached_prefix: String,
    cached_suffix: String,
    has_stats: bool,
    next_stats_at: Option<Instant>,
}

impl<D: BarDataSource> BarCollector<D> {
    pub fn new(cfg: BarConfig, source: D) -> Self {
        Self {
            cfg,
            source,
            prev_cpu: None,
            primed: false,
            low_battery_warned: false,
            cached_prefix: String::with_capacity(40),
            cached_suffix: String::with_capacity(12),
            has_stats: false,
            next_stats_at: None,
        }
    }

    pub fn source(&self) -> &D {
        &self.source
    }

    pub fn source_mut(&mut self) -> &mut D {
        &mut self.source
    }

    /// Refresh non-time stats (CPU, RAM, volume, battery) into the cached prefix/suffix buffers.
    fn refresh_stats(&mut self) {
        self.cached_prefix.clear();
        self.cached_prefix.push_str("| ");

        // CPU
        match (self.prev_cpu, self.source.read_cpu_sample()) {
            (Some(prev), Some(curr)) => {
                self.prev_cpu = Some(curr);
                write_cpu_percent(&mut self.cached_prefix, compute_cpu_percent(prev, curr));
            }
            (None, Some(first)) => {
                if !self.primed && !self.cfg.initial_cpu_sample_delay.is_zero() {
                    self.source.sleep(self.cfg.initial_cpu_sample_delay);
                }
                if let Some(second) = self.source.read_cpu_sample() {
                    self.prev_cpu = Some(second);
                    write_cpu_percent(&mut self.cached_prefix, compute_cpu_percent(first, second));
                } else {
                    self.prev_cpu = Some(first);
                    write_cpu_percent(&mut self.cached_prefix, 0.0);
                }
            }
            (_, None) => self.cached_prefix.push('-'),
        }

        self.cached_prefix.push(' ');

        // RAM
        match self.source.read_ram_used_mb() {
            Some(used_mb) => {
                let _ = write!(self.cached_prefix, "{used_mb}MB");
            }
            None => self.cached_prefix.push('-'),
        }

        self.cached_prefix.push_str(" | ");

        // Volume
        self.source.write_volume(&mut self.cached_prefix);

        self.cached_prefix.push_str(" | ");

        // Battery (with low-battery alert latching per discharge cycle)
        self.cached_suffix.clear();
        self.cached_suffix.push_str(" | ");
        match self.source.read_battery(&self.cfg) {
            Some((cap, online)) => {
                if should_warn_low_battery(cap, online, self.cfg.low_battery_threshold) {
                    if !self.low_battery_warned {
                        self.source.notify_low_battery(cap);
                        self.low_battery_warned = true;
                    }
                } else {
                    self.low_battery_warned = false;
                }
                if online {
                    self.cached_suffix.push('C');
                }
                let _ = write!(self.cached_suffix, "{cap}");
            }
            None => {
                self.low_battery_warned = false;
                self.cached_suffix.push('-');
            }
        }
        self.cached_suffix.push_str(" |");

        self.has_stats = true;
    }

    /// Format the full status bar string using cached stats and the current time only.
    fn format_with_current_date(&mut self, out: &mut String) {
        out.clear();
        out.push_str(&self.cached_prefix);
        self.source.write_date(out);
        out.push_str(&self.cached_suffix);
    }

    /// Collect all status bar segments directly into `out`, reusing its heap allocation.
    pub fn collect_into(&mut self, out: &mut String) {
        self.refresh_stats();
        self.format_with_current_date(out);
    }

    /// Collect all status bar segments and return the formatted bar string.
    pub fn collect(&mut self) -> String {
        let mut out = String::with_capacity(64);
        self.collect_into(&mut out);
        out
    }

    /// Prime the initial CPU sample without blocking/sleeping, scheduling the first full stats
    /// refresh after `cfg.initial_cpu_sample_delay`.
    pub fn prime_nonblocking(&mut self, now: Instant) {
        self.primed = true;
        if self.prev_cpu.is_none() {
            self.prev_cpu = self.source.read_cpu_sample();
        }
        if !self.cfg.initial_cpu_sample_delay.is_zero() {
            self.next_stats_at = Some(now + self.cfg.initial_cpu_sample_delay);
        }
    }

    /// Return how long to wait before the next bar tick.
    pub fn next_wakeup_delay(&self, now: Instant) -> Duration {
        let mut delay = duration_until_next_tick(self.cfg.time_interval, self.cfg.interval);
        if let Some(due) = self.next_stats_at {
            let until_stats = due.saturating_duration_since(now);
            if until_stats < delay {
                delay = until_stats;
            }
        }
        delay.max(Duration::from_millis(1))
    }

    /// Collect into `out` on a scheduled tick at `now`: refreshes only the time on intermediate
    /// ticks, and refreshes system stats (CPU, RAM, volume, battery) only when `cfg.interval`
    /// has elapsed.
    pub fn collect_scheduled_into(&mut self, now: Instant, out: &mut String) {
        let stats_due = !self.has_stats
            || self
                .next_stats_at
                .is_none_or(|due| now + STATS_SCHEDULE_LEAD >= due);
        if stats_due {
            self.refresh_stats();
            let next = match self.next_stats_at {
                Some(prev_due) if prev_due > now + STATS_SCHEDULE_LEAD => prev_due,
                Some(prev_due) if prev_due + self.cfg.interval > now => {
                    prev_due + self.cfg.interval
                }
                _ => now + self.cfg.interval,
            };
            self.next_stats_at = Some(next);
        }
        self.format_with_current_date(out);
    }

    /// Scheduled tick variant returning an owned `String`.
    pub fn collect_scheduled(&mut self, now: Instant) -> String {
        let mut out = String::with_capacity(64);
        self.collect_scheduled_into(now, &mut out);
        out
    }
}

/// Dedicated background thread running [`BarCollector`] off the WM's X11 event loop,
/// publishing updated status text and waking the X11 poll loop via a non-blocking pipe.
pub struct BarWorker {
    stop: Arc<StopSignal>,
    latest: Arc<Mutex<Option<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl BarWorker {
    /// Spawn a background status bar worker thread and return `(worker, wake_rx)`.
    ///
    /// Pass `wake_rx` to [`crate::x11::X11Backend::set_wake_stream`] so the WM event loop
    /// wakes immediately whenever a new status line is published.
    pub fn spawn(cfg: BarConfig) -> (Self, Option<UnixStream>) {
        let stop = Arc::new(StopSignal::new());
        let latest = Arc::new(Mutex::new(None));

        let (wake_rx, mut wake_tx) = match UnixStream::pair() {
            Ok((rx, tx)) => {
                let _ = rx.set_nonblocking(true);
                let _ = tx.set_nonblocking(true);
                (Some(rx), Some(tx))
            }
            Err(_) => (None, None),
        };

        let bg_stop = Arc::clone(&stop);
        let bg_latest = Arc::clone(&latest);
        let handle = thread::Builder::new()
            .name("dwm-bar".to_string())
            .spawn(move || {
                let mut collector = BarCollector::new(cfg, SystemBarDataSource::new());
                collector.prime_nonblocking(Instant::now());
                let mut buf = String::with_capacity(64);
                let mut last_published = String::new();

                while !bg_stop.is_stopped() {
                    let now = Instant::now();
                    collector.collect_scheduled_into(now, &mut buf);
                    if buf != last_published {
                        last_published.clear();
                        last_published.push_str(&buf);
                        if let Ok(mut guard) = bg_latest.lock() {
                            *guard = Some(last_published.clone());
                        }
                        if let Some(tx) = wake_tx.as_mut() {
                            let _ = tx.write(&[1u8]);
                        }
                    }
                    let delay = collector.next_wakeup_delay(Instant::now());
                    if bg_stop.wait_timeout(delay) {
                        break;
                    }
                }
            })
            .ok();

        (
            Self {
                stop,
                latest,
                handle,
            },
            wake_rx,
        )
    }

    /// Take the latest published status string if the worker produced a new value.
    pub fn take_latest(&self) -> Option<String> {
        self.latest.lock().ok().and_then(|mut g| g.take())
    }

    /// Signal the background worker to exit and join its thread.
    pub fn stop(&mut self) {
        self.stop.stop();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for BarWorker {
    fn drop(&mut self) {
        self.stop();
    }
}
