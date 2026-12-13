//! Fish shell autocomplete integration:
//! - Lazy-loaded `~/.local/share/fish/fish_history` + `FrecencyDb` inline ghost-text autosuggestions.
//! - Persistent warm background `fish` worker running `complete --do-complete` asynchronously
//!   (waking the platform event loop via [`WakeCallback`]).

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::core::frecency::FrecencyDb;
use crate::core::numbat_calc::WakeCallback;

const MAX_COMPLETIONS: usize = 200;

/// Single completion candidate returned by `fish`'s `complete --do-complete`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FishCompletionEntry {
    pub token: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HistoryEntry {
    cmd: String,
    when: u64,
}

/// Lazy-loaded Fish command history (`fish_history`) for instant prefix autosuggestions.
#[derive(Debug, Default)]
pub struct FishHistory {
    path: Option<PathBuf>,
    loaded: bool,
    entries: Vec<HistoryEntry>,
}

impl FishHistory {
    pub fn new() -> Self {
        Self::with_path(default_fish_history_path())
    }

    pub fn with_path(path: Option<PathBuf>) -> Self {
        Self {
            path,
            loaded: false,
            entries: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn from_entries(entries: Vec<(String, u64)>) -> Self {
        let mut parsed: Vec<HistoryEntry> = entries
            .into_iter()
            .map(|(cmd, when)| HistoryEntry { cmd, when })
            .collect();
        parsed.sort_by_key(|e| std::cmp::Reverse(e.when));
        Self {
            path: None,
            loaded: true,
            entries: parsed,
        }
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.loaded = false;
        self.entries.clear();
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Some(ref path) = self.path {
            if let Ok(raw) = fs::read_to_string(path) {
                self.entries = parse_fish_history(&raw);
            }
        }
    }

    /// Return the dimmed ghost-text suffix extending `prefix` from the most recent matching
    /// command across both `dmenu`'s `FrecencyDb` and Fish's `fish_history`.
    pub fn suggest(
        &mut self,
        prefix: &str,
        case_sensitive: bool,
        frecency: &FrecencyDb,
    ) -> Option<String> {
        if prefix.is_empty() || prefix.trim().is_empty() {
            return None;
        }
        self.ensure_loaded();

        let mut best: Option<(String, u64, bool)> = None;

        // 1. Check dmenu's own frecency database first.
        if let Some((suffix, ts, exact_case)) =
            frecency.most_recent_prefix_match(prefix, case_sensitive)
        {
            best = Some((suffix, ts, exact_case));
        }

        // 2. Check fish_history (already sorted most-recent-first).
        let mut best_fish: Option<(String, u64, bool)> = None;
        for entry in &self.entries {
            if let Some((suffix, exact_case)) =
                strip_prefix_matched(&entry.cmd, prefix, case_sensitive)
            {
                match &best_fish {
                    None => {
                        best_fish = Some((suffix.to_owned(), entry.when, exact_case));
                        if exact_case {
                            break;
                        }
                    }
                    Some((_, _, false)) if exact_case => {
                        best_fish = Some((suffix.to_owned(), entry.when, true));
                        break;
                    }
                    _ => {}
                }
            }
        }

        if let Some(fish_cand) = best_fish {
            best = match best {
                None => Some(fish_cand),
                Some(frec_cand) => {
                    // Prefer exact-case over case-folded; otherwise prefer most recent timestamp.
                    if (fish_cand.2, fish_cand.1) > (frec_cand.2, frec_cand.1) {
                        Some(fish_cand)
                    } else {
                        Some(frec_cand)
                    }
                }
            };
        }

        best.map(|(suffix, _, _)| suffix)
    }
}

pub fn default_fish_history_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("fish").join("fish_history"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return Some(
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("fish")
                    .join("fish_history"),
            );
        }
    }
    None
}

