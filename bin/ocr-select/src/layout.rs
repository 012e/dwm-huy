//! Spatial line/block layout and Live-Text selection model.

use std::ops::Range;

use x11_overlay::geom::Rect;

use crate::ocr::WordBox;

/// A horizontal run of OCR words belonging to the same visual line.
#[derive(Debug, Clone)]
pub struct TextLine {
    pub rect: Rect,
    pub block_id: usize,
    pub word_range: Range<usize>,
}

/// A spatial column/paragraph block of lines (keeps side-by-side tiled windows separate).
#[derive(Debug, Clone)]
pub struct TextBlock {
    pub rect: Rect,
    pub line_range: Range<usize>,
}

/// Reading-order cursor position within an [`OcrDocument`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub word_idx: usize,
    pub char_idx: usize,
}

impl TextPos {
    #[inline]
    pub const fn new(word_idx: usize, char_idx: usize) -> Self {
        Self { word_idx, char_idx }
    }
}

/// Selection expansion granularity for single/double/triple click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    Char,
    Word,
    Line,
}

/// Current user text selection state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Selection {
    #[default]
    None,
    /// Browser/PDF-style stream selection between two text positions.
    Stream {
        anchor: TextPos,
        focus: TextPos,
        anchor_block: usize,
        granularity: Granularity,
    },
    /// Rectangular marquee selection capturing all intersecting words.
    Box(Rect),
    /// Select all detected text on screen.
    All,
}

/// Indexed, reading-order OCR document built from raw [`WordBox`] detections.
#[derive(Debug, Clone, Default)]
pub struct OcrDocument {
    pub words: Vec<WordBox>,
    pub lines: Vec<TextLine>,
    pub blocks: Vec<TextBlock>,
    /// Lookup from `word_idx` -> `line_idx`.
    word_to_line: Vec<usize>,
}

struct RawLine {
    words: Vec<WordBox>,
    rect: Rect,
}

fn vertical_overlap(a: Rect, b: Rect) -> i32 {
    (a.y2().min(b.y2()) - a.y.max(b.y)).max(0)
}

fn horizontal_gap(a: Rect, b: Rect) -> i32 {
    if a.x2() <= b.x {
        b.x - a.x2()
    } else if b.x2() <= a.x {
        a.x - b.x2()
    } else {
        0
    }
}

fn vertical_gap(a: Rect, b: Rect) -> i32 {
    if a.y2() <= b.y {
        b.y - a.y2()
    } else if b.y2() <= a.y {
        a.y - b.y2()
    } else {
        0
    }
}

fn dsu_find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn dsu_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = dsu_find(parent, a);
    let rb = dsu_find(parent, b);
    if ra != rb {
        parent[rb] = ra;
    }
}

