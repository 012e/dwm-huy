use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::config::{default_cache_dir, replace_file};

pub const DEFAULT_MAX_AGE: f64 = 10_000.0;

const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

#[derive(Debug, Clone, PartialEq)]
pub struct FrecencyEntry {
    pub rank: f64,
    pub last_accessed: u64,
}

impl FrecencyEntry {
    /// Compute zoxide-style frecency score at timestamp `now` (Unix epoch seconds).
    ///
    /// Multipliers match zoxide:
    /// - within the last hour: `rank * 4.0`
    /// - within the last day:  `rank * 2.0`
    /// - within the last week: `rank / 2.0`
    /// - older than a week:    `rank / 4.0`
    pub fn frecency(&self, now: u64) -> f64 {
        let duration = now.saturating_sub(self.last_accessed);
        if duration < HOUR {
            self.rank * 4.0
        } else if duration < DAY {
            self.rank * 2.0
        } else if duration < WEEK {
            self.rank / 2.0
        } else {
            self.rank / 4.0
        }
    }
}

#[derive(Debug, Clone)]
pub struct FrecencyDb {
    entries: HashMap<String, FrecencyEntry>,
    path: Option<PathBuf>,
    max_age: f64,
    enabled: bool,
}

impl Default for FrecencyDb {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            path: None,
            max_age: configured_max_age(),
            enabled: false,
        }
    }
}

impl FrecencyDb {
    pub fn disabled() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn in_memory(max_age: f64) -> Self {
        Self {
            entries: HashMap::new(),
            path: None,
            max_age: if max_age.is_finite() && max_age > 0.0 {
                max_age
            } else {
                DEFAULT_MAX_AGE
            },
            enabled: true,
        }
    }