/// Unescape a single-line Fish history `- cmd:` value.
/// Multiline commands (containing `\n` escapes) are skipped because `dmenu` is single-line.
fn unescape_fish_cmd(raw: &str) -> Option<String> {
    let raw = raw.trim_end_matches('\r');
    if raw.is_empty() {
        return None;
    }
    if !raw.contains('\\') {
        return Some(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => return None, // skip multiline command
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Parse `~/.local/share/fish/fish_history` into deduplicated entries sorted most-recent-first.
fn parse_fish_history(raw: &str) -> Vec<HistoryEntry> {
    let mut latest: HashMap<String, (u64, usize)> = HashMap::new();
    let mut current_cmd: Option<String> = None;
    let mut current_when: u64 = 0;
    let mut seq: usize = 0;

    let flush = |cmd: Option<String>,
                 when: u64,
                 seq: &mut usize,
                 map: &mut HashMap<String, (u64, usize)>| {
        if let Some(c) = cmd {
            let idx = *seq;
            *seq += 1;
            match map.get_mut(&c) {
                Some(prev) => {
                    if (when, idx) > *prev {
                        *prev = (when, idx);
                    }
                }
                None => {
                    map.insert(c, (when, idx));
                }
            }
        }
    };

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("- cmd: ") {
            flush(current_cmd.take(), current_when, &mut seq, &mut latest);
            current_cmd = unescape_fish_cmd(rest);
            current_when = 0;
        } else if let Some(rest) = line.strip_prefix("  when: ") {
            if let Ok(ts) = rest.trim().parse::<u64>() {
                current_when = ts;
            }
        }
    }
    flush(current_cmd.take(), current_when, &mut seq, &mut latest);

    let mut ordered: Vec<(String, u64, usize)> = latest
        .into_iter()
        .map(|(cmd, (when, idx))| (cmd, when, idx))
        .collect();
    ordered.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));

    ordered
        .into_iter()
        .map(|(cmd, when, _)| HistoryEntry { cmd, when })
        .collect()
}

/// Match `prefix` against the start of `candidate`, returning `(non_empty_suffix, exact_case)`.
pub fn strip_prefix_matched<'a>(
    candidate: &'a str,
    prefix: &str,
    case_sensitive: bool,
) -> Option<(&'a str, bool)> {
    if prefix.is_empty() {
        return None;
    }
    if let Some(rest) = candidate.strip_prefix(prefix) {
        if !rest.is_empty() {
            return Some((rest, true));
        }
        return None;
    }
    if case_sensitive {
        return None;
    }

    // Fast path for ASCII prefix matching
    if prefix.is_ascii() && candidate.is_ascii() {
        if candidate.len() > prefix.len() && candidate[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            return Some((&candidate[prefix.len()..], false));
        }
        return None;
    }

    // General Unicode case-insensitive prefix match
    let mut cand_iter = candidate.char_indices();
    let mut end_byte = 0usize;
    for p_ch in prefix.chars() {
        let (idx, c_ch) = cand_iter.next()?;
        if c_ch.is_ascii() && p_ch.is_ascii() {
            if !c_ch.eq_ignore_ascii_case(&p_ch) {
                return None;
            }
        } else if !c_ch.to_lowercase().eq(p_ch.to_lowercase()) {
            return None;
        }
        end_byte = idx + c_ch.len_utf8();
    }
    if end_byte < candidate.len() {
        Some((&candidate[end_byte..], false))
    } else {
        None
    }
}

/// Return the next Fish-style word chunk at the start of `ghost` (for `Alt+Right` / `Ctrl+Right`).
///
/// Consumes any leading non-alphanumeric separator characters followed by one run of
/// alphanumeric characters (e.g., `" --private-window"` -> `" --private"`, `"-window"` -> `"-window"`,
/// `"/clones/dwm-huy"` -> `"/clones"`).
pub fn next_word_chunk(ghost: &str) -> &str {
    if ghost.is_empty() {
        return "";
    }
    let mut seen_alnum = false;
    for (idx, ch) in ghost.char_indices() {
        if ch.is_alphanumeric() {
            seen_alnum = true;
        } else if seen_alnum {
            return &ghost[..idx];
        }
    }
    ghost
}

/// Returns `true` if `input` looks like a shell command with arguments, paths, pipes, or operators
/// rather than a single `$PATH` executable query.
pub fn looks_like_shell_command(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return false;
    }
    input.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '|' | ';' | '&' | '<' | '>' | '~' | '/' | '$' | '`' | '"' | '\'' | '\\'
            )
    })
}

