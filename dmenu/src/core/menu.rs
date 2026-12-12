//! Pure interactive menu state machine (100% platform- and renderer-independent).

use unicode_segmentation::UnicodeSegmentation;

use crate::core::config::{Config, DefaultWidth};
use crate::core::fish::{
    apply_shell_completion, looks_like_shell_command, next_word_chunk, FishCompleter,
};
use crate::core::frecency::{self, FrecencyDb};
use crate::core::input::{Key, KeyEvent, Modifiers, PasteSource};
use crate::core::item::{Direction, Item, ItemKind, Items, Partition};
use crate::core::layout::{
    compute_scroll_offset, compute_vertical_layout, compute_window_geometry, MonitorRect,
    TextMeasurer,
};
use crate::core::matcher::FuzzyMatcher;
use crate::core::numbat_calc::{EvalOutcome, NumbatEvaluator, WakeCallback};

/// Action emitted by [`MenuState::handle_key`] for the platform loop to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    None,
    Redraw,
    RequestPaste(PasteSource),
    /// Normal item chosen (or raw input with Shift-Enter): record frecency, print to stdout.
    SubmitText { text: String, exit: bool },
    /// Launcher app chosen (Windows Start Menu / PATH app): record frecency, launch target.
    LaunchApp { display: String, target: String, exit: bool },
    /// Numbat result chosen: copy to clipboard.
    CopyClipboard { text: String, exit: bool },
    /// Cancelled (Escape / Ctrl-C / Ctrl-G).
    Cancel,
}

/// Complete platform-independent menu state.
#[derive(Debug)]
pub struct MenuState {
    pub config: Config,
    pub configured_lines: u32,
    pub input: String,
    pub cursor: usize,
    pub ghost_suffix: String,
    pub items: Items,
    pub matcher: FuzzyMatcher,
    pub frecency: FrecencyDb,
    pub numbat: NumbatEvaluator,
    pub fish: FishCompleter,

    // Computed layout metrics (updated by `configure_geometry` / `recompute_layout`)
    pub lrpad: i32,
    pub bh: u32,
    pub input_h: u32,
    pub list_y: i32,
    pub promptw: i32,
    pub inputw: i32,
    pub w: i32,
    pub h: i32,
    pub border_width: u32,
}

impl MenuState {
    pub fn new(config: Config, font_height: u32) -> Self {
        let frecency = if config.history_enabled {
            FrecencyDb::load(config.history_file.clone())
        } else {
            FrecencyDb::disabled()
        };
        let configured_lines = config.lines;
        Self {
            config,
            configured_lines,
            input: String::new(),
            cursor: 0,
            ghost_suffix: String::new(),
            items: Items::new(Vec::new()),
            matcher: FuzzyMatcher::new(),
            frecency,
            numbat: NumbatEvaluator::new(),
            fish: FishCompleter::new(),
            lrpad: font_height as i32,
            bh: 0,
            input_h: 0,
            list_y: 0,
            promptw: 0,
            inputw: 0,
            w: 0,
            h: 0,
            border_width: 0,
        }
    }

    pub fn set_wake_callback(&mut self, cb: WakeCallback) {
        self.numbat.set_wake_callback(cb.clone());
        self.fish.set_wake_callback(cb);
    }

    /// Poll all asynchronous providers (Numbat exchange rates, Fish completions).
    /// Returns `true` if any background state updated and the UI should redraw.
    pub fn poll_async_ready(&mut self) -> bool {
        let numbat_ready = self.numbat.poll_rates_ready();
        let fish_ready = self.fish.poll_ready();
        numbat_ready || fish_ready
    }

    /// Returns `true` while any asynchronous provider has in-flight work.
    #[allow(dead_code)]
    pub fn has_async_pending(&self) -> bool {
        self.numbat.is_loading() || self.fish.is_loading()
    }

    #[inline]
    pub fn is_fish_active(&self) -> bool {
        self.config.run_mode && self.config.fish_enabled
    }

    pub fn set_items(&mut self, items: Vec<Item>) {
        self.inputw = items.iter().map(|i| i.width).max().unwrap_or(0);
        let min_lines = if self.is_fish_active() {
            self.configured_lines as usize
        } else if self.config.numbat_enabled {
            1
        } else {
            0
        };
        self.config.lines = self
            .configured_lines
            .min((items.len().max(min_lines)) as u32);
        self.items = Items::new(items);
    }

