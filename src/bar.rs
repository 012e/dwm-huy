//! Native Rust status bar collector & X11 root-name updater (port of `autostart/dwmbar`).

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, Timelike};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

// PulseAudio native protocol constants.
const PA_COMMAND_ERROR: u32 = 0;
const PA_COMMAND_REPLY: u32 = 2;
const PA_COMMAND_AUTH: u32 = 8;
const PA_COMMAND_SET_CLIENT_NAME: u32 = 9;
const PA_COMMAND_GET_SERVER_INFO: u32 = 20;
const PA_COMMAND_GET_SINK_INFO: u32 = 21;
const PA_COMMAND_SUBSCRIBE: u32 = 35;

const PA_INVALID_INDEX: u32 = 0xFFFF_FFFF;
const PA_PROTOCOL_VERSION: u32 = 35;
const PA_SUBSCRIPTION_MASK_SINK: u32 = 0x0001;
const PA_SUBSCRIPTION_MASK_SERVER: u32 = 0x0080;
const PA_VOLUME_NORM: u64 = 0x0001_0000;
const PA_FRAME_HEADER_LEN: usize = 20;
const PA_MAX_PACKET_LEN: usize = 256 * 1024;
const PA_IO_TIMEOUT: Duration = Duration::from_millis(200);

const PA_TAG_STRING: u8 = b't';
const PA_TAG_STRING_NULL: u8 = b'N';
const PA_TAG_U32: u8 = b'L';
const PA_TAG_BOOLEAN_TRUE: u8 = b'1';
const PA_TAG_BOOLEAN_FALSE: u8 = b'0';
const PA_TAG_SAMPLE_SPEC: u8 = b'a';
const PA_TAG_ARBITRARY: u8 = b'x';
const PA_TAG_CHANNEL_MAP: u8 = b'm';
const PA_TAG_CVOLUME: u8 = b'v';
const PA_TAG_PROPLIST: u8 = b'P';

/// Safety margin for trusting a cached directory `mtime` against coarse filesystem timer ticks.
const QUEUE_DIR_MTIME_SAFETY_MARGIN: Duration = Duration::from_millis(50);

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
            time_interval: Duration::from_secs(1),
            queue_dir: PathBuf::from("/tmp"),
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

/// Format used RAM in MiB matching `dwmbar` (e.g. `4399MB`).
pub fn format_ram_mb(used_mb: u64) -> String {
    let mut s = String::with_capacity(10);
    let _ = write!(s, "{used_mb}MB");
    s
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

/// Parse `pamixer --get-volume-human` output (`"muted"` or `"50%"`) into `(muted, volume_str)`.
pub fn parse_pamixer_human(raw: &str) -> Option<(bool, &str)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("muted") {
        return Some((true, ""));
    }
    let digits = trimmed.strip_suffix('%').unwrap_or(trimmed).trim();
    if digits.is_empty() {
        None
    } else {
        Some((false, digits))
    }
}

/// Convert average PulseAudio cvolume channel value to rounded percentage matching `pamixer`.
#[inline]
pub const fn pa_cvolume_avg_to_percent(channel_sum: u64, channels: u8) -> u32 {
    if channels == 0 {
        return 0;
    }
    let avg = channel_sum / (channels as u64);
    ((avg * 100 + (PA_VOLUME_NORM / 2)) / PA_VOLUME_NORM) as u32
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
    let mut s = String::with_capacity(
        cpu.len() + ram.len() + vol.len() + date.len() + bat.len() + 14,
    );
    let _ = write!(s, "| {cpu} {ram} | {vol} | {date} | {bat} |");
    s
}

/// Return `true` if `dir` contains any entry whose name starts with `"dwmbar-queue"`.
pub fn has_queue_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.file_name().as_encoded_bytes().starts_with(b"dwmbar-queue"))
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
    std::str::from_utf8(&buf[..n]).ok()?.trim().parse::<u8>().ok()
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

// =========================================================================
// Pure-Rust PulseAudio Native Protocol client (zero process spawns)
// =========================================================================