/// Analyze the last shell token in `input`, returning `(token_start_byte, open_quote_if_unclosed)`.
pub fn last_shell_token_span(input: &str) -> (usize, Option<(usize, char)>) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut token_start = 0usize;
    let mut open_quote: Option<(usize, char)> = None;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            None => match ch {
                '\\' => escaped = true,
                '\'' | '"' => {
                    quote = Some(ch);
                    if idx == token_start {
                        open_quote = Some((idx, ch));
                    }
                }
                ' ' | '\t' | '|' | ';' | '&' | '<' | '>' | '(' | ')' => {
                    token_start = idx + ch.len_utf8();
                    open_quote = None;
                }
                _ => {}
            },
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                    open_quote = None;
                }
            }
            Some('"') => match ch {
                '\\' => escaped = true,
                '"' => {
                    quote = None;
                    open_quote = None;
                }
                _ => {}
            },
            Some(_) => {}
        }
    }

    (token_start, open_quote)
}

fn escape_unquoted_fish_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        if matches!(
            ch,
            ' ' | '\t'
                | '\''
                | '"'
                | '\\'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | ';'
                | '&'
                | '|'
                | '<'
                | '>'
                | '$'
                | '`'
                | '*'
                | '?'
                | '#'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Apply a Fish completion `token` to replace only the last shell token of `input`.
///
/// Appends a trailing space unless the completion is a directory (`/`), option assignment (`=`),
/// or continuation prefix (`:`, `,`).
pub fn apply_shell_completion(input: &str, token: &str) -> String {
    let (token_start, open_quote) = last_shell_token_span(input);
    let keep_open = token.ends_with('/')
        || token.ends_with('=')
        || token.ends_with(':')
        || token.ends_with(',');

    let mut out = String::with_capacity(input.len() + token.len() + 4);
    if let Some((qpos, qch)) = open_quote {
        out.push_str(&input[..=qpos]);
        if qch == '"' {
            for ch in token.chars() {
                if ch == '"' || ch == '\\' || ch == '$' {
                    out.push('\\');
                }
                out.push(ch);
            }
        } else {
            for ch in token.chars() {
                if ch == '\'' || ch == '\\' {
                    out.push('\\');
                }
                out.push(ch);
            }
        }
        if !keep_open {
            out.push(qch);
            out.push(' ');
        }
    } else {
        out.push_str(&input[..token_start]);
        out.push_str(&escape_unquoted_fish_token(token));
        if !keep_open {
            out.push(' ');
        }
    }
    out
}

/// Parse raw stdout of `complete --do-complete` into completion entries.
pub fn parse_fish_completions(raw: &str) -> Vec<FishCompletionEntry> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (token, description) = match line.split_once('\t') {
            Some((tok, desc)) => {
                let d = desc.trim();
                (
                    tok.to_owned(),
                    if d.is_empty() {
                        None
                    } else {
                        Some(d.to_owned())
                    },
                )
            }
            None => (line.to_owned(), None),
        };
        if !token.is_empty() {
            out.push(FishCompletionEntry { token, description });
            if out.len() >= MAX_COMPLETIONS {
                break;
            }
        }
    }
    out
}

#[derive(Debug)]
struct PendingSlot {
    latest: Option<(u64, String)>,
    shutdown: bool,
}

#[derive(Debug)]
struct CompletionResponse {
    seq: u64,
    query: String,
    entries: Vec<FishCompletionEntry>,
    worker_dead: bool,
}

struct FishWorkerHandle {
    shared: Arc<(Mutex<PendingSlot>, Condvar)>,
    rx: Receiver<CompletionResponse>,
    child: Arc<Mutex<Option<Child>>>,
    dead: Arc<AtomicBool>,
}

impl Drop for FishWorkerHandle {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            guard.latest = None;
            cvar.notify_all();
        }
        if let Ok(mut guard) = self.child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
        }
    }
}

#[cfg(test)]
type CustomProvider = Box<dyn FnMut(&str) -> Vec<FishCompletionEntry> + Send>;

/// Async Fish completion engine combining `FishHistory` and a lazily-spawned persistent `fish`
/// worker process.
pub struct FishCompleter {
    pub history: FishHistory,
    worker: Option<FishWorkerHandle>,
    wake_callback: Option<WakeCallback>,
    next_seq: u64,
    active_query: Option<String>,
    completed_query: Option<String>,
    completed_entries: Vec<FishCompletionEntry>,
    in_flight: bool,
    unavailable: bool,
    #[cfg(test)]
    custom_provider: Option<CustomProvider>,
}