    /// Reset query/selection for a new popup session in resident daemon mode.
    #[allow(dead_code)]
    pub fn reset_session(&mut self, fresh_items: Option<Vec<Item>>) {
        self.input.clear();
        self.cursor = 0;
        self.ghost_suffix.clear();
        self.fish.reset_session();
        if let Some(items) = fresh_items {
            self.set_items(items);
        } else {
            self.items.curr = 0;
            self.items.scroll_offset = 0;
            self.items.cached_partitions.clear();
        }
    }

    #[inline]
    pub fn is_vertical(&self) -> bool {
        self.config.lines > 0
    }

    #[inline]
    pub fn direction(&self) -> Direction {
        if self.is_vertical() {
            Direction::Vertical
        } else {
            Direction::Horizontal
        }
    }

    #[inline]
    pub fn hpad(&self) -> u32 {
        if self.is_vertical() {
            5
        } else {
            (self.lrpad / 2).max(0) as u32
        }
    }

    /// Compute vertical metrics and outer window placement `(x, y, inner_w, inner_h, border_w)`
    /// for the given monitor and font height.
    pub fn configure_geometry(
        &mut self,
        mon: MonitorRect,
        font_height: u32,
        is_embedded: bool,
    ) -> (i32, i32, i32, i32, u32) {
        self.lrpad = font_height as i32;
        let (bh, input_h, list_y, total_h) = compute_vertical_layout(
            font_height,
            self.config.render_minheight,
            self.config.lines,
            self.config.separator_height,
            self.config.item_spacing,
        );
        self.bh = bh;
        self.input_h = input_h;
        self.list_y = list_y;
        self.h = total_h;

        let center = self.config.center && !is_embedded;
        let effective_bw = if center || self.config.border_width_explicit {
            self.config.border_width
        } else {
            0
        };
        let (x, y, w, bw) = compute_window_geometry(
            mon.x,
            mon.y,
            mon.w,
            mon.h,
            total_h,
            center,
            self.config.topbar,
            self.config.window_width,
            effective_bw,
        );
        self.w = w;
        self.border_width = bw;
        (x, y, w, total_h, bw)
    }

    /// Record frecency for a selected entry (used by the platform after handling Submit/Launch).
    pub fn record_frecency(&mut self, text: &str) {
        let _ = self.frecency.record_and_save(text, frecency::now_secs());
    }