impl OcrDocument {
    /// Organize raw OCR word detections into visual lines and spatial column blocks.
    pub fn from_words(mut raw_words: Vec<WordBox>) -> Self {
        if raw_words.is_empty() {
            return Self::default();
        }

        // 1. Sort by vertical center, then x, to form horizontal bands.
        raw_words.sort_by_key(|w| (w.rect.y + w.rect.h / 2, w.rect.x));

        let mut bands: Vec<(Rect, Vec<WordBox>)> = Vec::new();
        for w in raw_words {
            let mut best_band: Option<(usize, i32)> = None;
            let w_cy = w.rect.y + w.rect.h / 2;

            for (idx, (band_rect, _)) in bands.iter().enumerate() {
                let ov = vertical_overlap(w.rect, *band_rect);
                let min_h = w.rect.h.min(band_rect.h).max(1);
                let band_cy = band_rect.y + band_rect.h / 2;
                let cy_diff = (w_cy - band_cy).abs();
                if ov * 100 >= min_h * 45 || cy_diff * 100 <= min_h * 45 {
                    let score = cy_diff;
                    if best_band.is_none_or(|(_, best_score)| score < best_score) {
                        best_band = Some((idx, score));
                    }
                }
            }

            if let Some((idx, _)) = best_band {
                bands[idx].0 = bands[idx].0.union(w.rect);
                bands[idx].1.push(w);
            } else {
                bands.push((w.rect, vec![w]));
            }
        }

        // 2. Within each horizontal band, sort left-to-right and split across large column gaps.
        let mut raw_lines: Vec<RawLine> = Vec::new();
        for (_, mut band_words) in bands {
            band_words.sort_by_key(|w| w.rect.x);
            let mut cur_words: Vec<WordBox> = Vec::new();
            let mut cur_rect = Rect::default();

            for w in band_words {
                if let Some(prev) = cur_words.last() {
                    let gap = w.rect.x - prev.rect.x2();
                    let ref_h = prev.rect.h.max(w.rect.h).max(12);
                    let max_word_gap = (ref_h * 4).max(72);
                    if gap > max_word_gap {
                        raw_lines.push(RawLine {
                            words: std::mem::take(&mut cur_words),
                            rect: cur_rect,
                        });
                        cur_rect = Rect::default();
                    }
                }
                cur_rect = cur_rect.union(w.rect);
                cur_words.push(w);
            }
            if !cur_words.is_empty() {
                raw_lines.push(RawLine {
                    words: cur_words,
                    rect: cur_rect,
                });
            }
        }

        // 3. Group nearby lines into spatial blocks (keeps side-by-side dwm windows isolated).
        let n_lines = raw_lines.len();
        let mut parent: Vec<usize> = (0..n_lines).collect();
        for i in 0..n_lines {
            for j in (i + 1)..n_lines {
                let a = raw_lines[i].rect;
                let b = raw_lines[j].rect;
                let h_ref = a.h.max(b.h).max(12);
                let v_gap = vertical_gap(a, b);
                let h_gap = horizontal_gap(a, b);
                // Lines belong to the same block if vertically close and horizontally overlapping/near.
                let max_v_gap = (h_ref * 5 / 2).max(32);
                let max_h_gap = (h_ref * 2).max(28);
                if v_gap <= max_v_gap && h_gap <= max_h_gap {
                    dsu_union(&mut parent, i, j);
                }
            }
        }

        let mut groups: std::collections::HashMap<usize, Vec<usize>> =
            std::collections::HashMap::new();
        for i in 0..n_lines {
            let root = dsu_find(&mut parent, i);
            groups.entry(root).or_default().push(i);
        }

        // Compute block rects and sort lines top-to-bottom within each block.
        let mut block_entries: Vec<(Rect, Vec<usize>)> = groups
            .into_values()
            .map(|mut idxs| {
                idxs.sort_by_key(|&i| (raw_lines[i].rect.y, raw_lines[i].rect.x));
                let mut brect = Rect::default();
                for &i in &idxs {
                    brect = brect.union(raw_lines[i].rect);
                }
                (brect, idxs)
            })
            .collect();

        // Reading order across blocks: column-major for side-by-side blocks, top-to-bottom otherwise.
        block_entries.sort_by_key(|(r, _)| (r.x / 180, r.y, r.x));

        // 4. Flatten into reading-order arrays.
        let mut raw_slots: Vec<Option<RawLine>> = raw_lines.into_iter().map(Some).collect();
        let mut words = Vec::new();
        let mut lines = Vec::new();
        let mut blocks = Vec::new();
        let mut word_to_line = Vec::new();

        for (block_id, (brect, line_idxs)) in block_entries.into_iter().enumerate() {
            let line_start = lines.len();
            for li in line_idxs {
                let Some(raw_line) = raw_slots[li].take() else {
                    continue;
                };
                let line_idx = lines.len();
                let word_start = words.len();
                for w in raw_line.words {
                    words.push(w);
                    word_to_line.push(line_idx);
                }
                let word_end = words.len();
                lines.push(TextLine {
                    rect: raw_line.rect,
                    block_id,
                    word_range: word_start..word_end,
                });
            }
            let line_end = lines.len();
            blocks.push(TextBlock {
                rect: brect,
                line_range: line_start..line_end,
            });
        }

        Self {
            words,
            lines,
            blocks,
            word_to_line,
        }
    }