impl Default for FishCompleter {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for FishCompleter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FishCompleter")
            .field("in_flight", &self.in_flight)
            .field("unavailable", &self.unavailable)
            .field("cached_count", &self.completed_entries.len())
            .finish()
    }
}

impl FishCompleter {
    pub fn new() -> Self {
        Self {
            history: FishHistory::new(),
            worker: None,
            wake_callback: None,
            next_seq: 0,
            active_query: None,
            completed_query: None,
            completed_entries: Vec::new(),
            in_flight: false,
            unavailable: false,
            #[cfg(test)]
            custom_provider: None,
        }
    }

    #[cfg(test)]
    pub fn with_test_provider<F>(history: FishHistory, provider: F) -> Self
    where
        F: FnMut(&str) -> Vec<FishCompletionEntry> + Send + 'static,
    {
        Self {
            history,
            worker: None,
            wake_callback: None,
            next_seq: 0,
            active_query: None,
            completed_query: None,
            completed_entries: Vec::new(),
            in_flight: false,
            unavailable: false,
            custom_provider: Some(Box::new(provider)),
        }
    }

    pub fn set_wake_callback(&mut self, cb: WakeCallback) {
        self.wake_callback = Some(cb);
    }

    #[allow(dead_code)]
    pub fn reset_session(&mut self) {
        self.history.reset();
        self.active_query = None;
        self.completed_query = None;
        self.completed_entries.clear();
        self.in_flight = false;
    }

    pub fn is_loading(&self) -> bool {
        self.in_flight
    }

    /// Non-blocking poll for completed background `fish` results.
    /// Returns `true` if new completions arrived and the UI should redraw.
    pub fn poll_ready(&mut self) -> bool {
        let Some(ref worker) = self.worker else {
            return false;
        };
        let mut latest_resp: Option<CompletionResponse> = None;
        loop {
            match worker.rx.try_recv() {
                Ok(resp) => latest_resp = Some(resp),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.unavailable = true;
                    self.in_flight = false;
                    self.worker = None;
                    return false;
                }
            }
        }
        let Some(resp) = latest_resp else {
            return false;
        };
        if resp.worker_dead {
            self.unavailable = true;
            self.in_flight = false;
            self.worker = None;
            return false;
        }
        if resp.seq >= self.next_seq {
            self.in_flight = false;
        }
        self.completed_query = Some(resp.query);
        self.completed_entries = resp.entries;
        true
    }

    /// Query completions for `input` without blocking.
    ///
    /// - If cached results match `input`, returns them immediately.
    /// - Otherwise dispatches the latest query to the background warm `fish` worker and returns
    ///   either filtered previous results (if refining the same token, avoiding flicker) or empty.
    pub fn complete(&mut self, input: &str) -> Vec<FishCompletionEntry> {
        self.poll_ready();

        if input.trim().is_empty() || self.unavailable {
            return Vec::new();
        }

        if self.completed_query.as_deref() == Some(input) {
            return self.completed_entries.clone();
        }

        if self.active_query.as_deref() != Some(input) {
            self.dispatch_query(input);
        }

        // While the fresh completion is in flight (<1ms warm), keep showing still-matching
        // entries if the user is just extending the same token so the list doesn't flicker.
        if let Some(ref prev_q) = self.completed_query {
            if input.starts_with(prev_q.as_str()) {
                let (prev_start, _) = last_shell_token_span(prev_q);
                let (cur_start, cur_quote) = last_shell_token_span(input);
                if prev_start == cur_start {
                    let raw_tok = if let Some((qpos, _)) = cur_quote {
                        &input[qpos + 1..]
                    } else {
                        &input[cur_start..]
                    };
                    return self
                        .completed_entries
                        .iter()
                        .filter(|e| {
                            e.token.starts_with(raw_tok)
                                || e.token
                                    .to_ascii_lowercase()
                                    .starts_with(&raw_tok.to_ascii_lowercase())
                        })
                        .cloned()
                        .collect();
                }
            }
        }

        Vec::new()
    }

    fn dispatch_query(&mut self, input: &str) {
        self.ensure_worker();
        let Some(ref worker) = self.worker else {
            return;
        };
        if worker.dead.load(Ordering::SeqCst) {
            self.unavailable = true;
            self.worker = None;
            self.in_flight = false;
            return;
        }

        self.next_seq += 1;
        let seq = self.next_seq;
        self.active_query = Some(input.to_owned());
        self.in_flight = true;

        let (lock, cvar) = &*worker.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.latest = Some((seq, input.to_owned()));
            cvar.notify_one();
        }
    }

    fn ensure_worker(&mut self) {
        if self.worker.is_some() || self.unavailable {
            return;
        }

        #[cfg(test)]
        if let Some(provider) = self.custom_provider.take() {
            self.worker = Some(spawn_custom_worker(provider, self.wake_callback.clone()));
            return;
        }

        #[cfg(unix)]
        {
            self.worker = Some(spawn_unix_fish_worker(self.wake_callback.clone()));
        }

        #[cfg(not(unix))]
        {
            self.unavailable = true;
        }
    }
}