    /// Re-run matching, Numbat fallback, Fish shell fallback, horizontal/vertical partitioning,
    /// and scroll clamping. Returns `true` if there is at least one match to draw.
    pub fn update_matches<M: TextMeasurer>(&mut self, measurer: &mut M) -> bool {
        let now = frecency::now_secs();
        let fish_active = self.is_fish_active();

        self.ghost_suffix = if fish_active && !self.input.is_empty() {
            self.fish
                .history
                .suggest(&self.input, self.config.case_sensitive, &self.frecency)
                .unwrap_or_default()
        } else {
            String::new()
        };

        let shell_mode = fish_active && looks_like_shell_command(&self.input);
        let mut items_to_draw = if shell_mode {
            Vec::new()
        } else {
            self.matcher.rank_items(
                &self.items.data,
                &self.input,
                self.config.case_sensitive,
                &self.frecency,
                now,
            )
        };

        if items_to_draw.is_empty() && self.config.numbat_enabled {
            match self.numbat.eval(&self.input) {
                EvalOutcome::Value(value) => {
                    let display = format!("= {}", value);
                    let width = measurer.measure_text(&display) + self.lrpad;
                    items_to_draw.push(Item::numbat(value, width));
                }
                EvalOutcome::Loading => {
                    let display = "= loading...";
                    let width = measurer.measure_text(display) + self.lrpad;
                    items_to_draw.push(Item::numbat_loading(width));
                }
                EvalOutcome::None => {}
            }
        }

        if items_to_draw.is_empty() && fish_active && !self.input.trim().is_empty() {
            let completions = self.fish.complete(&self.input);
            let measure_widths = !self.is_vertical();
            items_to_draw.reserve(completions.len());
            for entry in completions {
                let width = if measure_widths {
                    measurer.measure_text(&entry.token) + self.lrpad
                } else {
                    0
                };
                items_to_draw.push(Item::fish_completion(
                    entry.token,
                    entry.description,
                    width,
                ));
            }
        }

        let vertical = self.is_vertical();
        let lpad = self.hpad();
        let font_h = measurer.font_height().max(1);
        let prompt_gap = if vertical {
            ((font_h as f32 * 0.3).round() as u32).max(lpad)
        } else {
            lpad
        };
        self.promptw = if !self.config.prompt.is_empty() {
            if vertical {
                measurer.measure_text(&self.config.prompt) + (lpad + prompt_gap) as i32
            } else {
                measurer.measure_text(&self.config.prompt) + self.lrpad
            }
        } else {
            0
        };

        let (eff_langle, rangle_width) = if vertical {
            (0, 0)
        } else {
            let rangle_width = measurer.measure_text(">") + self.lrpad;
            let langle_width = measurer.measure_text("<") + self.lrpad;
            let input_textw = measurer.measure_text(&self.input) + self.lrpad;

            self.inputw = match self.config.render_default_width {
                DefaultWidth::Min => items_to_draw
                    .iter()
                    .fold(0, |acc, it| acc.max(it.width))
                    .min(self.w / 3)
                    .min(input_textw),
                DefaultWidth::Items => {
                    if self.items.data.is_empty() {
                        input_textw.min(self.w / 3)
                    } else {
                        self.items
                            .data
                            .iter()
                            .fold(0, |acc, it| acc.max(it.width))
                            .min(self.w / 3)
                    }
                }
                DefaultWidth::Max => {
                    let source = if self.items.data.is_empty() {
                        &items_to_draw
                    } else {
                        &self.items.data
                    };
                    if source.is_empty() {
                        self.w - self.promptw
                    } else {
                        let idx = self.items.curr.min(source.len() - 1);
                        let mut w = self.w - self.promptw - source[idx].width;
                        if idx < source.len() - 1 {
                            w -= rangle_width;
                        }
                        if idx > 0 {
                            w -= langle_width;
                        }
                        w
                    }
                }
                DefaultWidth::Custom(pct) => (self.w as f32 * (pct as f32) / 100.0) as i32,
            };

            let eff_langle = if self.config.render_default_width != DefaultWidth::Min
                || self.config.render_default_width == DefaultWidth::Items
            {
                langle_width
            } else {
                0
            };
            (eff_langle, rangle_width)
        };

        let matched_partitions =
            self.partition_matches(items_to_draw, eff_langle, rangle_width);

        if matched_partitions.is_empty() {
            self.items.curr = 0;
            self.items.scroll_offset = 0;
            self.items.cached_partitions = matched_partitions;
            return false;
        }

        let total_matches: usize = matched_partitions.iter().map(Partition::len).sum();
        if total_matches > 0 && self.items.curr >= total_matches {
            self.items.curr = total_matches - 1;
        }

        if vertical {
            self.items.scroll_offset = compute_scroll_offset(
                self.items.scroll_offset,
                self.items.curr,
                self.config.lines as usize,
                total_matches,
            );
        }

        self.items.cached_partitions = matched_partitions;
        true
    }

    fn partition_matches(
        &self,
        input: Vec<Item>,
        langle_width: i32,
        rangle_width: i32,
    ) -> Vec<Partition> {
        match self.direction() {
            Direction::Horizontal => {
                let mut partitions = Vec::new();
                let mut partition_build = Vec::new();
                let mut x = if self.config.render_default_width == DefaultWidth::Items {
                    self.promptw + self.inputw + langle_width
                } else {
                    self.promptw + self.inputw
                };
                let mut item_iter = input.into_iter().peekable();
                while let Some(item) = item_iter.next() {
                    let precomp_width = x;
                    let leftover;
                    x += item.width;
                    let width_comp = if item_iter.peek().is_some() {
                        self.w - rangle_width
                    } else {
                        self.w
                    };
                    leftover = width_comp - precomp_width;
                    if x > width_comp || self.config.render_default_width == DefaultWidth::Max {
                        let single_page_fits = partitions.is_empty()
                            && item_iter.peek().is_none()
                            && x < self.w + rangle_width;
                        if !single_page_fits && !partition_build.is_empty() {
                            partitions.push(Partition::new(partition_build, leftover));
                            partition_build = Vec::new();
                            x = self.promptw + self.inputw + langle_width + item.width;
                        }
                    }
                    partition_build.push(item);
                }
                if !partition_build.is_empty() {
                    let leftover = if partitions.is_empty() {
                        self.w - x
                    } else {
                        self.w - x - langle_width
                    };
                    partitions.push(Partition::new(partition_build, leftover));
                }
                partitions
            }
            Direction::Vertical => input
                .chunks(self.config.lines.max(1) as usize)
                .map(|p| Partition::new(p.to_vec(), 0))
                .collect(),
        }
    }