struct PaReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> PaReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take_byte(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn take_bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u32(&mut self) -> Option<u32> {
        if self.take_byte()? != PA_TAG_U32 {
            return None;
        }
        let b = self.take_bytes(4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_string(&mut self) -> Option<Option<&'a str>> {
        match self.take_byte()? {
            PA_TAG_STRING_NULL => Some(None),
            PA_TAG_STRING => {
                let rest = self.buf.get(self.pos..)?;
                let nul = rest.iter().position(|&b| b == 0)?;
                let s = std::str::from_utf8(&rest[..nul]).ok()?;
                self.pos += nul + 1;
                Some(Some(s))
            }
            _ => None,
        }
    }

    fn skip_sample_spec(&mut self) -> Option<()> {
        if self.take_byte()? != PA_TAG_SAMPLE_SPEC {
            return None;
        }
        self.take_bytes(6)?;
        Some(())
    }

    fn skip_channel_map(&mut self) -> Option<()> {
        if self.take_byte()? != PA_TAG_CHANNEL_MAP {
            return None;
        }
        let channels = usize::from(self.take_byte()?);
        self.take_bytes(channels)?;
        Some(())
    }

    fn read_cvolume_percent(&mut self) -> Option<u32> {
        if self.take_byte()? != PA_TAG_CVOLUME {
            return None;
        }
        let channels = self.take_byte()?;
        let raw = self.take_bytes(usize::from(channels) * 4)?;
        let mut sum = 0u64;
        for &chunk in raw.as_chunks::<4>().0 {
            sum += u64::from(u32::from_be_bytes(chunk));
        }
        Some(pa_cvolume_avg_to_percent(sum, channels))
    }

    fn read_bool(&mut self) -> Option<bool> {
        match self.take_byte()? {
            PA_TAG_BOOLEAN_TRUE => Some(true),
            PA_TAG_BOOLEAN_FALSE => Some(false),
            _ => None,
        }
    }
}

fn push_pa_u32(buf: &mut Vec<u8>, v: u32) {
    buf.push(PA_TAG_U32);
    buf.extend_from_slice(&v.to_be_bytes());
}

fn push_pa_string(buf: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => {
            buf.push(PA_TAG_STRING);
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        None => buf.push(PA_TAG_STRING_NULL),
    }
}

fn push_pa_arbitrary(buf: &mut Vec<u8>, data: &[u8]) {
    buf.push(PA_TAG_ARBITRARY);
    buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
    buf.extend_from_slice(data);
}

/// Parse `(muted, volume_percent)` from the body of a `PA_COMMAND_GET_SINK_INFO` reply payload
/// (after the leading `command` and `tag` fields).
pub fn parse_pa_sink_info_reply(body: &[u8]) -> Option<(bool, u32)> {
    let mut r = PaReader::new(body);
    let _idx = r.read_u32()?;
    let _name = r.read_string()?;
    let _desc = r.read_string()?;
    r.skip_sample_spec()?;
    r.skip_channel_map()?;
    let _owner_module = r.read_u32()?;
    let pct = r.read_cvolume_percent()?;
    let muted = r.read_bool()?;
    Some((muted, pct))
}

/// Parse `default_sink_name` from the body of a `PA_COMMAND_GET_SERVER_INFO` reply payload
/// (after the leading `command` and `tag` fields).
pub fn parse_pa_server_info_reply(body: &[u8]) -> Option<String> {
    let mut r = PaReader::new(body);
    let _pkg_name = r.read_string()?;
    let _pkg_ver = r.read_string()?;
    let _user_name = r.read_string()?;
    let _host_name = r.read_string()?;
    r.skip_sample_spec()?;
    r.read_string()?.map(str::to_string)
}

fn find_pulse_socket_path() -> Option<PathBuf> {
    if let Ok(server) = std::env::var("PULSE_SERVER") {
        let trimmed = server.trim();
        if let Some(rest) = trimmed.strip_prefix("unix:") {
            if !rest.is_empty() {
                return Some(PathBuf::from(rest));
            }
        } else if trimmed.starts_with('/') {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR")
        && !rt.is_empty()
    {
        let p = PathBuf::from(rt).join("pulse/native");
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(meta) = fs::metadata("/proc/self") {
        let p = PathBuf::from(format!("/run/user/{}/pulse/native", meta.uid()));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn load_pulse_cookie() -> [u8; 256] {
    let mut cookie = [0u8; 256];
    let try_read = |path: &Path, dst: &mut [u8; 256]| -> bool {
        let Ok(mut f) = File::open(path) else {
            return false;
        };
        f.read_exact(dst).is_ok()
    };

    if let Ok(p) = std::env::var("PULSE_COOKIE")
        && !p.is_empty()
        && try_read(Path::new(&p), &mut cookie)
    {
        return cookie;
    }
    if let Ok(cfg) = std::env::var("XDG_CONFIG_HOME")
        && !cfg.is_empty()
    {
        let p = PathBuf::from(cfg).join("pulse/cookie");
        if try_read(&p, &mut cookie) {
            return cookie;
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let h = PathBuf::from(home);
        if try_read(&h.join(".config/pulse/cookie"), &mut cookie) {
            return cookie;
        }
        if try_read(&h.join(".pulse-cookie"), &mut cookie) {
            return cookie;
        }
    }
    cookie
}

#[derive(Debug, Default)]
struct PulseVolumeClient {
    stream: Option<UnixStream>,
    next_tag: u32,
    subscribed: bool,
    cached: Option<(bool, u32)>,
    tx_buf: Vec<u8>,
    rx_buf: Vec<u8>,
}

impl PulseVolumeClient {
    fn disconnect(&mut self) {
        self.stream = None;
        self.subscribed = false;
        self.cached = None;
    }

    fn connect(&mut self) -> bool {
        self.disconnect();
        let Some(sock_path) = find_pulse_socket_path() else {
            return false;
        };
        let Ok(stream) = UnixStream::connect(&sock_path) else {
            return false;
        };
        if stream.set_read_timeout(Some(PA_IO_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(PA_IO_TIMEOUT)).is_err()
        {
            return false;
        }
        self.stream = Some(stream);
        self.next_tag = 1;

        // 1. AUTH
        let cookie = load_pulse_cookie();
        let auth_tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_AUTH);
        push_pa_u32(&mut self.tx_buf, auth_tag);
        push_pa_u32(&mut self.tx_buf, PA_PROTOCOL_VERSION);
        push_pa_arbitrary(&mut self.tx_buf, &cookie);
        if self.send_and_recv_reply(auth_tag).ok() != Some(PA_COMMAND_REPLY) {
            self.disconnect();
            return false;
        }

        // 2. SET_CLIENT_NAME
        let name_tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_SET_CLIENT_NAME);
        push_pa_u32(&mut self.tx_buf, name_tag);
        self.tx_buf.push(PA_TAG_PROPLIST);
        push_pa_string(&mut self.tx_buf, Some("application.name"));
        let app_val = b"dwmbar\0";
        push_pa_u32(&mut self.tx_buf, app_val.len() as u32);
        push_pa_arbitrary(&mut self.tx_buf, app_val);
        self.tx_buf.push(PA_TAG_STRING_NULL);
        if self.send_and_recv_reply(name_tag).ok() != Some(PA_COMMAND_REPLY) {
            self.disconnect();
            return false;
        }

        // 3. SUBSCRIBE to sink & server events so steady-state ticks need zero IPC round-trips.
        let sub_tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_SUBSCRIBE);
        push_pa_u32(&mut self.tx_buf, sub_tag);
        push_pa_u32(
            &mut self.tx_buf,
            PA_SUBSCRIPTION_MASK_SINK | PA_SUBSCRIPTION_MASK_SERVER,
        );
        self.subscribed = self.send_and_recv_reply(sub_tag).ok() == Some(PA_COMMAND_REPLY);

        true
    }

    fn alloc_tag(&mut self) -> u32 {
        let t = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        t
    }

    fn send_packet(&mut self) -> io::Result<()> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not connected"))?;
        let mut hdr = [0u8; PA_FRAME_HEADER_LEN];
        hdr[0..4].copy_from_slice(&(self.tx_buf.len() as u32).to_be_bytes());
        hdr[4..8].copy_from_slice(&PA_INVALID_INDEX.to_be_bytes());
        stream.write_all(&hdr)?;
        stream.write_all(&self.tx_buf)?;
        Ok(())
    }

    fn recv_packet(&mut self) -> io::Result<()> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not connected"))?;
        let mut hdr = [0u8; PA_FRAME_HEADER_LEN];
        stream.read_exact(&mut hdr)?;
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        if len > PA_MAX_PACKET_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pulse packet too large",
            ));
        }
        self.rx_buf.resize(len, 0);
        stream.read_exact(&mut self.rx_buf)?;
        Ok(())
    }

    /// Send `self.tx_buf` and wait for the matching reply (`PA_COMMAND_REPLY` or `PA_COMMAND_ERROR`),
    /// discarding any interleaved unsolicited event packets.
    fn send_and_recv_reply(&mut self, expected_tag: u32) -> io::Result<u32> {
        self.send_packet()?;
        // Bound skipped unsolicited packets to avoid an infinite loop on a misbehaving server.
        for _ in 0..64 {
            self.recv_packet()?;
            let mut r = PaReader::new(&self.rx_buf);
            let Some(cmd) = r.read_u32() else {
                continue;
            };
            let Some(tag) = r.read_u32() else {
                continue;
            };
            if (cmd == PA_COMMAND_REPLY || cmd == PA_COMMAND_ERROR) && tag == expected_tag {
                return Ok(cmd);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing pulse reply",
        ))
    }

    /// Non-blockingly drain any queued subscription events.
    /// Returns `Ok(false)` if no events were pending (cache is still fresh!),
    /// `Ok(true)` if at least one event arrived (cache should be refreshed),
    /// or `Err(())` if the socket closed or errored.
    fn drain_events(&mut self) -> Result<bool, ()> {
        let mut saw_event = false;
        loop {
            let mut hdr = [0u8; PA_FRAME_HEADER_LEN];
            let first_read = {
                let stream = self.stream.as_mut().ok_or(())?;
                stream.set_nonblocking(true).map_err(|_| ())?;
                let res = stream.read(&mut hdr);
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(PA_IO_TIMEOUT));
                res
            };

            match first_read {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(saw_event),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) | Ok(0) => return Err(()),
                Ok(n) => {
                    saw_event = true;
                    let stream = self.stream.as_mut().ok_or(())?;
                    if n < PA_FRAME_HEADER_LEN {
                        stream.read_exact(&mut hdr[n..]).map_err(|_| ())?;
                    }
                    let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                    if len > PA_MAX_PACKET_LEN {
                        return Err(());
                    }
                    self.rx_buf.resize(len, 0);
                    stream.read_exact(&mut self.rx_buf).map_err(|_| ())?;
                }
            }
        }
    }

    fn query_sink_by_name(&mut self, sink_name: &str) -> io::Result<Option<(bool, u32)>> {
        let tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_GET_SINK_INFO);
        push_pa_u32(&mut self.tx_buf, tag);
        push_pa_u32(&mut self.tx_buf, PA_INVALID_INDEX);
        push_pa_string(&mut self.tx_buf, Some(sink_name));
        let cmd = self.send_and_recv_reply(tag)?;
        if cmd != PA_COMMAND_REPLY || self.rx_buf.len() < 10 {
            return Ok(None);
        }
        Ok(parse_pa_sink_info_reply(&self.rx_buf[10..]))
    }

    fn query_default_sink_once(&mut self) -> io::Result<Option<(bool, u32)>> {
        if let Some(res) = self.query_sink_by_name("@DEFAULT_SINK@")? {
            return Ok(Some(res));
        }
        // Fallback for older PulseAudio servers that don't support "@DEFAULT_SINK@" directly.
        let tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_GET_SERVER_INFO);
        push_pa_u32(&mut self.tx_buf, tag);
        let cmd = self.send_and_recv_reply(tag)?;
        if cmd != PA_COMMAND_REPLY || self.rx_buf.len() < 10 {
            return Ok(None);
        }
        let Some(default_sink) = parse_pa_server_info_reply(&self.rx_buf[10..]) else {
            return Ok(None);
        };
        self.query_sink_by_name(&default_sink)
    }

    fn read_volume(&mut self) -> Option<(bool, u32)> {
        if self.stream.is_some() && self.subscribed && self.cached.is_some() {
            match self.drain_events() {
                Ok(false) => return self.cached,
                Ok(true) => {}
                Err(()) => self.disconnect(),
            }
        }

        for attempt in 0..2 {
            if self.stream.is_none() && !self.connect() {
                return None;
            }
            match self.query_default_sink_once() {
                Ok(Some(res)) => {
                    self.cached = Some(res);
                    return Some(res);
                }
                Ok(None) => {
                    self.cached = None;
                    return None;
                }
                Err(_) => {
                    self.disconnect();
                    if attempt == 1 {
                        return None;
                    }
                }
            }
        }
        None
    }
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

    /// Write the formatted volume directly into `out` (avoids an extra allocation when overridden).
    fn write_volume(&mut self, out: &mut String) {
        out.push_str(&self.read_volume());
    }

    /// Write the formatted date directly into `out` (avoids an extra allocation when overridden).
    fn write_date(&mut self, out: &mut String) {
        out.push_str(&self.read_date());
    }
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
/// `chrono::Local`, and `notify-send`.
///
/// Keeps persistent open file descriptors and a persistent PulseAudio socket with event
/// subscription so steady-state ticks perform zero process spawns and zero heap allocations.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QueueDirCache {
    mtime_sec: i64,
    mtime_nsec: i64,
    has_files: bool,
}