#[cfg(test)]
fn spawn_custom_worker(
    mut provider: CustomProvider,
    wake: Option<WakeCallback>,
) -> FishWorkerHandle {
    let shared = Arc::new((
        Mutex::new(PendingSlot {
            latest: None,
            shutdown: false,
        }),
        Condvar::new(),
    ));
    let (tx, rx) = mpsc::channel();
    let child = Arc::new(Mutex::new(None));
    let dead = Arc::new(AtomicBool::new(false));
    let shared_bg = Arc::clone(&shared);
    let dead_bg = Arc::clone(&dead);

    thread::spawn(move || {
        let (lock, cvar) = &*shared_bg;
        loop {
            let task = {
                let mut guard = match lock.lock() {
                    Ok(g) => g,
                    Err(_) => break,
                };
                while guard.latest.is_none() && !guard.shutdown {
                    guard = match cvar.wait(guard) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
                if guard.shutdown {
                    break;
                }
                guard.latest.take()
            };
            let Some((seq, query)) = task else {
                continue;
            };
            let entries = provider(&query);
            if tx
                .send(CompletionResponse {
                    seq,
                    query,
                    entries,
                    worker_dead: false,
                })
                .is_err()
            {
                break;
            }
            if let Some(ref cb) = wake {
                cb();
            }
        }
        dead_bg.store(true, Ordering::SeqCst);
    });

    FishWorkerHandle {
        shared,
        rx,
        child,
        dead,
    }
}

#[cfg(unix)]
fn spawn_unix_fish_worker(wake: Option<WakeCallback>) -> FishWorkerHandle {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    const FISH_WORKER_SCRIPT: &str = r#"
set -l IFS ""
printf '\0'
while read -lz q
    complete --do-complete="$q"
    printf '\0'
end
"#;

    let shared = Arc::new((
        Mutex::new(PendingSlot {
            latest: None,
            shutdown: false,
        }),
        Condvar::new(),
    ));
    let (tx, rx): (Sender<CompletionResponse>, Receiver<CompletionResponse>) = mpsc::channel();
    let child_slot = Arc::new(Mutex::new(None));
    let dead = Arc::new(AtomicBool::new(false));

    let shared_bg = Arc::clone(&shared);
    let child_slot_bg = Arc::clone(&child_slot);
    let dead_bg = Arc::clone(&dead);

    thread::spawn(move || {
        let notify_dead = |tx: &Sender<CompletionResponse>, wake: &Option<WakeCallback>| {
            dead_bg.store(true, Ordering::SeqCst);
            let _ = tx.send(CompletionResponse {
                seq: 0,
                query: String::new(),
                entries: Vec::new(),
                worker_dead: true,
            });
            if let Some(ref cb) = wake {
                cb();
            }
        };

        let kill_and_reap = |slot: &Arc<Mutex<Option<Child>>>| {
            let taken = slot.lock().ok().and_then(|mut g| g.take());
            if let Some(mut c) = taken {
                let _ = c.kill();
                let _ = c.wait();
            }
        };

        let mut child = match Command::new("fish")
            .args(["-c", FISH_WORKER_SCRIPT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                notify_dead(&tx, &wake);
                return;
            }
        };

        let mut stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                notify_dead(&tx, &wake);
                return;
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                notify_dead(&tx, &wake);
                return;
            }
        };

        if let Ok(mut guard) = child_slot_bg.lock() {
            *guard = Some(child);
        } else {
            let _ = child.kill();
            let _ = child.wait();
            notify_dead(&tx, &wake);
            return;
        }

        // If handle was dropped while spawning, tear down immediately.
        if shared_bg.0.lock().map(|g| g.shutdown).unwrap_or(true) {
            drop(stdin);
            kill_and_reap(&child_slot_bg);
            dead_bg.store(true, Ordering::SeqCst);
            return;
        }

        let mut reader = BufReader::new(stdout);

        // Drain initial startup handshake up to the first NUL byte.
        let mut buf = Vec::with_capacity(4096);
        match reader.read_until(0, &mut buf) {
            Ok(n) if n > 0 && buf.last() == Some(&0) => {}
            _ => {
                drop(stdin);
                kill_and_reap(&child_slot_bg);
                notify_dead(&tx, &wake);
                return;
            }
        }

        let (lock, cvar) = &*shared_bg;
        'worker: loop {
            let task = {
                let mut guard = match lock.lock() {
                    Ok(g) => g,
                    Err(_) => break 'worker,
                };
                while guard.latest.is_none() && !guard.shutdown {
                    guard = match cvar.wait(guard) {
                        Ok(g) => g,
                        Err(_) => break 'worker,
                    };
                }
                if guard.shutdown {
                    break 'worker;
                }
                guard.latest.take()
            };

            let Some((seq, query)) = task else {
                break;
            };

            // NUL bytes cannot appear in `dmenu` input, but strip defensively.
            let clean_query = query.replace('\0', "");
            if stdin.write_all(clean_query.as_bytes()).is_err()
                || stdin.write_all(&[0u8]).is_err()
                || stdin.flush().is_err()
            {
                notify_dead(&tx, &wake);
                break;
            }

            buf.clear();
            match reader.read_until(0, &mut buf) {
                Ok(n) if n > 0 && buf.last() == Some(&0) => {
                    buf.pop();
                    let raw = String::from_utf8_lossy(&buf);
                    let entries = parse_fish_completions(&raw);
                    if tx
                        .send(CompletionResponse {
                            seq,
                            query,
                            entries,
                            worker_dead: false,
                        })
                        .is_err()
                    {
                        break;
                    }
                    if let Some(ref cb) = wake {
                        cb();
                    }
                }
                _ => {
                    notify_dead(&tx, &wake);
                    break;
                }
            }
        }

        drop(stdin);
        kill_and_reap(&child_slot_bg);
        dead_bg.store(true, Ordering::SeqCst);
    });

    FishWorkerHandle {
        shared,
        rx,
        child: child_slot,
        dead,
    }
}

