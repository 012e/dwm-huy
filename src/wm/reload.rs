//! Stateful in-place reload support (serialization, re-adoption, and exec path helpers).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::pure;
use crate::types::{Client, LayoutKind, MonId, Pertag, SystrayIcon};
use crate::x11::consts::*;
use crate::x11::{ColorSchemeId, ErrorHandlerMode, Window, WindowAttributes, X11Backend};

use super::WindowManager;

const FORMAT_HEADER: &str = "dwm-reload-v1";
const DELETED_SUFFIX: &str = " (deleted)";

/// Snapshot of a single monitor's state captured prior to in-place reload.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedMonitor {
    pub num: i32,
    pub seltags: bool,
    pub sellt: bool,
    pub tagset0: u32,
    pub tagset1: u32,
    pub showbar: bool,
    pub topbar: bool,
    pub mfact: f64,
    pub nmaster: i32,
    pub lt0: LayoutKind,
    pub lt1: LayoutKind,
    pub pertag: Pertag,
    pub sel: Option<Window>,
    pub clients: Vec<Window>,
    pub stack: Vec<Window>,
}

/// Snapshot of a managed client window captured prior to in-place reload.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedClient {
    pub win: Window,
    pub mon_num: i32,
    pub tags: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub oldx: i32,
    pub oldy: i32,
    pub oldw: i32,
    pub oldh: i32,
    pub bw: i32,
    pub oldbw: i32,
    pub floatborderpx: i32,
    pub hasfloatbw: bool,
    pub isfloating: bool,
    pub oldstate: bool,
    pub isfullscreen: bool,
    pub issticky: bool,
    pub isurgent: bool,
    pub isfixed: bool,
    pub neverfocus: bool,
}

/// Snapshot of an embedded XEmbed systray icon captured prior to in-place reload.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedSystrayIcon {
    pub win: Window,
    pub mon_num: i32,
    pub w: i32,
    pub h: i32,
    pub mapped: bool,
    pub basew: i32,
    pub baseh: i32,
    pub incw: i32,
    pub inch: i32,
    pub maxw: i32,
    pub maxh: i32,
    pub minw: i32,
    pub minh: i32,
    pub mina: f64,
    pub maxa: f64,
}

/// Complete window manager snapshot transferred across an in-place `exec()` reload.
#[derive(Debug, Clone, PartialEq)]
pub struct ReloadState {
    pub selmon_num: i32,
    pub last_layout: LayoutKind,
    pub stext: String,
    pub mons: Vec<SavedMonitor>,
    pub clients: Vec<SavedClient>,
    pub systray_icons: Vec<SavedSystrayIcon>,
}

fn encode_layout(lt: LayoutKind) -> &'static str {
    match lt {
        LayoutKind::Tile => "t",
        LayoutKind::Floating => "f",
        LayoutKind::Monocle => "m",
    }
}

fn decode_layout(s: &str) -> Option<LayoutKind> {
    match s {
        "t" => Some(LayoutKind::Tile),
        "f" => Some(LayoutKind::Floating),
        "m" => Some(LayoutKind::Monocle),
        _ => None,
    }
}