fn dir_mtime_is_stale_enough(mtime_sec: i64, mtime_nsec: i64) -> bool {
    if mtime_sec < 0 || mtime_nsec < 0 {
        return false;
    }
    let mtime = UNIX_EPOCH + Duration::new(mtime_sec as u64, mtime_nsec as u32);
    SystemTime::now()
        .duration_since(mtime)
        .is_ok_and(|age| age > QUEUE_DIR_MTIME_SAFETY_MARGIN)
}

/// Tolerance window so wall-clock-aligned 1s ticks hit exact `interval` boundaries without drifting.
const STATS_SCHEDULE_LEAD: Duration = Duration::from_millis(25);

/// Stateful status bar collector maintaining the previous CPU sample, cached non-time segments,
/// and queue-dir mtime cache.
pub struct BarCollector<D: BarDataSource> {
    cfg: BarConfig,
    source: D,
    prev_cpu: Option<CpuSample>,
    queue_cache: Option<QueueDirCache>,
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
            queue_cache: None,
            cached_prefix: String::with_capacity(40),
            cached_suffix: String::with_capacity(12),
            has_stats: false,
            next_stats_at: None,
        }
    }

    pub fn source(&self) -> &D {
        &self.source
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
                if !self.cfg.initial_cpu_sample_delay.is_zero() {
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

        // Battery
        self.cached_suffix.clear();
        self.cached_suffix.push_str(" | ");
        match self.source.read_battery(&self.cfg) {
            Some((cap, online)) => {
                if should_warn_low_battery(cap, online, self.cfg.low_battery_threshold) {
                    self.source.notify_low_battery(cap);
                }
                if online {
                    self.cached_suffix.push('C');
                }
                let _ = write!(self.cached_suffix, "{cap}");
            }
            None => self.cached_suffix.push('-'),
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

    fn is_queued(&mut self) -> bool {
        let Ok(meta) = fs::metadata(&self.cfg.queue_dir) else {
            self.queue_cache = None;
            return false;
        };
        let mtime_sec = meta.mtime();
        let mtime_nsec = meta.mtime_nsec();
        if let Some(cache) = self.queue_cache
            && cache.mtime_sec == mtime_sec
            && cache.mtime_nsec == mtime_nsec
            && dir_mtime_is_stale_enough(mtime_sec, mtime_nsec)
        {
            return cache.has_files;
        }
        let has_files = has_queue_files(&self.cfg.queue_dir);
        self.queue_cache = Some(QueueDirCache {
            mtime_sec,
            mtime_nsec,
            has_files,
        });
        has_files
    }

    /// Collect directly into `out` unless `/tmp/dwmbar-queue*` pause files are present.
    /// Returns `true` if `out` was populated.
    pub fn collect_if_not_queued_into(&mut self, out: &mut String) -> bool {
        if self.is_queued() {
            false
        } else {
            self.collect_into(out);
            true
        }
    }

    /// Collect and return `Some(bar)` unless `/tmp/dwmbar-queue*` pause files are present.
    pub fn collect_if_not_queued(&mut self) -> Option<String> {
        if self.is_queued() {
            None
        } else {
            Some(self.collect())
        }
    }

    /// Collect into `out` on a scheduled tick at `now`: refreshes only the time on intermediate
    /// ticks, and refreshes system stats (CPU, RAM, volume, battery) only when `cfg.interval`
    /// has elapsed. Returns `false` if paused by `dwmbar-queue*` files.
    pub fn collect_scheduled_into(&mut self, now: Instant, out: &mut String) -> bool {
        if self.is_queued() {
            return false;
        }
        let stats_due = !self.has_stats
            || self
                .next_stats_at
                .is_none_or(|due| now + STATS_SCHEDULE_LEAD >= due);
        if stats_due {
            self.refresh_stats();
            let next = match self.next_stats_at {
                Some(prev_due) if prev_due + self.cfg.interval > now => prev_due + self.cfg.interval,
                _ => now + self.cfg.interval,
            };
            self.next_stats_at = Some(next);
        }
        self.format_with_current_date(out);
        true
    }

    /// Scheduled tick variant returning an owned `Option<String>`.
    pub fn collect_scheduled(&mut self, now: Instant) -> Option<String> {
        let mut out = String::with_capacity(64);
        if self.collect_scheduled_into(now, &mut out) {
            Some(out)
        } else {
            None
        }
    }
}

/// Lightweight pure-Rust X11 connection dedicated to setting `XA_WM_NAME` on the X11 root window.
pub struct RootNameWriter {
    conn: RustConnection,
    root: u32,
}

impl RootNameWriter {
    /// Open an X11 display connection for setting the root window name.
    pub fn connect(display_name: Option<&str>) -> Option<Self> {
        let dpy_arg = display_name.filter(|s| !s.is_empty());
        let (conn, screen_num) = RustConnection::connect(dpy_arg).ok()?;
        let root = conn.setup().roots[screen_num].root;
        Some(Self { conn, root })
    }

    fn send_wm_name(&self, text: &str) {
        if text.contains('\0') {
            let sanitized = text.replace('\0', "");
            let _ = self.conn.change_property8(
                PropMode::REPLACE,
                self.root,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                sanitized.as_bytes(),
            );
        } else {
            let _ = self.conn.change_property8(
                PropMode::REPLACE,
                self.root,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                text.as_bytes(),
            );
        }
    }

    /// Update the X11 root window `WM_NAME` property (`xsetroot -name`) and flush asynchronously
    /// without an extra X11 round-trip. Ideal for continuous update loops.
    pub fn set_name_async(&self, text: &str) {
        self.send_wm_name(text);
        let _ = self.conn.flush();
    }

    /// Update the X11 root window `WM_NAME` property (`xsetroot -name`) and sync with the X server.
    pub fn set_name(&self, text: &str) {
        self.send_wm_name(text);
        // Round-trip sync so short-lived invocations (e.g. `dwmbar --once`) commit before exit.
        let _ = self.conn.get_input_focus().ok().and_then(|c| c.reply().ok());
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

/// Run the continuous status bar update loop using a zero-wakeup [`StopSignal`].
/// Refreshes only the time every `cfg.time_interval` (default 1s) and refreshes system stats
/// (CPU, RAM, volume, battery) every `cfg.interval` (default 5s).
pub fn run_bar_loop_with_signal(
    display_name: Option<String>,
    cfg: BarConfig,
    stop: Arc<StopSignal>,
) {
    let Some(writer) = RootNameWriter::connect(display_name.as_deref()) else {
        return;
    };
    let stats_interval = cfg.interval;
    let time_interval = cfg.time_interval;
    let mut collector = BarCollector::new(cfg, SystemBarDataSource::new());
    let mut status_buf = String::with_capacity(64);
    let mut last_status = String::with_capacity(64);

    while !stop.is_stopped() {
        let now = Instant::now();
        if collector.collect_scheduled_into(now, &mut status_buf) && status_buf != last_status {
            writer.set_name_async(&status_buf);
            last_status.clear();
            last_status.push_str(&status_buf);
        }
        let sleep_dur = duration_until_next_tick(time_interval, stats_interval);
        if stop.wait_timeout(sleep_dur) {
            break;
        }
    }
}

/// Run the continuous status bar update loop until `stop` becomes `true`.
pub fn run_bar_loop(display_name: Option<String>, cfg: BarConfig, stop: Arc<AtomicBool>) {
    let Some(writer) = RootNameWriter::connect(display_name.as_deref()) else {
        return;
    };
    let stats_interval = cfg.interval;
    let time_interval = cfg.time_interval;
    let mut collector = BarCollector::new(cfg, SystemBarDataSource::new());
    let mut status_buf = String::with_capacity(64);
    let mut last_status = String::with_capacity(64);

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if collector.collect_scheduled_into(now, &mut status_buf) && status_buf != last_status {
            writer.set_name_async(&status_buf);
            last_status.clear();
            last_status.push_str(&status_buf);
        }
        let sleep_dur = duration_until_next_tick(time_interval, stats_interval);
        interruptible_sleep(sleep_dur, &stop);
    }
}