    /// Insert pasted clipboard text at the current grapheme cursor position.
    pub fn insert_paste(&mut self, raw: &str) {
        let mut clip = String::with_capacity(raw.len());
        for ch in raw.chars() {
            match ch {
                '\r' | '\n' => {}
                '\t' => clip.push_str("    "),
                c => clip.push(c),
            }
        }
        if clip.is_empty() {
            return;
        }
        let added = clip.graphemes(true).count();
        let old = std::mem::take(&mut self.input);
        let mut iter = old.graphemes(true);
        self.input = (&mut iter).take(self.cursor).collect();
        self.input.push_str(&clip);
        self.input.push_str(&iter.collect::<String>());
        self.cursor += added;
        self.items.curr = 0;
    }

    /// Handle a platform-independent key event, mutating state and returning what the host should do.
    pub fn handle_key(&mut self, ev: KeyEvent) -> MenuAction {
        let mut key = ev.key;
        let mut mods = ev.mods;

        // First translate Emacs/readline Ctrl/Alt chords, matching classic dmenu behavior
        // plus standard Ctrl+V clipboard paste.
        if mods.ctrl || mods.alt {
            match (&key, mods.ctrl, mods.alt) {
                (Key::Char('a'), true, _) | (Key::Char('g'), false, true) => {
                    key = Key::Home;
                    mods = Modifiers::default();
                }
                (Key::Char('b'), true, _) => {
                    key = Key::Left;
                    mods = Modifiers::default();
                }
                (Key::Char('c'), true, _)
                | (Key::Char('g'), true, _)
                | (Key::Char('['), true, _) => {
                    return MenuAction::Cancel;
                }
                (Key::Char('d'), true, _) => {
                    key = Key::Delete;
                    mods = Modifiers::default();
                }
                (Key::Char('e'), true, _) | (Key::Char('G'), false, true) => {
                    key = Key::End;
                    mods = Modifiers::default();
                }
                (Key::Char('f'), true, _) => {
                    key = Key::Right;
                    mods = Modifiers::default();
                }
                (Key::Char('h'), true, _) => {
                    key = Key::Backspace;
                    mods = Modifiers::default();
                }
                (Key::Char('i'), true, _) => {
                    key = Key::Tab;
                    mods = Modifiers::default();
                }
                (Key::Char('j'), false, true) => {
                    key = Key::PageDown;
                    mods = Modifiers::default();
                }
                (Key::Char('k'), false, true) => {
                    key = Key::PageUp;
                    mods = Modifiers::default();
                }
                (Key::Char('n'), true, _) | (Key::Char('l'), false, true) => {
                    key = Key::Down;
                    mods = Modifiers::default();
                }
                (Key::Char('p'), true, _) | (Key::Char('h'), false, true) => {
                    key = Key::Up;
                    mods = Modifiers::default();
                }
                (Key::Char('j'), true, _)
                | (Key::Char('J'), true, _)
                | (Key::Char('m'), true, _)
                | (Key::Char('M'), true, _) => {
                    key = Key::Return;
                    mods.ctrl = false;
                }
                (Key::Char('k'), true, _) => {
                    // Delete to end of line
                    self.input = self.input.graphemes(true).take(self.cursor).collect();
                    self.items.curr = 0;
                    return MenuAction::Redraw;
                }
                (Key::Char('u'), true, _) => {
                    // Delete to start of line
                    self.input = self.input.graphemes(true).skip(self.cursor).collect();
                    self.cursor = 0;
                    self.items.curr = 0;
                    return MenuAction::Redraw;
                }
                (Key::Char('w'), true, _) | (Key::Backspace, true, _) => {
                    self.delete_word_left();
                    return MenuAction::Redraw;
                }
                (Key::Delete, true, _) => {
                    self.delete_word_right();
                    return MenuAction::Redraw;
                }
                (Key::Char('y'), true, _) | (Key::Char('Y'), true, _) => {
                    let src = if mods.shift {
                        PasteSource::Clipboard
                    } else {
                        PasteSource::Primary
                    };
                    return MenuAction::RequestPaste(src);
                }
                (Key::Char('v'), true, _) | (Key::Char('V'), true, _) => {
                    return MenuAction::RequestPaste(PasteSource::Clipboard);
                }
                (Key::Left, true, _) | (Key::Char('b'), false, true) => {
                    self.move_word_left();
                    return MenuAction::Redraw;
                }
                (Key::Right, true, _)
                | (Key::Right, false, true)
                | (Key::Char('f'), false, true) => {
                    let gcount = self.input.graphemes(true).count();
                    if self.cursor == gcount && !self.ghost_suffix.is_empty() {
                        self.accept_ghost_word();
                    } else {
                        self.move_word_right();
                    }
                    return MenuAction::Redraw;
                }
                (Key::Return, true, _) => {
                    // Ctrl-Return submits without exiting (dmenu multi-select convention)
                }
                _ => return MenuAction::None,
            }
        }

        self.process_key(key, mods)
    }