    /// Load a frecency database from `path` (or the default cache path if `None`).
    /// Missing or unreadable files gracefully yield an empty database.
    pub fn load(path: Option<PathBuf>) -> Self {
        let resolved = path.or_else(default_history_path);
        let max_age = configured_max_age();
        let entries = resolved
            .as_deref()
            .and_then(|p| read_entries(p).ok())
            .unwrap_or_default();

        Self {
            entries,
            path: resolved,
            max_age,
            enabled: true,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn score(&self, item: &str, now: u64) -> f64 {
        if !self.enabled {
            return 0.0;
        }
        self.entries
            .get(item)
            .map(|e| e.frecency(now))
            .unwrap_or(0.0)
    }

    pub fn last_accessed(&self, item: &str) -> u64 {
        if !self.enabled {
            return 0;
        }
        self.entries
            .get(item)
            .map(|e| e.last_accessed)
            .unwrap_or(0)
    }

    /// Find the most recently accessed entry that strictly extends `prefix`,
    /// returning `(suffix, last_accessed, exact_case)`.
    pub fn most_recent_prefix_match(
        &self,
        prefix: &str,
        case_sensitive: bool,
    ) -> Option<(String, u64, bool)> {
        if !self.enabled || prefix.is_empty() {
            return None;
        }
        let mut best: Option<(&str, u64, bool)> = None;
        for (cmd, entry) in &self.entries {
            if let Some((suffix, exact_case)) =
                crate::core::fish::strip_prefix_matched(cmd, prefix, case_sensitive)
            {
                match best {
                    None => best = Some((suffix, entry.last_accessed, exact_case)),
                    Some((_, best_ts, best_exact)) => {
                        if (exact_case, entry.last_accessed) > (best_exact, best_ts) {
                            best = Some((suffix, entry.last_accessed, exact_case));
                        }
                    }
                }
            }
        }
        best.map(|(suffix, ts, exact)| (suffix.to_owned(), ts, exact))
    }

    #[cfg(test)]
    pub fn get(&self, item: &str) -> Option<&FrecencyEntry> {
        self.entries.get(item)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Record a selection of `item` at Unix timestamp `now` and apply zoxide-style aging.
    pub fn record(&mut self, item: &str, now: u64) {
        if !self.enabled || item.is_empty() || item.contains('\n') || item.contains('\r') {
            return;
        }

        match self.entries.get_mut(item) {
            Some(entry) => {
                entry.rank += 1.0;
                entry.last_accessed = entry.last_accessed.max(now);
            }
            None => {
                self.entries.insert(
                    item.to_owned(),
                    FrecencyEntry {
                        rank: 1.0,
                        last_accessed: now,
                    },
                );
            }
        }

        self.age();
    }

    /// Reload from disk (to avoid clobbering concurrent runs), record `item`, and persist atomically.
    pub fn record_and_save(&mut self, item: &str, now: u64) -> io::Result<()> {
        if !self.enabled || item.is_empty() || item.contains('\n') || item.contains('\r') {
            return Ok(());
        }

        if let Some(ref path) = self.path {
            if let Ok(fresh) = read_entries(path) {
                self.entries = fresh;
            }
        }

        self.record(item, now);
        self.save()
    }

    pub fn save(&self) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let path = match &self.path {
            Some(p) => p,
            None => return Ok(()),
        };
        write_entries(path, &self.entries)
    }

    /// Zoxide aging: when total rank exceeds `max_age`, scale all ranks down so their
    /// sum is ~90% of `max_age` and prune entries whose rank falls below `1.0`.
    fn age(&mut self) {
        let total_rank: f64 = self.entries.values().map(|e| e.rank).sum();
        if total_rank > self.max_age {
            let factor = 0.9 * self.max_age / total_rank;
            for entry in self.entries.values_mut() {
                entry.rank *= factor;
            }
            self.entries.retain(|_, e| e.rank >= 1.0);
        }
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn default_history_path() -> Option<PathBuf> {
    default_cache_dir().map(|dir| dir.join("frecency"))
}

fn configured_max_age() -> f64 {
    env::var("DMENU_MAXAGE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(DEFAULT_MAX_AGE)
}

fn read_entries(path: &Path) -> io::Result<HashMap<String, FrecencyEntry>> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut entries = HashMap::new();

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        if let Some((item, entry)) = parse_line(&line) {
            entries.insert(item, entry);
        }
    }

    Ok(entries)
}

fn parse_line(line: &str) -> Option<(String, FrecencyEntry)> {
    let mut parts = line.splitn(3, '\t');
    let rank = parts.next()?.parse::<f64>().ok()?;
    let last_accessed = parts.next()?.parse::<u64>().ok()?;
    let item = parts.next()?;

    if !rank.is_finite() || rank <= 0.0 || item.is_empty() {
        return None;
    }

    Some((
        item.to_owned(),
        FrecencyEntry {
            rank,
            last_accessed,
        },
    ))
}

fn write_entries(path: &Path, entries: &HashMap<String, FrecencyEntry>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let mut sorted: Vec<(&String, &FrecencyEntry)> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        b.1.last_accessed
            .cmp(&a.1.last_accessed)
            .then_with(|| a.0.cmp(b.0))
    });

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("frecency"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let write_res = (|| -> io::Result<()> {
        let file = File::create(&tmp_path)?;
        let mut writer = BufWriter::new(file);
        for (item, entry) in sorted {
            writeln!(writer, "{}\t{}\t{}", entry.rank, entry.last_accessed, item)?;
        }
        writer.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = replace_file(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn zoxide_time_bucket_multipliers() {
        let now = 1_700_000_000;
        let entry_recent = FrecencyEntry {
            rank: 4.0,
            last_accessed: now - 30 * 60,
        };
        let entry_day = FrecencyEntry {
            rank: 4.0,
            last_accessed: now - 3 * HOUR,
        };
        let entry_week = FrecencyEntry {
            rank: 4.0,
            last_accessed: now - 3 * DAY,
        };
        let entry_old = FrecencyEntry {
            rank: 4.0,
            last_accessed: now - 14 * DAY,
        };

        assert_eq!(entry_recent.frecency(now), 16.0);
        assert_eq!(entry_day.frecency(now), 8.0);
        assert_eq!(entry_week.frecency(now), 2.0);
        assert_eq!(entry_old.frecency(now), 1.0);
    }

    #[test]
    fn zoxide_aging_scales_and_prunes() {
        let mut db = FrecencyDb::in_memory(10.0);
        let now = 1_000_000;

        for _ in 0..8 {
            db.record("firefox", now);
        }
        db.record("rare-a", now);
        db.record("rare-b", now);
        assert_eq!(db.len(), 3);

        db.record("firefox", now + 10);
        assert_eq!(db.len(), 1);
        assert!(db.get("rare-a").is_none());
        assert!(db.get("rare-b").is_none());
        let ff = db.get("firefox").unwrap();
        assert!((ff.rank - 9.0 * (9.0 / 11.0)).abs() < 1e-6);
    }

    #[test]
    fn persist_and_reload_round_trip() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("dmenu-frecency-test-{}", uniq));
        let path = dir.join("frecency");

        let mut db = FrecencyDb::load(Some(path.clone()));
        db.record_and_save("firefox", 1_700_000_100).unwrap();
        db.record_and_save("alacritty\t--title foo", 1_700_000_200)
            .unwrap();
        db.record_and_save("firefox", 1_700_000_300).unwrap();

        let reloaded = FrecencyDb::load(Some(path.clone()));
        assert_eq!(reloaded.len(), 2);
        let ff = reloaded.get("firefox").unwrap();
        assert_eq!(ff.rank, 2.0);
        assert_eq!(ff.last_accessed, 1_700_000_300);
        assert!(reloaded.get("alacritty\t--title foo").is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
