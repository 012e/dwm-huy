//! Built-in Rust autostart runner (port of `autostart/autostart`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::{Local, Timelike};

use crate::bar::{self, BarConfig, interruptible_sleep};
use crate::util;

/// Configuration for the built-in Rust autostart sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartConfig {
    /// Enable the built-in Rust autostart sequence when no external `autostart` script overrides it.
    pub enable_builtin: bool,
    /// Run the built-in Rust status bar updater thread.
    pub enable_bar: bool,
    /// Configuration for the built-in Rust status bar.
    pub bar: BarConfig,
    /// Detached commands launched immediately at WM startup.
    pub immediate_cmds: Vec<Vec<String>>,
    /// Sequential pairs `(first, second)` where `second` is spawned detached iff `first` exits 0.
    pub chained_cmds: Vec<(Vec<String>, Vec<String>)>,
    /// Optional `xrdb` file path relative to `$HOME`.
    pub xresources_rel_path: Option<String>,
    /// Optional subdirectory inside the dwm data dir containing wallpapers for `feh --bg-scale`.
    pub wallpaper_subdir: Option<String>,
    /// Delay before launching lower-priority background apps (default: 3 seconds).
    pub delayed_wait: Duration,
    /// Detached commands launched after `delayed_wait`.
    pub delayed_cmds: Vec<Vec<String>>,
    /// Optional Python script filename inside the dwm data dir launched via `uv run <path>`.
    pub device_sound_script: Option<String>,
    /// Local 24-hour threshold at/after which the sleep-time reminder fires (default: `Some(23)`).
    pub sleep_notifier_hour: Option<u32>,
}

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

impl Default for AutostartConfig {
    fn default() -> Self {
        Self {
            enable_builtin: true,
            enable_bar: true,
            bar: BarConfig::default(),
            immediate_cmds: vec![
                svec(&["remapkey"]),
                svec(&["xset", "dpms", "0", "0", "300"]),
                svec(&["xset", "r", "rate", "150", "40"]),
                svec(&["firefox"]),
            ],
            chained_cmds: vec![(svec(&["remapkey"]), svec(&["ibus-daemon", "-rdx"]))],
            xresources_rel_path: Some(".config/Xresources.d/main.Xresources".to_string()),
            wallpaper_subdir: Some("wallpaper-dark".to_string()),
            delayed_wait: Duration::from_secs(3),
            delayed_cmds: vec![
                svec(&["copyq"]),
                svec(&["dunst"]),
                svec(&["picom", "--backend=glx"]),
                svec(&[
                    "ghostty",
                    "--initial-command=tmux new -A -s floaty",
                    "--x11-instance-name=floatyghostty",
                ]),
            ],
            device_sound_script: Some("play-sound-on-connect.py".to_string()),
            sleep_notifier_hour: Some(23),
        }
    }
}

/// List all regular wallpaper files inside `dir` (sorted for deterministic tests).
pub fn list_wallpaper_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
}

/// Pick a random regular file from `dir`, or `None` if `dir` is missing/empty.
pub fn pick_random_wallpaper(dir: &Path) -> Option<PathBuf> {
    let files = list_wallpaper_files(dir);
    if files.is_empty() {
        return None;
    }
    let idx = fastrand::usize(..files.len());
    Some(files[idx].clone())
}

/// Build the full list of immediate commands, including expanded `xrdb` and chosen wallpaper.
pub fn build_immediate_commands(
    cfg: &AutostartConfig,
    home: Option<&Path>,
    wallpaper: Option<&Path>,
) -> Vec<Vec<String>> {
    let mut cmds = cfg.immediate_cmds.clone();
    if let Some(wp) = wallpaper {
        cmds.push(vec![
            "feh".to_string(),
            "--bg-scale".to_string(),
            wp.to_string_lossy().into_owned(),
        ]);
    }
    if let (Some(h), Some(rel)) = (home, cfg.xresources_rel_path.as_deref()) {
        let xrdb_path = h.join(rel);
        cmds.push(vec![
            "xrdb".to_string(),
            xrdb_path.to_string_lossy().into_owned(),
        ]);
    }
    cmds
}

/// Build the full list of delayed commands, including `uv run <data_dir>/<device_sound_script>` if present.
pub fn build_delayed_commands(
    cfg: &AutostartConfig,
    data_dir: Option<&Path>,
) -> Vec<Vec<String>> {
    let mut cmds = cfg.delayed_cmds.clone();
    if let (Some(dir), Some(script)) = (data_dir, cfg.device_sound_script.as_deref()) {
        let script_path = dir.join(script);
        if script_path.is_file() {
            cmds.push(vec![
                "uv".to_string(),
                "run".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]);
        }
    }
    cmds
}

/// Return `true` when `hour` (0..=23) is at or past the bedtime notification threshold.
#[inline]
pub const fn is_sleep_time(hour: u32, threshold: u32) -> bool {
    hour >= threshold
}

