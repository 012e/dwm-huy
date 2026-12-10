#[allow(unused_imports)]
use crate::clapflags::CLAP_FLAGS;
use crate::drw::Drw;
#[allow(unused_imports)]
use crate::item::{Item, ItemKind, MatchCode};
#[allow(unused_imports)]
use crate::result::*;

#[allow(unused_imports)]
use regex::{Regex, RegexBuilder};

use crate::config::ConfigDefault;
use crate::config::DefaultWidth;
use crate::config::Schemes::*;
use crate::config::WindowWidth;
use crate::frecency;
use crate::numbat_calc::{self, EvalOutcome};
use std::path::PathBuf;

impl Drw {
    /**
     * When taking input from stdin, apply post-processing
     */
    pub fn format_stdin(&mut self, lines: Vec<String>) -> CompResult<Vec<String>> {
        Ok(lines)
    }

    /**
     * Every time the input is drawn, how should it be presented?
     * Does it need additional processing?
     */
    pub fn format_input(&mut self) -> CompResult<String> {
        Ok(self.input.clone())
    }

    /**
     * What to do when printing to stdout / program termination?
     *
     * Args:
     * - output: what's being processed
     * - recommendation: is exiting recommended? C-Enter will not normally exit
     *
     * Returns - true if program should exit
     */
    pub fn dispose(&mut self, output: String, recommendation: bool) -> CompResult<bool> {
        let _ = self.frecency.record_and_save(&output, frecency::now_secs());
        println!("{}", output);
        Ok(recommendation)
    }

    pub fn dispose_item(&mut self, item: Item, recommendation: bool) -> CompResult<bool> {
        match item.kind {
            ItemKind::Normal => self.dispose(item.text, recommendation),
            ItemKind::Numbat(value) => {
                numbat_calc::copy_to_clipboard(&value).map_err(|err| {
                    Die::Stderr(format!("dmenu: failed to copy numbat result: {}", err))
                })?;
                Ok(recommendation)
            }
            // Ignore Enter while exchange rates are still loading.
            ItemKind::NumbatLoading => Ok(false),
        }
    }

    /**
     * The following is called immediatly after gen_matches, taking its unwrapped output
     *
     * This is particularly useful for doing something based on a match method defined
     * elsewhere. For example, if any matched items contain a key, highlight them,
     * but still allow a custom matching algorithm (such as from the fuzzy plugin)
     */
    pub fn postprocess_matches(&mut self, items: Vec<Item>) -> CompResult<Vec<Item>> {
        Ok(items)
    }

    /**
     * Every time the input changes, what items should be shown
     * And, how should they be shown?
     *
     * Returns - Vector of items to be drawn
     */
    pub fn gen_matches(&mut self) -> CompResult<Vec<Item>> {
        let items = &self.items.as_ref().unwrap().data;
        let now = frecency::now_secs();
        let matches = self.matcher.rank_items(
            items,
            &self.input,
            self.config.case_sensitive,
            &self.frecency,
            now,
        );
        if matches.is_empty() && self.config.numbat_enabled {
            match self.numbat.eval(&self.input) {
                EvalOutcome::Value(value) => return Ok(vec![Item::numbat(value, self)?]),
                EvalOutcome::Loading => return Ok(vec![Item::numbat_loading(self)?]),
                EvalOutcome::None => {}
            }
        }
        Ok(matches)
    }
}

/// The following are the default config values, loaded just after program init
impl ConfigDefault {
    pub fn lines() -> u32 {
        7
    }
    pub fn topbar() -> bool {
        true
    }
    pub fn center() -> bool {
        true
    }
    pub fn window_width() -> WindowWidth {
        WindowWidth::Percent(20)
    }
    pub fn border_width() -> u32 {
        3
    }
    pub fn separator_height() -> u32 {
        2
    }
    pub fn item_spacing() -> u32 {
        2
    }
    pub fn prompt() -> String {
        String::new()
    }
    pub fn fontstrings() -> Vec<String> {
        vec!["Iosevka Nerd Font:size=20".to_owned()]
    }
    pub fn fast() -> bool {
        false
    }
    pub fn embed() -> u64 {
        0
    }
    pub fn case_sensitive() -> bool {
        true
    }
    pub fn mon() -> i32 {
        -1
    }
    pub fn colors() -> [[[u8; 8]; 2]; SchemeLast as usize] {
        /*                         [  fg             bg         ]*/
        let mut arr = [[[0; 8]; 2]; SchemeLast as usize];
        arr[SchemeNorm as usize] = [*b"#eeeeee\0", *b"#222222\0"];
        arr[SchemeSel as usize] = [*b"#eeeeee\0", *b"#005577\0"];
        arr[SchemeOut as usize] = [*b"#000000\0", *b"#00ffff\0"];
        // SchemeBorder: ColFg = separator line, ColBg = outer window border
        arr[SchemeBorder as usize] = [*b"#225577\0", *b"#005577\0"];
        arr
    }
    pub fn nostdin() -> bool {
        false
    }
    pub fn render_minheight() -> u32 {
        4
    }
    pub fn render_overrun() -> bool {
        false
    }
    pub fn render_flex() -> bool {
        false
    }
    pub fn render_rightalign() -> bool {
        false
    }
    pub fn render_default_width() -> DefaultWidth {
        DefaultWidth::Items
    }
    pub fn history_file() -> Option<PathBuf> {
        None
    }
    pub fn history_enabled() -> bool {
        true
    }
    pub fn numbat_enabled() -> bool {
        true
    }
}
