//! Platform-independent key events and the bare-Win tap vs. chord state machine.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Escape,
    Return,
    Tab,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    Backspace,
    Delete,
    /// Printable character or ASCII letter/symbol for shortcut dispatch.
    Char(char),
    /// Multi-byte/IME text commit (e.g. dead keys or XIM string).
    #[allow(dead_code)]
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub mods: Modifiers,
}

impl KeyEvent {
    pub fn new(key: Key, mods: Modifiers) -> Self {
        Self { key, mods }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteSource {
    Primary,
    Clipboard,
}

/// Pure state machine for distinguishing a bare Windows-key tap from a `Win+<key>` chord.
///
/// Used by the Windows `WH_KEYBOARD_LL` hook so pressing and releasing `Win` alone
/// suppresses the Start Menu and toggles `dmenu`, while chords like `Win+E`, `Win+D`,
/// `Win+L`, `Win+Shift+S`, or `Win+Arrow` continue working untouched.
#[cfg(any(windows, test))]
#[derive(Debug, Default, Clone)]
pub struct WinKeyDetector {
    /// Virtual-key code of the currently held Win key (`VK_LWIN` or `VK_RWIN`), if any.
    active_win_vk: Option<u32>,
    /// True if any non-Win key was pressed while the Win key was held.
    chord_used: bool,
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinKeyAction {
    /// Let the key event pass through untouched.
    PassThrough,
    /// Bare Win tap completed: suppress Start Menu (via mask key) and toggle `dmenu`.
    TriggerToggle,
}

#[cfg(any(windows, test))]
impl WinKeyDetector {
    pub const VK_LWIN: u32 = 0x5B;
    pub const VK_RWIN: u32 = 0x5C;

    pub fn new() -> Self {
        Self::default()
    }

    /// Process a low-level keyboard event.
    ///
    /// `is_injected` should be `true` for synthetic `SendInput` events (which are ignored so
    /// our own Start-Menu-cancelling mask key never feeds back into the detector).
    pub fn on_key(&mut self, vk_code: u32, is_key_down: bool, is_injected: bool) -> WinKeyAction {
        if is_injected {
            return WinKeyAction::PassThrough;
        }

        let is_win = vk_code == Self::VK_LWIN || vk_code == Self::VK_RWIN;
        if is_win {
            if is_key_down {
                if self.active_win_vk.is_none() {
                    self.active_win_vk = Some(vk_code);
                    self.chord_used = false;
                }
                WinKeyAction::PassThrough
            } else {
                let was_bare_tap = self.active_win_vk == Some(vk_code) && !self.chord_used;
                if self.active_win_vk == Some(vk_code) {
                    self.active_win_vk = None;
                    self.chord_used = false;
                }
                if was_bare_tap {
                    WinKeyAction::TriggerToggle
                } else {
                    WinKeyAction::PassThrough
                }
            }
        } else {
            if self.active_win_vk.is_some() && is_key_down {
                self.chord_used = true;
            }
            WinKeyAction::PassThrough
        }
    }

    /// Reset internal state (e.g. if another modifier or focus transition cancels tracking).
    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.active_win_vk = None;
        self.chord_used = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_LWIN: u32 = WinKeyDetector::VK_LWIN;
    const VK_RWIN: u32 = WinKeyDetector::VK_RWIN;
    const VK_E: u32 = 0x45;
    const VK_SHIFT: u32 = 0xA0;

    #[test]
    fn bare_left_win_tap_triggers_toggle() {
        let mut d = WinKeyDetector::new();
        assert_eq!(d.on_key(VK_LWIN, true, false), WinKeyAction::PassThrough);
        // Key repeat while held should not invalidate the tap
        assert_eq!(d.on_key(VK_LWIN, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_LWIN, false, false), WinKeyAction::TriggerToggle);
    }

    #[test]
    fn bare_right_win_tap_triggers_toggle() {
        let mut d = WinKeyDetector::new();
        assert_eq!(d.on_key(VK_RWIN, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_RWIN, false, false), WinKeyAction::TriggerToggle);
    }

    #[test]
    fn win_plus_e_chord_does_not_trigger_toggle() {
        let mut d = WinKeyDetector::new();
        assert_eq!(d.on_key(VK_LWIN, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_E, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_E, false, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_LWIN, false, false), WinKeyAction::PassThrough);
    }

    #[test]
    fn win_shift_s_chord_does_not_trigger_toggle() {
        let mut d = WinKeyDetector::new();
        assert_eq!(d.on_key(VK_LWIN, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_SHIFT, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(0x53, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(0x53, false, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_SHIFT, false, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_LWIN, false, false), WinKeyAction::PassThrough);
    }

    #[test]
    fn injected_mask_key_does_not_corrupt_state() {
        let mut d = WinKeyDetector::new();
        assert_eq!(d.on_key(VK_LWIN, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(0xFF, true, true), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(0xFF, false, true), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_LWIN, false, false), WinKeyAction::TriggerToggle);
    }

    #[test]
    fn subsequent_bare_tap_after_chord_triggers_again() {
        let mut d = WinKeyDetector::new();
        d.on_key(VK_LWIN, true, false);
        d.on_key(VK_E, true, false);
        d.on_key(VK_E, false, false);
        assert_eq!(d.on_key(VK_LWIN, false, false), WinKeyAction::PassThrough);

        assert_eq!(d.on_key(VK_LWIN, true, false), WinKeyAction::PassThrough);
        assert_eq!(d.on_key(VK_LWIN, false, false), WinKeyAction::TriggerToggle);
    }
}