    fn process_key(&mut self, key: Key, mods: Modifiers) -> MenuAction {
        match key {
            Key::Escape => MenuAction::Cancel,
            Key::Return => {
                let exit = !mods.ctrl;
                if !mods.shift {
                    if let Some(selected) = self.items.selected().cloned() {
                        return match selected.kind {
                            ItemKind::Normal => MenuAction::SubmitText {
                                text: selected.text,
                                exit,
                            },
                            ItemKind::AppLaunch { target } => MenuAction::LaunchApp {
                                display: selected.text,
                                target,
                                exit,
                            },
                            ItemKind::Numbat(value) => MenuAction::CopyClipboard {
                                text: value,
                                exit,
                            },
                            ItemKind::NumbatLoading => MenuAction::None,
                            // Fish-style: Tab inserts completion, Enter runs current input as-is.
                            ItemKind::FishCompletion { .. } => MenuAction::SubmitText {
                                text: self.input.clone(),
                                exit,
                            },
                        };
                    }
                }
                MenuAction::SubmitText {
                    text: self.input.clone(),
                    exit,
                }
            }
            Key::Tab => {
                if let Some(selected) = self.items.selected().cloned() {
                    let next_input = match selected.kind {
                        ItemKind::Normal | ItemKind::AppLaunch { .. } => selected.text,
                        ItemKind::Numbat(value) => value,
                        ItemKind::NumbatLoading => return MenuAction::None,
                        ItemKind::FishCompletion { token, .. } => {
                            apply_shell_completion(&self.input, &token)
                        }
                    };
                    self.input = next_input;
                    self.cursor = self.input.graphemes(true).count();
                    self.items.curr = 0;
                    MenuAction::Redraw
                } else if !self.ghost_suffix.is_empty() {
                    self.accept_ghost_full();
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Home => {
                if !self.items.cached_partitions.is_empty() {
                    self.items.curr = 0;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::End => {
                let total = self.items.total_matches();
                if total > 0 {
                    self.items.curr = total - 1;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::PageDown => {
                if self.items.cached_partitions.is_empty() {
                    return MenuAction::None;
                }
                let (pi, p) = Partition::decompose(&self.items.cached_partitions, self.items.curr);
                if p + 1 < self.items.cached_partitions.len() {
                    self.items.curr += self.items.cached_partitions[p].len() - pi;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::PageUp => {
                if self.items.cached_partitions.is_empty() {
                    return MenuAction::None;
                }
                let (pi, p) = Partition::decompose(&self.items.cached_partitions, self.items.curr);
                if p > 0 {
                    self.items.curr -= self.items.cached_partitions[p - 1].len() + pi;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Left => {
                let gcount = self.input.graphemes(true).count();
                if !self.is_vertical() && self.cursor == gcount && self.items.curr > 0 {
                    self.items.curr -= 1;
                    MenuAction::Redraw
                } else if self.cursor > 0 {
                    self.cursor -= 1;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Right => {
                let gcount = self.input.graphemes(true).count();
                if self.cursor == gcount && !self.ghost_suffix.is_empty() {
                    self.accept_ghost_full();
                    MenuAction::Redraw
                } else if !self.is_vertical() && self.cursor == gcount {
                    if self.items.curr + 1 < self.items.total_matches() {
                        self.items.curr += 1;
                        MenuAction::Redraw
                    } else {
                        MenuAction::None
                    }
                } else if self.cursor < gcount {
                    self.cursor += 1;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Up => {
                if self.items.curr > 0 {
                    self.items.curr -= 1;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Down => {
                if self.items.curr + 1 < self.items.total_matches() {
                    self.items.curr += 1;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Backspace => {
                if self.cursor > 0 {
                    let old = std::mem::take(&mut self.input);
                    let mut iter = old.graphemes(true);
                    self.input = (&mut iter).take(self.cursor - 1).collect();
                    iter.next();
                    self.input.push_str(&iter.collect::<String>());
                    self.cursor -= 1;
                    self.items.curr = 0;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Delete => {
                let gcount = self.input.graphemes(true).count();
                if self.cursor < gcount {
                    let old = std::mem::take(&mut self.input);
                    let mut iter = old.graphemes(true);
                    self.input = (&mut iter).take(self.cursor).collect();
                    iter.next();
                    self.input.push_str(&iter.collect::<String>());
                    self.items.curr = 0;
                    MenuAction::Redraw
                } else {
                    MenuAction::None
                }
            }
            Key::Char(ch) => {
                if ch.is_control() {
                    return MenuAction::None;
                }
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                self.insert_text(s);
                MenuAction::Redraw
            }
            Key::Text(s) => {
                let filtered: String = s.chars().filter(|c| !c.is_control()).collect();
                if filtered.is_empty() {
                    return MenuAction::None;
                }
                self.insert_text(&filtered);
                MenuAction::Redraw
            }
        }
    }

    fn insert_text(&mut self, text: &str) {
        let added = text.graphemes(true).count();
        let old = std::mem::take(&mut self.input);
        let mut iter = old.graphemes(true);
        self.input = (&mut iter).take(self.cursor).collect();
        self.input.push_str(text);
        self.input.push_str(&iter.collect::<String>());
        self.cursor += added;
        self.items.curr = 0;
    }

    fn delete_word_left(&mut self) {
        let graphemes: Vec<&str> = self.input.graphemes(true).collect();
        let mut idx = self.cursor.min(graphemes.len());
        while idx > 0 && graphemes[idx - 1] == " " {
            idx -= 1;
        }
        while idx > 0 && graphemes[idx - 1] != " " {
            idx -= 1;
        }
        let mut new_input = String::with_capacity(self.input.len());
        for g in &graphemes[..idx] {
            new_input.push_str(g);
        }
        for g in &graphemes[self.cursor.min(graphemes.len())..] {
            new_input.push_str(g);
        }
        self.input = new_input;
        self.cursor = idx;
        self.items.curr = 0;
    }

    fn delete_word_right(&mut self) {
        let graphemes: Vec<&str> = self.input.graphemes(true).collect();
        let start = self.cursor.min(graphemes.len());
        let mut idx = start;
        while idx < graphemes.len() && graphemes[idx] == " " {
            idx += 1;
        }
        while idx < graphemes.len() && graphemes[idx] != " " {
            idx += 1;
        }
        let mut new_input = String::with_capacity(self.input.len());
        for g in &graphemes[..start] {
            new_input.push_str(g);
        }
        for g in &graphemes[idx..] {
            new_input.push_str(g);
        }
        self.input = new_input;
        self.items.curr = 0;
    }

    fn move_word_left(&mut self) {
        let graphemes: Vec<&str> = self.input.graphemes(true).collect();
        let mut idx = self.cursor.min(graphemes.len());
        while idx > 0 && graphemes[idx - 1] == " " {
            idx -= 1;
        }
        while idx > 0 && graphemes[idx - 1] != " " {
            idx -= 1;
        }
        self.cursor = idx;
    }

    fn accept_ghost_full(&mut self) {
        if self.ghost_suffix.is_empty() {
            return;
        }
        self.input.push_str(&self.ghost_suffix);
        self.ghost_suffix.clear();
        self.cursor = self.input.graphemes(true).count();
        self.items.curr = 0;
    }

    fn accept_ghost_word(&mut self) {
        if self.ghost_suffix.is_empty() {
            return;
        }
        let chunk = next_word_chunk(&self.ghost_suffix);
        let len = chunk.len();
        if len == 0 {
            return;
        }
        self.input.push_str(chunk);
        self.ghost_suffix.drain(..len);
        self.cursor = self.input.graphemes(true).count();
        self.items.curr = 0;
    }

    fn move_word_right(&mut self) {
        let graphemes: Vec<&str> = self.input.graphemes(true).collect();
        let mut idx = self.cursor.min(graphemes.len());
        while idx < graphemes.len() && graphemes[idx] == " " {
            idx += 1;
        }
        while idx < graphemes.len() && graphemes[idx] != " " {
            idx += 1;
        }
        self.cursor = idx;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedMeasurer;

    impl TextMeasurer for FixedMeasurer {
        fn measure_text(&mut self, text: &str) -> i32 {
            (text.chars().count() as i32) * 10
        }

        fn font_height(&self) -> u32 {
            20
        }
    }

    fn make_state(entries: &[&str]) -> MenuState {
        let mut cfg = Config::default();
        cfg.history_enabled = false;
        cfg.case_sensitive = false;
        let mut m = FixedMeasurer;
        let mut state = MenuState::new(cfg, m.font_height());
        let items = entries
            .iter()
            .map(|s| Item::normal((*s).to_owned(), m.measure_text(s) + state.lrpad))
            .collect();
        state.set_items(items);
        state.configure_geometry(MonitorRect::new(0, 0, 1920, 1080), m.font_height(), false);
        state.update_matches(&mut m);
        state
    }

    #[test]
    fn typing_and_submitting_selects_fuzzy_match() {
        let mut m = FixedMeasurer;
        let mut state = make_state(&["firefox", "alacritty", "ghostty"]);

        for ch in ['g', 't', 'y'] {
            assert_eq!(
                state.handle_key(KeyEvent::new(Key::Char(ch), Modifiers::default())),
                MenuAction::Redraw
            );
            state.update_matches(&mut m);
        }

        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Return, Modifiers::default())),
            MenuAction::SubmitText {
                text: "ghostty".to_owned(),
                exit: true,
            }
        );
    }

    #[test]
    fn numbat_fallback_triggers_copy_clipboard() {
        let mut m = FixedMeasurer;
        let mut state = make_state(&["firefox", "alacritty"]);

        for ch in "2 + 2".chars() {
            state.handle_key(KeyEvent::new(Key::Char(ch), Modifiers::default()));
        }
        assert!(state.update_matches(&mut m));

        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Return, Modifiers::default())),
            MenuAction::CopyClipboard {
                text: "4".to_owned(),
                exit: true,
            }
        );
    }

    #[test]
    fn emacs_word_editing_and_ctrl_v_paste() {
        let mut state = make_state(&["foo"]);
        state.insert_paste("hello world\n");
        assert_eq!(state.input, "hello world");
        assert_eq!(state.cursor, 11);

        let ctrl = Modifiers {
            ctrl: true,
            alt: false,
            shift: false,
        };
        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Char('w'), ctrl)),
            MenuAction::Redraw
        );
        assert_eq!(state.input, "hello ");
        assert_eq!(state.cursor, 6);

        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Char('v'), ctrl)),
            MenuAction::RequestPaste(PasteSource::Clipboard)
        );
    }

    #[test]
    fn app_launch_item_emits_launch_action() {
        let mut m = FixedMeasurer;
        let mut cfg = Config::default();
        cfg.history_enabled = false;
        let mut state = MenuState::new(cfg, m.font_height());
        state.set_items(vec![Item::app(
            "Notepad".to_owned(),
            r"C:\Windows\notepad.exe".to_owned(),
            90,
        )]);
        state.configure_geometry(MonitorRect::new(0, 0, 1920, 1080), m.font_height(), false);
        state.update_matches(&mut m);

        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Return, Modifiers::default())),
            MenuAction::LaunchApp {
                display: "Notepad".to_owned(),
                target: r"C:\Windows\notepad.exe".to_owned(),
                exit: true,
            }
        );
    }

    #[test]
    fn fish_ghost_text_on_first_word_accepts_word_and_full() {
        use crate::core::fish::{FishCompleter, FishHistory};

        let mut m = FixedMeasurer;
        let cfg = Config {
            history_enabled: false,
            run_mode: true,
            fish_enabled: true,
            ..Default::default()
        };
        let mut state = MenuState::new(cfg, m.font_height());
        state.fish = FishCompleter::with_test_provider(
            FishHistory::from_entries(vec![("firefox --private-window".to_owned(), 1_000)]),
            |_| Vec::new(),
        );
        state.set_items(vec![
            Item::normal("firefox".to_owned(), 70),
            Item::normal("alacritty".to_owned(), 90),
        ]);
        state.configure_geometry(MonitorRect::new(0, 0, 1920, 1080), m.font_height(), false);

        for ch in "fire".chars() {
            state.handle_key(KeyEvent::new(Key::Char(ch), Modifiers::default()));
        }
        assert!(state.update_matches(&mut m));
        // Still matches PATH executable AND shows Fish history ghost text
        assert_eq!(state.items.selected().unwrap().text, "firefox");
        assert_eq!(state.ghost_suffix, "fox --private-window");

        // Alt+Right accepts one word ("fox")
        let alt = Modifiers {
            ctrl: false,
            alt: true,
            shift: false,
        };
        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Right, alt)),
            MenuAction::Redraw
        );
        assert_eq!(state.input, "firefox");
        assert_eq!(state.ghost_suffix, " --private-window");

        // Right at end of line accepts remaining full suggestion
        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Right, Modifiers::default())),
            MenuAction::Redraw
        );
        assert_eq!(state.input, "firefox --private-window");
        assert!(state.ghost_suffix.is_empty());
    }

