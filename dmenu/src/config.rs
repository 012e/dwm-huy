use libc::{c_int, c_uint};
use std::path::PathBuf;
use x11::xlib::Window;

pub enum Schemes {
    SchemeNorm,
    SchemeSel,
    SchemeOut,
    SchemeBorder,
    SchemeLast,
}
pub enum Clrs {
    ColFg,
    ColBg,
}
pub use Clrs::*;
pub use Schemes::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowWidth {
    Percent(u8),
    Pixels(u32),
}

#[derive(Debug, PartialEq)]
pub enum DefaultWidth {
    Min,
    Items,
    Max,
    Custom(u8),
}

#[derive(Debug)]
pub struct Config {
    pub lines: c_uint,
    pub topbar: bool,
    pub center: bool,
    pub window_width: WindowWidth,
    pub border_width: u32,
    pub border_width_explicit: bool,
    pub separator_height: u32,
    pub item_spacing: u32,
    pub prompt: String,
    pub promptw: c_int,
    pub fontstrings: Vec<String>,
    pub fast: bool,
    pub embed: Window,
    pub case_sensitive: bool,
    pub mon: c_int,
    pub colors: [[[u8; 8]; 2]; SchemeLast as usize],
    pub render_minheight: u32,
    pub render_overrun: bool,
    pub render_flex: bool,
    pub render_rightalign: bool,
    pub render_default_width: DefaultWidth,
    pub nostdin: bool,
    pub history_file: Option<PathBuf>,
    pub history_enabled: bool,
    pub numbat_enabled: bool,
}

pub struct ConfigDefault {}

impl Default for Config {
    fn default() -> Self {
        Self {
            lines: ConfigDefault::lines(),
            topbar: ConfigDefault::topbar(),
            center: ConfigDefault::center(),
            window_width: ConfigDefault::window_width(),
            border_width: ConfigDefault::border_width(),
            border_width_explicit: false,
            separator_height: ConfigDefault::separator_height(),
            item_spacing: ConfigDefault::item_spacing(),
            prompt: ConfigDefault::prompt(),
            promptw: 0,
            fontstrings: ConfigDefault::fontstrings(),
            fast: ConfigDefault::fast(),
            embed: ConfigDefault::embed(),
            case_sensitive: ConfigDefault::case_sensitive(),
            mon: ConfigDefault::mon(),
            colors: ConfigDefault::colors(),
            render_minheight: ConfigDefault::render_minheight(),
            render_overrun: ConfigDefault::render_overrun(),
            render_flex: ConfigDefault::render_flex(),
            render_rightalign: ConfigDefault::render_rightalign(),
            render_default_width: ConfigDefault::render_default_width(),
            nostdin: ConfigDefault::nostdin(),
            history_file: ConfigDefault::history_file(),
            history_enabled: ConfigDefault::history_enabled(),
            numbat_enabled: ConfigDefault::numbat_enabled(),
        }
    }
}