    /// Replace all words intersecting `region` with `new_words` and rebuild the layout.
    pub fn replace_region(&mut self, region: Rect, new_words: Vec<WordBox>) {
        let mut combined: Vec<WordBox> = self
            .words
            .iter()
            .filter(|w| !w.rect.intersects(region))
            .cloned()
            .collect();
        combined.extend(new_words);
        *self = Self::from_words(combined);
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    #[inline]
    pub fn word_line(&self, word_idx: usize) -> usize {
        self.word_to_line[word_idx]
    }

    #[inline]
    pub fn word_block(&self, word_idx: usize) -> usize {
        self.lines[self.word_to_line[word_idx]].block_id
    }

    /// Hit-test a screen point against detected word boxes (with small comfortable padding).
    pub fn hit_word(&self, px: i32, py: i32) -> Option<usize> {
        // First check exact containment.
        for (i, w) in self.words.iter().enumerate() {
            if w.rect.contains(px, py) {
                return Some(i);
            }
        }
        // Fallback: padded check (feels natural between characters/spaces on a line).
        let mut best: Option<(usize, i64)> = None;
        for (i, w) in self.words.iter().enumerate() {
            if w.rect.contains_padded(px, py, 6, 4) {
                let cx = w.rect.x + w.rect.w / 2;
                let cy = w.rect.y + w.rect.h / 2;
                let dist =
                    (px - cx) as i64 * (px - cx) as i64 + (py - cy) as i64 * (py - cy) as i64;
                if best.is_none_or(|(_, bd)| dist < bd) {
                    best = Some((i, dist));
                }
            }
        }
        best.map(|(i, _)| i)
    }

    /// Check if pointer is over any line (including inter-word spaces) for I-beam cursor feedback.
    pub fn is_over_text(&self, px: i32, py: i32) -> bool {
        self.lines
            .iter()
            .any(|l| l.rect.contains_padded(px, py, 6, 4))
    }

    /// Resolve a screen point to the nearest [`TextPos`] for drag selection.
    ///
    /// When `preferred_block` is provided and the pointer remains near that block's horizontal
    /// span, selection stays anchored inside that block (preventing drift into adjacent tiled windows).
    pub fn text_pos_at(
        &self,
        px: i32,
        py: i32,
        preferred_block: Option<usize>,
    ) -> Option<(TextPos, usize)> {
        if self.lines.is_empty() {
            return None;
        }

        // Decide candidate line range: stick to preferred block unless pointer clearly leaves it.
        let line_range = if let Some(bid) = preferred_block
            && let Some(blk) = self.blocks.get(bid)
        {
            if px >= blk.rect.x - 48 && px <= blk.rect.x2() + 48 {
                blk.line_range.clone()
            } else if let Some(hit_b) = self
                .blocks
                .iter()
                .position(|b| b.rect.contains_padded(px, py, 12, 12))
            {
                self.blocks[hit_b].line_range.clone()
            } else {
                blk.line_range.clone()
            }
        } else {
            // Find exact line hit first.
            if let Some(wi) = self.hit_word(px, py) {
                let ch = self.words[wi].char_index_at_x(px);
                return Some((TextPos::new(wi, ch), self.word_block(wi)));
            }
            if let Some(li) = self
                .lines
                .iter()
                .position(|l| l.rect.contains_padded(px, py, 6, 4))
            {
                let line = &self.lines[li];
                let pos = self.pos_in_line(li, px);
                return Some((pos, line.block_id));
            }
            return None;
        };

        // Find the line in `line_range` closest vertically to `py`.
        let mut best_line = line_range.start;
        let mut best_dist = i64::MAX;
        for li in line_range {
            let lr = self.lines[li].rect;
            let dy = if py < lr.y {
                (lr.y - py) as i64
            } else if py >= lr.y2() {
                (py - lr.y2() + 1) as i64
            } else {
                0
            };
            let dx = if px < lr.x {
                (lr.x - px) as i64
            } else if px >= lr.x2() {
                (px - lr.x2() + 1) as i64
            } else {
                0
            };
            // Strongly weight vertical distance so dragging down steps line-by-line cleanly.
            let score = dy * 8 + dx;
            if score < best_dist {
                best_dist = score;
                best_line = li;
            }
        }

        let pos = self.pos_in_line(best_line, px);
        Some((pos, self.lines[best_line].block_id))
    }

    fn pos_in_line(&self, line_idx: usize, px: i32) -> TextPos {
        let range = self.lines[line_idx].word_range.clone();
        if px <= self.words[range.start].rect.x {
            return TextPos::new(range.start, 0);
        }
        let last = range.end - 1;
        if px >= self.words[last].rect.x2() {
            return TextPos::new(last, self.words[last].char_count);
        }
        for wi in range.clone() {
            let w = &self.words[wi];
            if px <= w.rect.x2() {
                if px < w.rect.x {
                    return TextPos::new(wi, 0);
                }
                return TextPos::new(wi, w.char_index_at_x(px));
            }
            // Between this word and the next word: snap to the closer boundary.
            if wi + 1 < range.end {
                let next = &self.words[wi + 1];
                let mid = (w.rect.x2() + next.rect.x) / 2;
                if px < mid {
                    return TextPos::new(wi, w.char_count);
                }
            }
        }
        TextPos::new(last, self.words[last].char_count)
    }

    /// Expand a stream selection according to its granularity (`Char`, `Word`, `Line`)
    /// and return ordered `(start, end)` endpoints.
    fn normalized_stream_bounds(
        &self,
        anchor: TextPos,
        focus: TextPos,
        granularity: Granularity,
    ) -> (TextPos, TextPos) {
        let (lo, hi) = if anchor <= focus {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        if self.words.is_empty() {
            return (lo, hi);
        }
        let max_w = self.words.len() - 1;
        match granularity {
            Granularity::Char => {
                let lo_w = lo.word_idx.min(max_w);
                let hi_w = hi.word_idx.min(max_w);
                (
                    TextPos::new(lo_w, lo.char_idx.min(self.words[lo_w].char_count)),
                    TextPos::new(hi_w, hi.char_idx.min(self.words[hi_w].char_count)),
                )
            }
            Granularity::Word => {
                let s_w = lo.word_idx.min(max_w);
                let e_w = hi.word_idx.min(max_w);
                (
                    TextPos::new(s_w, 0),
                    TextPos::new(e_w, self.words[e_w].char_count),
                )
            }
            Granularity::Line => {
                let lo_line = self.word_line(lo.word_idx.min(max_w));
                let hi_line = self.word_line(hi.word_idx.min(max_w));
                let first_w = self.lines[lo_line].word_range.start;
                let last_w = self.lines[hi_line].word_range.end - 1;
                (
                    TextPos::new(first_w, 0),
                    TextPos::new(last_w, self.words[last_w].char_count),
                )
            }
        }
    }

    /// Return the screen rectangles that should be highlighted for `sel`.
    pub fn selected_rects(&self, sel: &Selection) -> Vec<Rect> {
        if self.words.is_empty() {
            return Vec::new();
        }
        match sel {
            Selection::None => Vec::new(),
            Selection::All => self.words.iter().map(|w| w.rect).collect(),
            Selection::Box(rect) => {
                if rect.w < 3 && rect.h < 3 {
                    return Vec::new();
                }
                self.words
                    .iter()
                    .filter(|w| w.rect.intersects(*rect))
                    .map(|w| w.rect)
                    .collect()
            }
            Selection::Stream {
                anchor,
                focus,
                granularity,
                ..
            } => {
                let (start, end) = self.normalized_stream_bounds(*anchor, *focus, *granularity);
                if start >= end {
                    return Vec::new();
                }
                let mut rects = Vec::new();
                let last = end.word_idx.min(self.words.len() - 1);
                for (wi, w) in self
                    .words
                    .iter()
                    .enumerate()
                    .take(last + 1)
                    .skip(start.word_idx)
                {
                    let cs = if wi == start.word_idx {
                        start.char_idx
                    } else {
                        0
                    };
                    let ce = if wi == end.word_idx {
                        end.char_idx
                    } else {
                        w.char_count
                    };
                    let r = w.char_range_rect(cs, ce);
                    if !r.is_empty() {
                        rects.push(r);
                    }
                }
                rects
            }
        }
    }

    /// Assemble the selected text in clean reading order (spaces within lines, newlines between lines).
    pub fn selected_text(&self, sel: &Selection) -> String {
        if self.words.is_empty() {
            return String::new();
        }
        match sel {
            Selection::None => String::new(),
            Selection::All => self.join_word_slices(
                self.words
                    .iter()
                    .enumerate()
                    .map(|(i, w)| (i, w.text.as_str())),
            ),
            Selection::Box(rect) => {
                if rect.w < 3 && rect.h < 3 {
                    return String::new();
                }
                self.join_word_slices(
                    self.words
                        .iter()
                        .enumerate()
                        .filter(|(_, w)| w.rect.intersects(*rect))
                        .map(|(i, w)| (i, w.text.as_str())),
                )
            }
            Selection::Stream {
                anchor,
                focus,
                granularity,
                ..
            } => {
                let (start, end) = self.normalized_stream_bounds(*anchor, *focus, *granularity);
                if start >= end {
                    return String::new();
                }
                let last = end.word_idx.min(self.words.len() - 1);
                let iter = (start.word_idx..=last).filter_map(|wi| {
                    let w = &self.words[wi];
                    let cs = if wi == start.word_idx {
                        start.char_idx
                    } else {
                        0
                    };
                    let ce = if wi == end.word_idx {
                        end.char_idx
                    } else {
                        w.char_count
                    };
                    let slice = w.slice_chars(cs, ce);
                    if slice.is_empty() {
                        None
                    } else {
                        Some((wi, slice))
                    }
                });
                self.join_word_slices(iter)
            }
        }
    }

    fn join_word_slices<'a>(&self, slices: impl Iterator<Item = (usize, &'a str)>) -> String {
        let mut out = String::new();
        let mut prev_line: Option<usize> = None;
        let mut prev_block: Option<usize> = None;

        for (wi, text) in slices {
            let line = self.word_line(wi);
            let block = self.word_block(wi);
            if let Some(pl) = prev_line {
                if Some(block) != prev_block {
                    out.push_str("\n\n");
                } else if line != pl {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            out.push_str(text);
            prev_line = Some(line);
            prev_block = Some(block);
        }
        out
    }
}
