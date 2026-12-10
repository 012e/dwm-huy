use std::fmt;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};

use crate::frecency::FrecencyDb;
use crate::item::Item;

/// Weight applied to `ln(1 + frecency)` when blending zoxide-style frecency with
/// `nucleo-matcher` fuzzy scores.
///
/// Logarithmic scaling ensures recent/frequent selections meaningfully boost
/// comparable matches (e.g. `firefox` vs `firefox-esr`) without allowing a weak
/// scattered fuzzy match to override a tight prefix/exact match.
const FRECENCY_WEIGHT: f64 = 12.0;

pub struct FuzzyMatcher {
    matcher: Matcher,
    utf32_buf: Vec<char>,
}

impl Default for FuzzyMatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for FuzzyMatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FuzzyMatcher").finish()
    }
}

impl FuzzyMatcher {
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(NucleoConfig::DEFAULT),
            utf32_buf: Vec::new(),
        }
    }

    pub fn rank_items(
        &mut self,
        items: &[Item],
        query: &str,
        case_sensitive: bool,
        frecency: &FrecencyDb,
        now: u64,
    ) -> Vec<Item> {
        let indices = self.rank_indices(
            items,
            |item| item.text.as_str(),
            query,
            case_sensitive,
            frecency,
            now,
        );
        indices.into_iter().map(|i| items[i].clone()).collect()
    }

    pub fn rank_indices<T, F>(
        &mut self,
        items: &[T],
        text_of: F,
        query: &str,
        case_sensitive: bool,
        frecency: &FrecencyDb,
        now: u64,
    ) -> Vec<usize>
    where
        F: Fn(&T) -> &str,
    {
        let case_matching = if case_sensitive {
            CaseMatching::Respect
        } else {
            CaseMatching::Ignore
        };
        let pattern = Pattern::parse(query, case_matching, Normalization::Smart);

        if pattern.atoms.is_empty() {
            if !frecency.is_enabled() {
                return (0..items.len()).collect();
            }

            let mut scored: Vec<(usize, f64, u64)> = items
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let text = text_of(item);
                    (idx, frecency.score(text, now), frecency.last_accessed(text))
                })
                .collect();

            scored.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.0.cmp(&b.0))
            });

            return scored.into_iter().map(|(idx, _, _)| idx).collect();
        }

        let mut scored: Vec<ScoredMatch> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let text = text_of(item);
            self.utf32_buf.clear();
            let haystack = Utf32Str::new(text, &mut self.utf32_buf);

            if let Some(fuzzy_score) = pattern.score(haystack, &mut self.matcher) {
                let frec = frecency.score(text, now);
                let last = frecency.last_accessed(text);
                scored.push(ScoredMatch {
                    idx,
                    total: combined_score(fuzzy_score, frec),
                    fuzzy_score,
                    frec,
                    last,
                    text_len: text.len(),
                });
            }
        }

        scored.sort_by(|a, b| {
            b.total
                .total_cmp(&a.total)
                .then_with(|| b.fuzzy_score.cmp(&a.fuzzy_score))
                .then_with(|| b.frec.total_cmp(&a.frec))
                .then_with(|| b.last.cmp(&a.last))
                .then_with(|| a.text_len.cmp(&b.text_len))
                .then_with(|| a.idx.cmp(&b.idx))
        });

        scored.into_iter().map(|m| m.idx).collect()
    }
}

#[derive(Debug, Clone, Copy)]
struct ScoredMatch {
    idx: usize,
    total: f64,
    fuzzy_score: u32,
    frec: f64,
    last: u64,
    text_len: usize,
}