    #[test]
    fn fish_fallback_tab_completes_token_and_enter_runs_input_as_is() {
        use crate::core::fish::{FishCompleter, FishCompletionEntry, FishHistory};
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let mut m = FixedMeasurer;
        let cfg = Config {
            history_enabled: false,
            run_mode: true,
            fish_enabled: true,
            ..Default::default()
        };
        let mut state = MenuState::new(cfg, m.font_height());
        let (wake_tx, wake_rx) = mpsc::channel();
        state.fish = FishCompleter::with_test_provider(FishHistory::default(), |q| {
            if q == "git che" {
                vec![
                    FishCompletionEntry {
                        token: "checkout".to_owned(),
                        description: Some("Switch branches".to_owned()),
                    },
                    FishCompletionEntry {
                        token: "cherry-pick".to_owned(),
                        description: Some("Reapply commits".to_owned()),
                    },
                ]
            } else {
                Vec::new()
            }
        });
        state.set_wake_callback(Arc::new(move || {
            let _ = wake_tx.send(());
        }));
        state.set_items(vec![
            Item::normal("git".to_owned(), 30),
            Item::normal("git-credential".to_owned(), 140),
        ]);
        state.configure_geometry(MonitorRect::new(0, 0, 1920, 1080), m.font_height(), false);

        for ch in "git che".chars() {
            state.handle_key(KeyEvent::new(Key::Char(ch), Modifiers::default()));
        }
        // First update triggers async fish completion (not git-credential!)
        state.update_matches(&mut m);
        assert!(state.has_async_pending());
        wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("fish worker wake");
        assert!(state.poll_async_ready());
        assert!(state.update_matches(&mut m));

        assert_eq!(state.items.selected().unwrap().text, "checkout");

        // Enter runs current input as-is (Fish-like), NOT the bare token "checkout"
        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Return, Modifiers::default())),
            MenuAction::SubmitText {
                text: "git che".to_owned(),
                exit: true,
            }
        );

        // Down -> Tab replaces only the last token ("che" -> "cherry-pick ")
        state.handle_key(KeyEvent::new(Key::Down, Modifiers::default()));
        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Tab, Modifiers::default())),
            MenuAction::Redraw
        );
        assert_eq!(state.input, "git cherry-pick ");
        assert_eq!(state.cursor, state.input.len());
    }

    #[test]
    fn numbat_still_works_in_run_mode_with_fish_enabled() {
        use crate::core::fish::{FishCompleter, FishHistory};

        let mut m = FixedMeasurer;
        let cfg = Config {
            history_enabled: false,
            run_mode: true,
            fish_enabled: true,
            ..Default::default()
        };
        let mut state = MenuState::new(cfg, m.font_height());
        state.fish = FishCompleter::with_test_provider(FishHistory::default(), |_| Vec::new());
        state.set_items(vec![Item::normal("firefox".to_owned(), 70)]);
        state.configure_geometry(MonitorRect::new(0, 0, 1920, 1080), m.font_height(), false);

        for ch in "2 + 2".chars() {
            state.handle_key(KeyEvent::new(Key::Char(ch), Modifiers::default()));
        }
        assert!(state.update_matches(&mut m));
        assert_eq!(
            state.handle_key(KeyEvent::new(Key::Return, Modifiers::default())),
            MenuAction::CopyClipboard {
                text: "4".to_owned(),
                exit: true,
            }
        );
    }

    #[test]
    fn non_run_mode_does_not_activate_fish_ghost_or_completions() {
        use crate::core::fish::{FishCompleter, FishCompletionEntry, FishHistory};

        let mut m = FixedMeasurer;
        let mut state = make_state(&["yes", "no"]);
        state.fish = FishCompleter::with_test_provider(
            FishHistory::from_entries(vec![("yes --always".to_owned(), 1_000)]),
            |_| {
                vec![FishCompletionEntry {
                    token: "should-not-appear".to_owned(),
                    description: None,
                }]
            },
        );

        for ch in "ye".chars() {
            state.handle_key(KeyEvent::new(Key::Char(ch), Modifiers::default()));
        }
        state.update_matches(&mut m);
        assert!(state.ghost_suffix.is_empty());
        assert!(!state.has_async_pending());
    }
}