fn encode_bool(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

fn decode_bool(s: &str) -> Option<bool> {
    match s {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn encode_hex(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return "-".to_string();
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn decode_hex(s: &str) -> Option<String> {
    if s == "-" {
        return Some(String::new());
    }
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().as_chunks::<2>().0 {
        let pair = std::str::from_utf8(chunk).ok()?;
        let val = u8::from_str_radix(pair, 16).ok()?;
        bytes.push(val);
    }
    String::from_utf8(bytes).ok()
}

fn encode_list<T>(items: &[T], fmt: impl Fn(&T) -> String) -> String {
    if items.is_empty() {
        "-".to_string()
    } else {
        items.iter().map(fmt).collect::<Vec<_>>().join(",")
    }
}

fn decode_list<T>(s: &str, parse: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    if s == "-" {
        return Some(Vec::new());
    }
    s.split(',').map(parse).collect()
}

fn encode_lt_pair(pair: &(LayoutKind, LayoutKind)) -> String {
    format!("{}:{}", encode_layout(pair.0), encode_layout(pair.1))
}

fn decode_lt_pair(s: &str) -> Option<(LayoutKind, LayoutKind)> {
    let (a, b) = s.split_once(':')?;
    Some((decode_layout(a)?, decode_layout(b)?))
}

fn parse_finite_f64(s: &str) -> Option<f64> {
    let v = s.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

/// Serialize a [`ReloadState`] into a compact, lossless line-based text format.
pub fn serialize_reload_state(state: &ReloadState) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{FORMAT_HEADER}");
    let _ = writeln!(
        out,
        "GLOBAL {} {} {}",
        state.selmon_num,
        encode_layout(state.last_layout),
        encode_hex(&state.stext),
    );
    for m in &state.mons {
        let _ = writeln!(
            out,
            "MON {} {} {} {} {} {} {} {:.17} {} {} {} {} {} {} {} {} {} {} {} {}",
            m.num,
            encode_bool(m.seltags),
            encode_bool(m.sellt),
            m.tagset0,
            m.tagset1,
            encode_bool(m.showbar),
            encode_bool(m.topbar),
            m.mfact,
            m.nmaster,
            encode_layout(m.lt0),
            encode_layout(m.lt1),
            m.pertag.cur_tag,
            m.pertag.prev_tag,
            m.sel.unwrap_or(NONE_WIN),
            encode_list(&m.pertag.nmasters, |v| v.to_string()),
            encode_list(&m.pertag.mfacts, |v| format!("{v:.17}")),
            encode_list(&m.pertag.sellts, |&v| encode_bool(v).to_string()),
            encode_list(&m.pertag.ltidxs, encode_lt_pair),
            encode_list(&m.clients, |v| v.to_string()),
            encode_list(&m.stack, |v| v.to_string()),
        );
    }
    for c in &state.clients {
        let _ = writeln!(
            out,
            "CLIENT {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            c.win,
            c.mon_num,
            c.tags,
            c.x,
            c.y,
            c.w,
            c.h,
            c.oldx,
            c.oldy,
            c.oldw,
            c.oldh,
            c.bw,
            c.oldbw,
            c.floatborderpx,
            encode_bool(c.hasfloatbw),
            encode_bool(c.isfloating),
            encode_bool(c.oldstate),
            encode_bool(c.isfullscreen),
            encode_bool(c.issticky),
            encode_bool(c.isurgent),
            encode_bool(c.isfixed),
            encode_bool(c.neverfocus),
        );
    }
    for ic in &state.systray_icons {
        let _ = writeln!(
            out,
            "TRAY {} {} {} {} {} {} {} {} {} {} {} {} {} {:.17} {:.17}",
            ic.win,
            ic.mon_num,
            ic.w,
            ic.h,
            encode_bool(ic.mapped),
            ic.basew,
            ic.baseh,
            ic.incw,
            ic.inch,
            ic.maxw,
            ic.maxh,
            ic.minw,
            ic.minh,
            ic.mina,
            ic.maxa,
        );
    }
    out
}

/// Parse a [`ReloadState`] produced by [`serialize_reload_state`].
pub fn deserialize_reload_state(input: &str) -> Result<ReloadState, String> {
    let mut lines = input.lines();
    let header = lines
        .next()
        .ok_or_else(|| "empty reload state".to_string())?;
    if header != FORMAT_HEADER {
        return Err(format!("unsupported reload state header: {header}"));
    }

    let mut selmon_num = 0;
    let mut last_layout = LayoutKind::Tile;
    let mut stext = String::new();
    let mut saw_global = false;
    let mut mons = Vec::new();
    let mut clients = Vec::new();
    let mut systray_icons = Vec::new();

    for (line_idx, line) in lines.enumerate() {
        let lineno = line_idx + 2;
        if line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split(' ').collect();
        match cols.first().copied() {
            Some("GLOBAL") => {
                if cols.len() != 4 {
                    return Err(format!("line {lineno}: invalid GLOBAL record"));
                }
                selmon_num = cols[1]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid selmon_num"))?;
                last_layout = decode_layout(cols[2])
                    .ok_or_else(|| format!("line {lineno}: invalid last_layout"))?;
                stext = decode_hex(cols[3])
                    .ok_or_else(|| format!("line {lineno}: invalid stext hex"))?;
                saw_global = true;
            }
            Some("MON") => {
                if cols.len() != 21 {
                    return Err(format!("line {lineno}: invalid MON record"));
                }
                let num = cols[1]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid mon num"))?;
                let seltags = decode_bool(cols[2])
                    .ok_or_else(|| format!("line {lineno}: invalid seltags"))?;
                let sellt =
                    decode_bool(cols[3]).ok_or_else(|| format!("line {lineno}: invalid sellt"))?;
                let tagset0 = cols[4]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid tagset0"))?;
                let tagset1 = cols[5]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid tagset1"))?;
                let showbar = decode_bool(cols[6])
                    .ok_or_else(|| format!("line {lineno}: invalid showbar"))?;
                let topbar =
                    decode_bool(cols[7]).ok_or_else(|| format!("line {lineno}: invalid topbar"))?;
                let mfact = parse_finite_f64(cols[8])
                    .ok_or_else(|| format!("line {lineno}: invalid mfact"))?;
                let nmaster = cols[9]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid nmaster"))?;
                let lt0 =
                    decode_layout(cols[10]).ok_or_else(|| format!("line {lineno}: invalid lt0"))?;
                let lt1 =
                    decode_layout(cols[11]).ok_or_else(|| format!("line {lineno}: invalid lt1"))?;
                let cur_tag = cols[12]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid cur_tag"))?;
                let prev_tag = cols[13]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid prev_tag"))?;
                let sel_raw: Window = cols[14]
                    .parse()
                    .map_err(|_| format!("line {lineno}: invalid sel"))?;
                let nmasters = decode_list(cols[15], |s| s.parse().ok())
                    .ok_or_else(|| format!("line {lineno}: invalid nmasters"))?;
                let mfacts = decode_list(cols[16], parse_finite_f64)
                    .ok_or_else(|| format!("line {lineno}: invalid mfacts"))?;
                let sellts = decode_list(cols[17], decode_bool)
                    .ok_or_else(|| format!("line {lineno}: invalid sellts"))?;
                let ltidxs = decode_list(cols[18], decode_lt_pair)
                    .ok_or_else(|| format!("line {lineno}: invalid ltidxs"))?;
                let mon_clients = decode_list(cols[19], |s| s.parse().ok())
                    .ok_or_else(|| format!("line {lineno}: invalid monitor clients"))?;
                let stack = decode_list(cols[20], |s| s.parse().ok())
                    .ok_or_else(|| format!("line {lineno}: invalid monitor stack"))?;
                mons.push(SavedMonitor {
                    num,
                    seltags,
                    sellt,
                    tagset0,
                    tagset1,
                    showbar,
                    topbar,
                    mfact,
                    nmaster,
                    lt0,
                    lt1,
                    pertag: Pertag {
                        cur_tag,
                        prev_tag,
                        nmasters,
                        mfacts,
                        sellts,
                        ltidxs,
                    },
                    sel: (sel_raw != NONE_WIN).then_some(sel_raw),
                    clients: mon_clients,
                    stack,
                });
            }
            Some("CLIENT") => {
                if cols.len() != 23 {
                    return Err(format!("line {lineno}: invalid CLIENT record"));
                }
                let p_i32 = |idx: usize, name: &str| {
                    cols[idx]
                        .parse::<i32>()
                        .map_err(|_| format!("line {lineno}: invalid {name}"))
                };
                let p_bool = |idx: usize, name: &str| {
                    decode_bool(cols[idx]).ok_or_else(|| format!("line {lineno}: invalid {name}"))
                };
                let win = cols[1]
                    .parse::<Window>()
                    .map_err(|_| format!("line {lineno}: invalid win"))?;
                let mon_num = p_i32(2, "mon_num")?;
                let tags = cols[3]
                    .parse::<u32>()
                    .map_err(|_| format!("line {lineno}: invalid tags"))?;
                clients.push(SavedClient {
                    win,
                    mon_num,
                    tags,
                    x: p_i32(4, "x")?,
                    y: p_i32(5, "y")?,
                    w: p_i32(6, "w")?,
                    h: p_i32(7, "h")?,
                    oldx: p_i32(8, "oldx")?,
                    oldy: p_i32(9, "oldy")?,
                    oldw: p_i32(10, "oldw")?,
                    oldh: p_i32(11, "oldh")?,
                    bw: p_i32(12, "bw")?,
                    oldbw: p_i32(13, "oldbw")?,
                    floatborderpx: p_i32(14, "floatborderpx")?,
                    hasfloatbw: p_bool(15, "hasfloatbw")?,
                    isfloating: p_bool(16, "isfloating")?,
                    oldstate: p_bool(17, "oldstate")?,
                    isfullscreen: p_bool(18, "isfullscreen")?,
                    issticky: p_bool(19, "issticky")?,
                    isurgent: p_bool(20, "isurgent")?,
                    isfixed: p_bool(21, "isfixed")?,
                    neverfocus: p_bool(22, "neverfocus")?,
                });
            }
            Some("TRAY") => {
                if cols.len() != 16 {
                    return Err(format!("line {lineno}: invalid TRAY record"));
                }
                let p_i32 = |idx: usize, name: &str| {
                    cols[idx]
                        .parse::<i32>()
                        .map_err(|_| format!("line {lineno}: invalid {name}"))
                };
                let win = cols[1]
                    .parse::<Window>()
                    .map_err(|_| format!("line {lineno}: invalid tray win"))?;
                let mon_num = p_i32(2, "mon_num")?;
                let w = p_i32(3, "w")?;
                let h = p_i32(4, "h")?;
                let mapped = decode_bool(cols[5])
                    .ok_or_else(|| format!("line {lineno}: invalid tray mapped"))?;
                let mina = parse_finite_f64(cols[14])
                    .ok_or_else(|| format!("line {lineno}: invalid mina"))?;
                let maxa = parse_finite_f64(cols[15])
                    .ok_or_else(|| format!("line {lineno}: invalid maxa"))?;
                systray_icons.push(SavedSystrayIcon {
                    win,
                    mon_num,
                    w,
                    h,
                    mapped,
                    basew: p_i32(6, "basew")?,
                    baseh: p_i32(7, "baseh")?,
                    incw: p_i32(8, "incw")?,
                    inch: p_i32(9, "inch")?,
                    maxw: p_i32(10, "maxw")?,
                    maxh: p_i32(11, "maxh")?,
                    minw: p_i32(12, "minw")?,
                    minh: p_i32(13, "minh")?,
                    mina,
                    maxa,
                });
            }
            other => return Err(format!("line {lineno}: unknown record {other:?}")),
        }
    }

    if !saw_global {
        return Err("missing GLOBAL record".to_string());
    }

    Ok(ReloadState {
        selmon_num,
        last_layout,
        stext,
        mons,
        clients,
        systray_icons,
    })
}

/// Resolve the executable path to `exec()` on reload, handling Linux's `" (deleted)"`
/// suffix when the running binary was replaced on disk (e.g. by `just install`).
pub fn resolve_restart_program(current_exe: Option<&Path>, argv0: Option<&str>) -> PathBuf {
    if let Some(exe) = current_exe {
        if let Some(s) = exe.to_str()
            && let Some(stripped) = s.strip_suffix(DELETED_SUFFIX)
        {
            let candidate = PathBuf::from(stripped);
            if candidate.is_file() {
                return candidate;
            }
        } else if exe.is_file() {
            return exe.to_path_buf();
        }
    }
    if let Some(a0) = argv0
        && !a0.is_empty()
    {
        return PathBuf::from(a0);
    }
    PathBuf::from("dwm")
}

/// Compute a private, per-display/per-PID temporary file path for reload state handoff.
pub fn reload_state_path(runtime_dir: Option<&Path>, display: Option<&str>, pid: u32) -> PathBuf {
    let base = runtime_dir
        .filter(|p| p.is_absolute() && p.is_dir())
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    let disp_sanitized: String = display
        .unwrap_or("default")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    base.join(format!("dwm-reload-{disp_sanitized}-{pid}.state"))
}

/// Write serialized reload state to `path` with owner-only (`0600`) permissions.
pub fn write_reload_state(path: &Path, state: &ReloadState) -> io::Result<()> {
    let data = serialize_reload_state(state);
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data.as_bytes())?;
    file.flush()
}

/// Read and immediately remove a reload state file created by [`write_reload_state`].
pub fn read_and_remove_reload_state(path: &Path) -> Result<ReloadState, String> {
    let content = fs::read_to_string(path);
    let _ = fs::remove_file(path);
    let content = content.map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    deserialize_reload_state(&content)
}

fn sanitize_tagset(ts: u32, tag_mask: u32) -> u32 {
    let masked = ts & tag_mask;
    if masked != 0 { masked } else { 1 & tag_mask }
}

fn sanitize_vec_len<T: Clone>(saved: &[T], target_len: usize, fill: T) -> Vec<T> {
    let mut out = Vec::with_capacity(target_len);
    for i in 0..target_len {
        out.push(saved.get(i).cloned().unwrap_or_else(|| fill.clone()));
    }
    out
}

impl<B: X11Backend> WindowManager<B> {
    /// Capture the full live window manager state for transfer across an in-place reload.
    pub fn export_reload_state(&self) -> ReloadState {
        let mon_num_by_id = |id: MonId| self.state.mons.get(id).map_or(0, |m| m.num);
        let selmon_num = mon_num_by_id(self.state.selmon);

        let mons = self
            .state
            .mons
            .iter()
            .map(|m| SavedMonitor {
                num: m.num,
                seltags: m.seltags,
                sellt: m.sellt,
                tagset0: m.tagset0,
                tagset1: m.tagset1,
                showbar: m.showbar,
                topbar: m.topbar,
                mfact: m.mfact,
                nmaster: m.nmaster,
                lt0: m.lt0,
                lt1: m.lt1,
                pertag: m.pertag.clone(),
                sel: m.sel,
                clients: m.clients.clone(),
                stack: m.stack.clone(),
            })
            .collect();

        let mut clients: Vec<SavedClient> = self
            .state
            .clients
            .values()
            .map(|c| SavedClient {
                win: c.win,
                mon_num: mon_num_by_id(c.mon),
                tags: c.tags,
                x: c.x,
                y: c.y,
                w: c.w,
                h: c.h,
                oldx: c.oldx,
                oldy: c.oldy,
                oldw: c.oldw,
                oldh: c.oldh,
                bw: c.bw,
                oldbw: c.oldbw,
                floatborderpx: c.floatborderpx,
                hasfloatbw: c.hasfloatbw,
                isfloating: c.isfloating,
                oldstate: c.oldstate,
                isfullscreen: c.isfullscreen,
                issticky: c.issticky,
                isurgent: c.isurgent,
                isfixed: c.isfixed,
                neverfocus: c.neverfocus,
            })
            .collect();
        clients.sort_by_key(|c| c.win);

        let systray_icons = self
            .state
            .systray_icons
            .iter()
            .map(|ic| SavedSystrayIcon {
                win: ic.win,
                mon_num: mon_num_by_id(ic.mon),
                w: ic.w,
                h: ic.h,
                mapped: ic.mapped,
                basew: ic.basew,
                baseh: ic.baseh,
                incw: ic.incw,
                inch: ic.inch,
                maxw: ic.maxw,
                maxh: ic.maxh,
                minw: ic.minw,
                minh: ic.minh,
                mina: ic.mina,
                maxa: ic.maxa,
            })
            .collect();

        ReloadState {
            selmon_num,
            last_layout: self.state.last_layout,
            stext: self.state.stext.clone(),
            mons,
            clients,
            systray_icons,
        }
    }

    /// Release WM ownership and background threads for an in-place `exec()` reload while
    /// preserving live clients (mapped/offscreen/WM_STATE) and reparenting systray icons to `root`.
    pub(super) fn cleanup_for_restart(&mut self) {
        self.x11.set_wake_stream(None);
        if let Some(mut worker) = self.bar_worker.take() {
            worker.stop();
        }
        if let Some(mut handle) = self.autostart_handle.take() {
            handle.stop();
        }

        let client_wins: Vec<(Window, i32)> = self
            .state
            .clients
            .values()
            .map(|c| (c.win, c.oldbw))
            .collect();
        if !client_wins.is_empty() {
            self.x11.grab_server();
            self.x11.set_error_handler_mode(ErrorHandlerMode::Dummy);
            for (win, oldbw) in client_wins {
                self.x11.select_input(win, NO_EVENT_MASK);
                self.x11.ungrab_button(ANY_BUTTON, ANY_MODIFIER, win);
                self.x11
                    .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, oldbw, NONE_WIN, 0);
            }
            self.x11.sync(false);
            self.x11.set_error_handler_mode(ErrorHandlerMode::Normal);
            self.x11.ungrab_server();
        }

        let root = self.x11.root();
        let tray_wins: Vec<Window> = self.state.systray_icons.iter().map(|ic| ic.win).collect();
        if !tray_wins.is_empty() {
            self.x11.grab_server();
            self.x11.set_error_handler_mode(ErrorHandlerMode::Dummy);
            for tw in tray_wins {
                self.x11.select_input(tw, NO_EVENT_MASK);
                self.x11.unmap_window(tw);
                self.x11.reparent_window(tw, root, 0, 0);
            }
            self.x11.sync(false);
            self.x11.set_error_handler_mode(ErrorHandlerMode::Normal);
            self.x11.ungrab_server();
        }

        self.x11.ungrab_key(ANY_KEY, ANY_MODIFIER, root);
        for m in &self.state.mons {
            if m.barwin != NONE_WIN {
                self.x11.unmap_window(m.barwin);
                self.x11.destroy_window(m.barwin);
            }
        }
        if self.state.cfg.show_systray
            && let Some(tw) = self.state.systray_win.take()
        {
            self.x11.unmap_window(tw);
            self.x11.destroy_window(tw);
        }
        self.x11.destroy_window(self.state.wmcheckwin);
        self.x11.sync(false);
        self.x11.set_input_focus(POINTER_ROOT);
    }

    fn adopt_saved_client(&mut self, saved: &SavedClient, target_mon: MonId) {
        let tag_mask = self.state.cfg.tag_mask();
        let tags = sanitize_tagset(saved.tags, tag_mask);

        let mut c = Client::new(saved.win);
        c.mon = target_mon;
        c.tags = tags;
        c.x = saved.x;
        c.y = saved.y;
        c.w = saved.w.max(1);
        c.h = saved.h.max(1);
        c.oldx = saved.oldx;
        c.oldy = saved.oldy;
        c.oldw = saved.oldw.max(1);
        c.oldh = saved.oldh.max(1);
        c.bw = saved.bw;
        c.oldbw = saved.oldbw;
        c.floatborderpx = saved.floatborderpx;
        c.hasfloatbw = saved.hasfloatbw;
        c.isfloating = saved.isfloating;
        c.oldstate = saved.oldstate;
        c.isfullscreen = saved.isfullscreen;
        c.issticky = saved.issticky;
        c.isurgent = saved.isurgent;
        c.isfixed = saved.isfixed;
        c.neverfocus = saved.neverfocus;

        let win = saved.win;
        self.state.clients.insert(win, c);
        self.update_title(win);
        self.update_size_hints(win);
        self.update_wm_hints(win);
        if let Some(cl) = self.state.clients.get_mut(&win) {
            // Preserve saved urgency/fullscreen/floating/fixed flags across reload.
            cl.isurgent = cl.isurgent || saved.isurgent;
            cl.isfullscreen = saved.isfullscreen;
            cl.isfloating = saved.isfloating;
            cl.oldstate = saved.oldstate;
            cl.isfixed = cl.isfixed || saved.isfixed;
            cl.bw = if saved.isfullscreen {
                0
            } else {
                self.state.cfg.borderpx
            };
        }

        let init_bw = self
            .state
            .clients
            .get(&win)
            .map_or(self.state.cfg.borderpx, Client::effective_border_width);
        self.x11
            .configure_window(win, CW_BORDER_WIDTH, 0, 0, 0, 0, init_bw, NONE_WIN, 0);
        self.x11.set_window_border_scheme(win, ColorSchemeId::Norm);
        self.x11.select_input(
            win,
            ENTER_WINDOW_MASK | FOCUS_CHANGE_MASK | PROPERTY_CHANGE_MASK | STRUCTURE_NOTIFY_MASK,
        );
        self.grab_buttons(win, false);
        self.configure_win(win);
        if saved.isfullscreen {
            self.x11.change_prop_atoms(
                win,
                self.state.netatoms.wm_state,
                false,
                &[self.state.netatoms.wm_fullscreen],
            );
        }
        self.set_client_state(win, NORMAL_STATE);
    }

    fn redock_saved_systray_icon(&mut self, saved: &SavedSystrayIcon, tray_mon: MonId) {
        let Some(tray_win) = self.state.systray_win else {
            return;
        };
        if self.win_to_systray_icon(saved.win).is_some()
            || self.state.clients.contains_key(&saved.win)
        {
            return;
        }
        if self.x11.get_window_attributes(saved.win).is_none() {
            return;
        }
        let icon = SystrayIcon {
            win: saved.win,
            mon: tray_mon,
            x: 0,
            w: saved.w.max(1),
            h: saved.h.max(1),
            mapped: saved.mapped,
            basew: saved.basew,
            baseh: saved.baseh,
            incw: saved.incw,
            inch: saved.inch,
            maxw: saved.maxw,
            maxh: saved.maxh,
            minw: saved.minw,
            minh: saved.minh,
            mina: saved.mina,
            maxa: saved.maxa,
        };
        self.state.systray_icons.push(icon);
        self.x11.add_to_save_set(saved.win);
        self.x11.select_input(
            saved.win,
            STRUCTURE_NOTIFY_MASK | PROPERTY_CHANGE_MASK | RESIZE_REDIRECT_MASK,
        );
        self.x11.reparent_window(saved.win, tray_win, 0, 0);
        self.x11
            .change_window_back_pixel_scheme(saved.win, ColorSchemeId::Norm);
        let xembed = self.state.xatoms.xembed;
        self.send_event(
            saved.win,
            xembed,
            STRUCTURE_NOTIFY_MASK,
            [
                CURRENT_TIME,
                XEMBED_EMBEDDED_NOTIFY,
                0,
                tray_win,
                XEMBED_EMBEDDED_VERSION,
            ],
        );
        if saved.mapped {
            for msg in [XEMBED_FOCUS_IN, XEMBED_WINDOW_ACTIVATE, XEMBED_MODALITY_OFF] {
                self.send_event(
                    saved.win,
                    xembed,
                    STRUCTURE_NOTIFY_MASK,
                    [CURRENT_TIME, msg, 0, tray_win, XEMBED_EMBEDDED_VERSION],
                );
            }
            self.set_client_state(saved.win, NORMAL_STATE);
        } else {
            self.x11.unmap_window(saved.win);
            self.set_client_state(saved.win, WITHDRAWN_STATE);
        }
    }

    /// Adopt existing top-level windows while restoring full WM state (monitors, tags,
    /// per-tag layouts, tiling/stacking order, client geometry/flags, focus, status text,
    /// and embedded systray icons).
    pub fn scan_with_state(&mut self, saved: &ReloadState) {
        let tag_mask = self.state.cfg.tag_mask();
        let num_regular = self.state.cfg.tags.len();
        let pertag_len = num_regular + 1;

        self.state.last_layout = saved.last_layout;
        if !saved.stext.is_empty() {
            self.state.stext = saved.stext.clone();
        }

        let mon_by_num: HashMap<i32, MonId> = self
            .state
            .mons
            .iter()
            .enumerate()
            .map(|(id, m)| (m.num, id))
            .collect();
        let saved_mon_by_num: HashMap<i32, &SavedMonitor> =
            saved.mons.iter().map(|m| (m.num, m)).collect();

        for mid in 0..self.state.mons.len() {
            let m_num = self.state.mons[mid].num;
            let Some(sm) = saved_mon_by_num.get(&m_num) else {
                continue;
            };
            let default_lt0 = self
                .state
                .cfg
                .taglayouts
                .first()
                .copied()
                .unwrap_or(LayoutKind::Tile);
            let mfact = sm.mfact.clamp(0.05, 0.95);
            let nmaster = sm.nmaster.max(0);
            let cur_tag = sm.pertag.cur_tag.min(num_regular);
            let prev_tag = sm.pertag.prev_tag.min(num_regular);
            let pertag = Pertag {
                cur_tag,
                prev_tag,
                nmasters: sanitize_vec_len(&sm.pertag.nmasters, pertag_len, self.state.cfg.nmaster),
                mfacts: sanitize_vec_len(&sm.pertag.mfacts, pertag_len, self.state.cfg.mfact)
                    .into_iter()
                    .map(|v| v.clamp(0.05, 0.95))
                    .collect(),
                sellts: sanitize_vec_len(&sm.pertag.sellts, pertag_len, false),
                ltidxs: sanitize_vec_len(
                    &sm.pertag.ltidxs,
                    pertag_len,
                    (default_lt0, LayoutKind::Floating),
                ),
            };
            let m = &mut self.state.mons[mid];
            m.seltags = sm.seltags;
            m.sellt = sm.sellt;
            m.tagset0 = sanitize_tagset(sm.tagset0, tag_mask);
            m.tagset1 = sanitize_tagset(sm.tagset1, tag_mask);
            m.showbar = sm.showbar;
            m.topbar = sm.topbar;
            m.mfact = mfact;
            m.nmaster = nmaster;
            m.lt0 = sm.lt0;
            m.lt1 = sm.lt1;
            m.ltsymbol = m.cur_layout().symbol().to_string();
            m.pertag = pertag;
            self.update_bar_pos(mid);
            self.resize_bar_win(mid);
            if !self.state.mons[mid].showbar && self.state.mons[mid].barwin != NONE_WIN {
                self.x11.move_window(
                    self.state.mons[mid].barwin,
                    self.state.mons[mid].wx,
                    self.state.mons[mid].bar_y,
                );
            }
        }

        self.state.selmon = mon_by_num.get(&saved.selmon_num).copied().unwrap_or(0);

        let tray_win_set: HashSet<Window> = saved.systray_icons.iter().map(|ic| ic.win).collect();
        let saved_clients: HashMap<Window, &SavedClient> =
            saved.clients.iter().map(|c| (c.win, c)).collect();

        let root = self.x11.root();
        let wins = self.x11.query_tree(root);
        let mut restored_wins: HashMap<Window, MonId> = HashMap::new();
        let mut new_regular: Vec<(Window, WindowAttributes)> = Vec::new();
        let mut new_transients: Vec<(Window, WindowAttributes)> = Vec::new();

        for &w in &wins {
            if w == self.state.wmcheckwin
                || self.state.systray_win == Some(w)
                || tray_win_set.contains(&w)
                || self.state.mons.iter().any(|m| m.barwin == w)
            {
                continue;
            }
            let Some(wa) = self.x11.get_window_attributes(w) else {
                continue;
            };
            if wa.override_redirect {
                continue;
            }
            let adoptable = wa.map_state == IS_VIEWABLE
                || self.x11.get_state(w, self.state.wmatoms.state) == ICONIC_STATE;
            if !adoptable {
                continue;
            }
            if let Some(sc) = saved_clients.get(&w) {
                let target_mon = mon_by_num.get(&sc.mon_num).copied().unwrap_or(0);
                self.adopt_saved_client(sc, target_mon);
                restored_wins.insert(w, target_mon);
            } else if self.x11.get_transient_for_hint(w).is_some() {
                new_transients.push((w, wa));
            } else {
                new_regular.push((w, wa));
            }
        }

        // Rebuild exact client and stack ordering per monitor.
        let mut placed_clients: HashSet<Window> = HashSet::new();
        let mut placed_stack: HashSet<Window> = HashSet::new();
        for mid in 0..self.state.mons.len() {
            let m_num = self.state.mons[mid].num;
            let Some(sm) = saved_mon_by_num.get(&m_num) else {
                continue;
            };
            let mut clients_order = Vec::new();
            for &cw in &sm.clients {
                if restored_wins.get(&cw) == Some(&mid) && placed_clients.insert(cw) {
                    clients_order.push(cw);
                }
            }
            let mut stack_order = Vec::new();
            for &sw in &sm.stack {
                if restored_wins.get(&sw) == Some(&mid) && placed_stack.insert(sw) {
                    stack_order.push(sw);
                }
            }
            let sel = sm
                .sel
                .filter(|&w| restored_wins.get(&w) == Some(&mid))
                .filter(|&w| {
                    self.state.clients.get(&w).is_some_and(|c| {
                        pure::is_visible(c.tags, self.state.mons[mid].cur_tagset(), c.issticky)
                    })
                });
            let m = &mut self.state.mons[mid];
            m.clients = clients_order;
            m.stack = stack_order;
            m.sel = sel;
        }

        // Place any restored windows whose saved monitor is no longer present (fallback to target_mon).
        let mut orphan_wins: Vec<(Window, MonId)> = restored_wins
            .iter()
            .filter(|(w, _)| !placed_clients.contains(w) || !placed_stack.contains(w))
            .map(|(&w, &mid)| (w, mid))
            .collect();
        orphan_wins.sort_by_key(|&(w, _)| w);
        for (w, mid) in orphan_wins {
            if placed_clients.insert(w)
                && let Some(m) = self.state.mons.get_mut(mid)
            {
                m.clients.push(w);
            }
            if placed_stack.insert(w)
                && let Some(m) = self.state.mons.get_mut(mid)
            {
                m.stack.push(w);
            }
        }

        // Ensure visible fullscreen clients have the top-of-stack z-order and arrange all monitors.
        self.update_client_list();
        self.arrange(None);
        for (&w, &mid) in &restored_wins {
            if self.state.clients.get(&w).is_some_and(|c| {
                c.isfullscreen
                    && self
                        .state
                        .mons
                        .get(mid)
                        .is_some_and(|m| pure::is_visible(c.tags, m.cur_tagset(), c.issticky))
            }) {
                self.x11.raise_window(w);
            }
        }

        // Adopt any brand-new windows that mapped while reloading.
        for (w, wa) in new_regular {
            self.manage(w, wa);
        }
        for (w, wa) in new_transients {
            if !self.state.clients.contains_key(&w) {
                self.manage(w, wa);
            }
        }

        // Re-dock saved systray icons into the new tray window.
        if self.state.cfg.show_systray && !saved.systray_icons.is_empty() {
            self.update_systray();
            let default_tray_mon = self.systray_to_mon(None).unwrap_or(self.state.selmon);
            for ic in &saved.systray_icons {
                let tray_mon = mon_by_num
                    .get(&ic.mon_num)
                    .copied()
                    .unwrap_or(default_tray_mon);
                self.redock_saved_systray_icon(ic, tray_mon);
            }
            self.x11.sync(false);
            self.update_systray();
        }

        let sel_target = self.state.mons.get(self.state.selmon).and_then(|m| m.sel);
        self.focus(sel_target);
        self.draw_bars();
    }
}