/// Check if a file path exists (helper for tests/diagnostics).
#[allow(dead_code)]
pub fn fish_history_exists(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::frecency::DEFAULT_MAX_AGE;
    use std::time::Duration;

    #[test]
    fn parses_fish_history_dedupes_most_recent_and_skips_multiline() {
        let raw = "\
- cmd: git status
  when: 100
- cmd: echo hello\\nworld
  when: 200
- cmd: echo a\\\\b
  when: 300
- cmd: git status
  when: 400
- cmd: firefox --private-window
  when: 350
  paths:
    - /tmp
";
        let entries = parse_fish_history(raw);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].cmd, "git status");
        assert_eq!(entries[0].when, 400);
        assert_eq!(entries[1].cmd, "firefox --private-window");
        assert_eq!(entries[1].when, 350);
        assert_eq!(entries[2].cmd, r"echo a\b");
        assert_eq!(entries[2].when, 300);
    }

    #[test]
    fn history_suggest_combines_frecency_and_fish_by_recency() {
        let mut hist = FishHistory::from_entries(vec![
            ("firefox --private-window".to_owned(), 1_000),
            ("firefox --profile work".to_owned(), 900),
        ]);
        let mut frec = FrecencyDb::in_memory(DEFAULT_MAX_AGE);

        // Fish history wins when frecency is empty
        assert_eq!(
            hist.suggest("fire", true, &frec),
            Some("fox --private-window".to_owned())
        );

        // Exact equal command does not suggest empty suffix
        assert_eq!(hist.suggest("firefox --private-window", true, &frec), None);

        // Newer dmenu frecency entry beats older fish_history entry
        frec.record("firefox --new-tab https://example.com", 2_000);
        assert_eq!(
            hist.suggest("fire", true, &frec),
            Some("fox --new-tab https://example.com".to_owned())
        );

        // Case-insensitive fallback when case_sensitive = false
        assert_eq!(
            hist.suggest("FIRE", false, &frec),
            Some("fox --new-tab https://example.com".to_owned())
        );
        assert_eq!(hist.suggest("FIRE", true, &frec), None);
    }

    #[test]
    fn next_word_chunk_advances_fish_style() {
        assert_eq!(next_word_chunk("fox --private-window"), "fox");
        assert_eq!(next_word_chunk(" --private-window"), " --private");
        assert_eq!(next_word_chunk("-window"), "-window");
        assert_eq!(next_word_chunk(" ~/dotfiles/nvim"), " ~/dotfiles");
        assert_eq!(next_word_chunk("/nvim"), "/nvim");
        assert_eq!(next_word_chunk("   "), "   ");
        assert_eq!(next_word_chunk(""), "");
    }

    #[test]
    fn apply_shell_completion_replaces_only_last_token_and_escapes() {
        assert_eq!(
            apply_shell_completion("git che", "checkout"),
            "git checkout "
        );
        assert_eq!(apply_shell_completion("git ", "status"), "git status ");
        assert_eq!(
            apply_shell_completion("cd ~/dot", "~/dotfiles/"),
            "cd ~/dotfiles/"
        );
        assert_eq!(
            apply_shell_completion("ls /tmp/hel", "/tmp/hello world.txt"),
            r"ls /tmp/hello\ world.txt "
        );
        assert_eq!(
            apply_shell_completion("ls \"/tmp/hel", "/tmp/hello world.txt"),
            "ls \"/tmp/hello world.txt\" "
        );
        assert_eq!(
            apply_shell_completion("ls \"/tmp/do", "/tmp/docs/"),
            "ls \"/tmp/docs/"
        );
        assert_eq!(
            apply_shell_completion("echo hi|gr", "grep"),
            "echo hi|grep "
        );
        assert_eq!(
            apply_shell_completion("git --git-dir=/etc/hos", "--git-dir=/etc/hosts"),
            "git --git-dir=/etc/hosts "
        );
        assert_eq!(
            apply_shell_completion("ls --col", "--color="),
            "ls --color="
        );
    }

    #[test]
    fn parses_complete_do_complete_lines_with_and_without_descriptions() {
        let raw = "checkout\tCheckout and switch to a branch\n/etc/hosts\ncherry\t\n";
        let parsed = parse_fish_completions(raw);
        assert_eq!(
            parsed,
            vec![
                FishCompletionEntry {
                    token: "checkout".to_owned(),
                    description: Some("Checkout and switch to a branch".to_owned()),
                },
                FishCompletionEntry {
                    token: "/etc/hosts".to_owned(),
                    description: None,
                },
                FishCompletionEntry {
                    token: "cherry".to_owned(),
                    description: None,
                },
            ]
        );
    }

    #[test]
    fn async_completer_wakes_and_caches_results() {
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut completer = FishCompleter::with_test_provider(FishHistory::default(), |q| {
            if q == "git che" {
                vec![
                    FishCompletionEntry {
                        token: "checkout".to_owned(),
                        description: Some("Switch branches".to_owned()),
                    },
                    FishCompletionEntry {
                        token: "cherry-pick".to_owned(),
                        description: None,
                    },
                ]
            } else {
                Vec::new()
            }
        });
        completer.set_wake_callback(Arc::new(move || {
            let _ = wake_tx.send(());
        }));

        // First call dispatches async work and returns empty immediately.
        assert!(completer.complete("git che").is_empty());
        assert!(completer.is_loading());

        wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("wake callback should fire");
        assert!(completer.poll_ready());
        assert!(!completer.is_loading());

        let results = completer.complete("git che");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].token, "checkout");
    }

    #[cfg(unix)]
    #[test]
    fn live_fish_worker_completes_when_fish_installed() {
        if std::process::Command::new("fish")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_err()
        {
            return;
        }
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut completer = FishCompleter::new();
        completer.set_wake_callback(Arc::new(move || {
            let _ = wake_tx.send(());
        }));

        let _ = completer.complete("ls /etc/hos");
        wake_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("live fish worker should respond");
        assert!(completer.poll_ready());
        let results = completer.complete("ls /etc/hos");
        assert!(
            results.iter().any(|e| e.token == "/etc/hosts"),
            "expected /etc/hosts in {:?}",
            results
        );
    }
}