pub fn combined_score(fuzzy_score: u32, frecency: f64) -> f64 {
    let frecency_bonus = if frecency > 0.0 {
        (1.0 + frecency).ln() * FRECENCY_WEIGHT
    } else {
        0.0
    };
    fuzzy_score as f64 + frecency_bonus
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frecency::DEFAULT_MAX_AGE;

    fn rank<'a>(
        matcher: &mut FuzzyMatcher,
        items: &[&'a str],
        query: &str,
        case_sensitive: bool,
        db: &FrecencyDb,
        now: u64,
    ) -> Vec<&'a str> {
        matcher
            .rank_indices(items, |s| *s, query, case_sensitive, db, now)
            .into_iter()
            .map(|i| items[i])
            .collect()
    }

    #[test]
    fn fuzzy_matches_non_contiguous_characters() {
        let mut matcher = FuzzyMatcher::new();
        let db = FrecencyDb::disabled();
        let items = ["firefox", "alacritty", "file-roller", "ghostty"];

        let res = rank(&mut matcher, &items, "ffx", false, &db, 1_000);
        assert_eq!(res, vec!["firefox"]);

        let res = rank(&mut matcher, &items, "gty", false, &db, 1_000);
        assert_eq!(res, vec!["ghostty"]);
    }

    #[test]
    fn respects_case_sensitivity_flag() {
        let mut matcher = FuzzyMatcher::new();
        let db = FrecencyDb::disabled();
        let items = ["Firefox", "firefox"];

        let sensitive = rank(&mut matcher, &items, "Fire", true, &db, 1_000);
        assert_eq!(sensitive, vec!["Firefox"]);

        let insensitive = rank(&mut matcher, &items, "Fire", false, &db, 1_000);
        assert_eq!(insensitive.len(), 2);
    }

    #[test]
    fn empty_query_orders_by_frecency_then_stdin_order() {
        let mut matcher = FuzzyMatcher::new();
        let mut db = FrecencyDb::in_memory(DEFAULT_MAX_AGE);
        let now = 1_700_000_000;

        // "ghostty" accessed 1x recently (frecency = 1 * 4 = 4.0)
        // "firefox" accessed 3x two hours ago (frecency = 3 * 2 = 6.0)
        // "nvim" accessed 2x ten days ago (frecency = 2 / 4 = 0.5)
        db.record("ghostty", now - 60);
        for _ in 0..3 {
            db.record("firefox", now - 2 * 3600);
        }
        for _ in 0..2 {
            db.record("nvim", now - 10 * 86400);
        }

        let items = ["alacritty", "nvim", "ghostty", "firefox", "rofi"];
        let res = rank(&mut matcher, &items, "", true, &db, now);
        assert_eq!(
            res,
            vec!["firefox", "ghostty", "nvim", "alacritty", "rofi"]
        );
    }

    #[test]
    fn frecency_boosts_preferred_match_among_similar_candidates() {
        let mut matcher = FuzzyMatcher::new();
        let mut db = FrecencyDb::in_memory(DEFAULT_MAX_AGE);
        let now = 1_700_000_000;

        // Without history, shorter "chrome" beats "chromium" for query "chr"
        let items = ["chromedriver", "chromium", "chrome"];
        let without = rank(&mut matcher, &items, "chr", false, &db, now);
        assert_eq!(without[0], "chrome");

        // After using "chromium" recently, it rises to the top for "chr"
        db.record("chromium", now - 30);
        let with = rank(&mut matcher, &items, "chr", false, &db, now);
        assert_eq!(with[0], "chromium");
    }

    #[test]
    fn strong_fuzzy_match_still_beats_weak_scattered_high_frecency_match() {
        let mut matcher = FuzzyMatcher::new();
        let mut db = FrecencyDb::in_memory(DEFAULT_MAX_AGE);
        let now = 1_700_000_000;

        // Give "file-roller" a few launches, none for "firefox"
        for _ in 0..5 {
            db.record("file-roller", now - 60);
        }

        let items = ["file-roller", "firefox"];
        let res = rank(&mut matcher, &items, "firefox", false, &db, now);
        assert_eq!(res, vec!["firefox"]);
    }

    #[test]
    fn multi_token_query_supported() {
        let mut matcher = FuzzyMatcher::new();
        let db = FrecencyDb::disabled();
        let items = [
            "google-chrome-stable",
            "google-earth-pro",
            "chromium",
        ];

        let res = rank(&mut matcher, &items, "goo st", false, &db, 1_000);
        assert_eq!(res, vec!["google-chrome-stable"]);
    }
}