/// Command execution abstraction for deterministic unit testing of autostart sequences.
pub trait CommandRunner {
    fn spawn_detached(&mut self, argv: &[String]);
    fn spawn_wait_ok(&mut self, argv: &[String]) -> bool;
}

/// Production POSIX process runner closing inherited X11 FDs via `FD_CLOEXEC` and resetting `SIGCHLD`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn spawn_detached(&mut self, argv: &[String]) {
        util::spawn_detached(None, argv);
    }

    fn spawn_wait_ok(&mut self, argv: &[String]) -> bool {
        let status = util::spawn_wait(None, argv);
        status >= 0 && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }
}

/// Run a chained command pair: execute `first` synchronously and, if it exits 0, spawn `second` detached.
pub fn run_chained_command<R: CommandRunner>(runner: &mut R, first: &[String], second: &[String]) {
    if runner.spawn_wait_ok(first) {
        runner.spawn_detached(second);
    }
}

/// Execute one step of the sleep-time reminder check; returns `true` if notifications were triggered.
pub fn sleep_notifier_step<R: CommandRunner>(
    runner: &mut R,
    current_hour: u32,
    threshold: u32,
) -> bool {
    if !is_sleep_time(current_hour, threshold) {
        return false;
    }
    let _ = runner.spawn_wait_ok(&[
        "notify-send".to_string(),
        "Good night".to_string(),
        "It's time to sleep".to_string(),
    ]);
    runner.spawn_detached(&["sound".to_string()]);
    true
}

/// Handle managing background threads spawned by the built-in Rust autostart sequence.
/// Dropping or calling [`AutostartHandle::stop`] cleanly signals all threads to terminate.
pub struct AutostartHandle {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AutostartHandle {
    /// Signal all background autostart threads (bar, delayed launcher, sleep notifier) to stop
    /// and join them.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for AutostartHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Launch the built-in Rust autostart sequence (immediate commands, chained commands,
/// status bar loop, delayed commands, and sleep-time notifier).
pub fn launch_builtin_autostart(
    cfg: &AutostartConfig,
    home: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    display_name: Option<String>,
) -> AutostartHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    let mut runner = SystemCommandRunner;

    // 1. Immediate detached commands (including random wallpaper & xrdb)
    let wallpaper = data_dir
        .as_deref()
        .and_then(|d| cfg.wallpaper_subdir.as_deref().map(|sub| d.join(sub)))
        .and_then(|wp_dir| pick_random_wallpaper(&wp_dir));
    for cmd in build_immediate_commands(cfg, home.as_deref(), wallpaper.as_deref()) {
        runner.spawn_detached(&cmd);
    }

    // 2. Chained commands (e.g. remapkey && ibus-daemon -rdx)
    for (first, second) in cfg.chained_cmds.clone() {
        let stop_flag = Arc::clone(&stop);
        threads.push(thread::spawn(move || {
            if !stop_flag.load(Ordering::Relaxed) {
                let mut r = SystemCommandRunner;
                run_chained_command(&mut r, &first, &second);
            }
        }));
    }

    // 3. Built-in Rust status bar thread
    if cfg.enable_bar {
        let bar_cfg = cfg.bar.clone();
        let stop_flag = Arc::clone(&stop);
        let dpy_name = display_name;
        threads.push(thread::spawn(move || {
            bar::run_bar_loop(dpy_name, bar_cfg, stop_flag);
        }));
    }

    // 4. Delayed commands (e.g. after 3s: copyq, dunst, picom, ghostty, play-sound-on-connect.py)
    let delayed_cmds = build_delayed_commands(cfg, data_dir.as_deref());
    if !delayed_cmds.is_empty() {
        let delay = cfg.delayed_wait;
        let stop_flag = Arc::clone(&stop);
        threads.push(thread::spawn(move || {
            interruptible_sleep(delay, &stop_flag);
            if !stop_flag.load(Ordering::Relaxed) {
                let mut r = SystemCommandRunner;
                for cmd in &delayed_cmds {
                    r.spawn_detached(cmd);
                }
            }
        }));
    }

    // 5. Sleep-time notifier thread
    if let Some(threshold) = cfg.sleep_notifier_hour {
        let stop_flag = Arc::clone(&stop);
        threads.push(thread::spawn(move || {
            let mut r = SystemCommandRunner;
            let mut in_sleep_alert = false;
            while !stop_flag.load(Ordering::Relaxed) {
                let hour = Local::now().hour();
                if in_sleep_alert || is_sleep_time(hour, threshold) {
                    in_sleep_alert = true;
                    let _ = r.spawn_wait_ok(&[
                        "notify-send".to_string(),
                        "Good night".to_string(),
                        "It's time to sleep".to_string(),
                    ]);
                    r.spawn_detached(&["sound".to_string()]);
                    interruptible_sleep(Duration::from_secs(1), &stop_flag);
                } else {
                    interruptible_sleep(Duration::from_secs(20), &stop_flag);
                }
            }
        }));
    }

    AutostartHandle { stop, threads }
}
