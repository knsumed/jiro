//! PS/2 keyboard: scancode set 1 to keys, in the layout chosen
//! (`keymap::current`).

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::keymap::{self, Level};
use crate::latin;
use crate::usb::hid::{CAPS_LOCK, NUM_LOCK};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Escape,
    CtrlC,
    CtrlL,
    /// End of input for a program reading the keyboard.
    CtrlD,
    PrintScreen,
    /// Tab with the left Alt down: how many times since Alt went down.
    AltTab(u8),
    /// Super (the logo key) + L: lock the screen.
    Lock,
    /// Super + A: the control centre.
    Control,
    /// Super alone, pressed and let go of: the menu.
    Menu,
    /// Super and a key for the desktop's windows.
    Desk(Desk),
    /// Ctrl and any other letter (`a` to `z`), or one of `[ \ ] _ /` and space.
    Ctrl(char),
    /// F1 to F12.
    F(u8),
    Insert,
    /// Ctrl+Shift+C and Ctrl+Shift+V: jyu's copy and paste, where Ctrl+C
    /// stops a program.
    Copy,
    Paste,
    /// The volume keys, and the one that turns the sound off and on.
    VolumeUp,
    VolumeDown,
    Mute,
    /// The panel's brightness.
    Brighter,
    Darker,
    /// Those of players: start or hold, the next title, the one before, end.
    Play,
    Next,
    Previous,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desk {
    /// Super+1 to 4: that desktop (from 0).
    Show(u8),
    /// With Shift too: the window with the keys goes there.
    Send(u8),
    /// Super+Tab: all windows.
    Overview,
    /// Super and an arrow: the window with the keys takes that side.
    Snap(i8, i8),
    /// Super+Space: the search.
    Find,
    /// Alt+F4: the window with the keys closes.
    Close,
}

const EXTENDED: u8 = 0xE0;
const RELEASE: u8 = 0x80;
const LSHIFT: u8 = 0x2A;
const RSHIFT: u8 = 0x36;
const CTRL: u8 = 0x1D;
const CAPS: u8 = 0x3A;
const NUM: u8 = 0x45;
/// After the E0 prefix the right one: AltGr.
const ALT: u8 = 0x38;
/// Left and right Super, after the E0 prefix.
const LSUPER: u8 = 0x5B;
const RSUPER: u8 = 0x5C;
const TAB: u8 = 0x0F;
/// The keys that have 1 and 4, whatever the layout writes with them.
const ONE: u8 = 0x02;
const FOUR: u8 = 0x05;
const PRINT: u8 = 0x37;
/// After the E0 prefix too.
const MUTE: u8 = 0x20;
const LOUDER: u8 = 0x30;
/// No standard has these two: they are Dell's, and here USB keyboards' too
/// (`usb::hid`). Other makers tell them by the ACPI code.
const BRIGHTER: u8 = 0x06;
const DARKER: u8 = 0x05;
const SOFTER: u8 = 0x2E;
const PLAY: u8 = 0x22;
const NEXT: u8 = 0x19;
const PREVIOUS: u8 = 0x10;
const STOP: u8 = 0x24;
/// The keypad's first and last keys that Num Lock changes: digits, or
/// what the keys with arrows do.
const PAD: u8 = 0x47;
const PAD_END: u8 = 0x53;

/// Shift is down, as the last scancode left it.
pub fn shift() -> bool {
    SHIFT.load(Ordering::Relaxed)
}

static SHIFT: AtomicBool = AtomicBool::new(false);

/// The lights a keyboard should show (`usb::hid::CAPS_LOCK`...).
pub fn lights() -> u8 {
    LIGHTS.load(Ordering::Relaxed)
}

static LIGHTS: AtomicU8 = AtomicU8::new(0);
/// The left Alt, and Ctrl, are down.
pub fn alt() -> bool {
    ALT_DOWN.load(Ordering::Relaxed)
}

pub fn ctrl() -> bool {
    CTRL_DOWN.load(Ordering::Relaxed)
}

static ALT_DOWN: AtomicBool = AtomicBool::new(false);
static CTRL_DOWN: AtomicBool = AtomicBool::new(false);

/// For a password, `^` and `` ` `` are characters like the others: what is
/// typed does not show, and a password has no accents.
pub fn set_plain(plain: bool) {
    PLAIN.store(plain, Ordering::Relaxed);
}

static PLAIN: AtomicBool = AtomicBool::new(false);

pub struct Decoder {
    extended: bool,
    shift_left: bool,
    shift_right: bool,
    ctrl: bool,
    altgr: bool,
    caps: bool,
    num: bool,
    alt: bool,
    /// Tabs since the left Alt went down.
    tabs: u8,
    logo: bool,
    /// It went down, and no other key since.
    alone: bool,
    /// Print Screen, or the key that turns the sound off, or one of a
    /// player, or Tab, or Space, or F4, is down.
    print: bool,
    /// An accent typed before its letter.
    accent: Option<char>,
}

impl Decoder {
    pub const fn new() -> Decoder {
        Decoder {
            extended: false,
            shift_left: false,
            shift_right: false,
            ctrl: false,
            altgr: false,
            caps: false,
            num: false,
            alt: false,
            tabs: 0,
            logo: false,
            alone: false,
            print: false,
            accent: None,
        }
    }

    /// Feeds one byte from the keyboard; returns a key when one was pressed
    /// (Super alone: when it is let go of).
    pub fn feed(&mut self, scancode: u8) -> Option<Key> {
        if scancode == EXTENDED {
            self.extended = true;
            return None;
        }
        let extended = core::mem::replace(&mut self.extended, false);
        let released = scancode & RELEASE != 0;
        let code = scancode & !RELEASE;

        let logo = extended && matches!(code, LSUPER | RSUPER);
        // (Held down, it says so again and again.)
        self.alone &= released || (logo && self.logo);
        if logo && !released && !self.logo {
            self.alone = !(self.ctrl || self.alt || self.altgr || self.shift_left || self.shift_right);
        }
        // One picture for a key held down: the repeats are not new presses.
        let repeat = self.print;
        // Modifiers track both press and release.
        match (extended, code) {
            (false, LSHIFT) => self.shift_left = !released,
            (false, RSHIFT) => self.shift_right = !released,
            (_, CTRL) => self.ctrl = !released,
            (true, ALT) => self.altgr = !released,
            (false, ALT) => (self.alt, self.tabs) = (!released, 0),
            (true, LSUPER | RSUPER) => self.logo = !released,
            (true, PRINT | MUTE | PLAY | NEXT | PREVIOUS | STOP) | (false, TAB | 0x39 | 0x3E) => self.print = !released,
            (false, CAPS) if !released => self.caps = !self.caps,
            (false, NUM) if !released => self.num = !self.num,
            _ => {}
        }
        LIGHTS.store(self.caps as u8 * CAPS_LOCK | self.num as u8 * NUM_LOCK, Ordering::Relaxed);
        SHIFT.store(self.shift_left || self.shift_right, Ordering::Relaxed);
        ALT_DOWN.store(self.alt, Ordering::Relaxed);
        CTRL_DOWN.store(self.ctrl, Ordering::Relaxed);
        if released {
            return (logo && core::mem::take(&mut self.alone)).then_some(Key::Menu);
        }
        self.pressed(extended, code, repeat)
    }

    fn pressed(&mut self, extended: bool, code: u8, repeat: bool) -> Option<Key> {
        let modifier = if extended { matches!(code, CTRL | ALT) } else { matches!(code, LSHIFT | RSHIFT | CTRL | CAPS | ALT | NUM) };
        if modifier {
            return None;
        }
        let shift = self.shift_left || self.shift_right;
        match (extended, code) {
            (false, ONE..=FOUR) if self.logo => return Some(Key::Desk(if shift { Desk::Send(code - ONE) } else { Desk::Show(code - ONE) })),
            (true, 0x48) if self.logo => return Some(Key::Desk(Desk::Snap(0, -1))),
            (true, 0x50) if self.logo => return Some(Key::Desk(Desk::Snap(0, 1))),
            (true, 0x4B) if self.logo => return Some(Key::Desk(Desk::Snap(-1, 0))),
            (true, 0x4D) if self.logo => return Some(Key::Desk(Desk::Snap(1, 0))),
            (false, TAB) if self.logo => return (!repeat).then_some(Key::Desk(Desk::Overview)),
            (false, 0x39) if self.logo => return (!repeat).then_some(Key::Desk(Desk::Find)),
            _ => {}
        }
        // An accent goes on the letter after it; a space gives the accent.
        let plainly = PLAIN.load(Ordering::Relaxed);
        let accent = self.accent.take().filter(|_| !plainly);

        let digit = !extended && (PAD..=PAD_END).contains(&code) && self.num != (self.shift_left || self.shift_right);
        if let (true, Some(&c)) = (digit, b"789-456+1230.".get((code - PAD.min(code)) as usize)) {
            return Some(Key::Char(c as char));
        }
        // Without Num Lock its keys are those with arrows.
        if extended || (PAD..=PAD_END).contains(&code) {
            return match code {
                0x4A if !extended => Some(Key::Char('-')),
                0x4E if !extended => Some(Key::Char('+')),
                0x48 => Some(Key::Up),
                0x50 => Some(Key::Down),
                0x4B => Some(Key::Left),
                0x4D => Some(Key::Right),
                0x47 => Some(Key::Home),
                0x4F => Some(Key::End),
                0x49 => Some(Key::PageUp),
                0x51 => Some(Key::PageDown),
                0x52 => Some(Key::Insert),
                0x53 => Some(Key::Delete),
                0x1C => Some(Key::Enter), // keypad Enter
                PRINT if !repeat => Some(Key::PrintScreen),
                MUTE if !repeat => Some(Key::Mute),
                BRIGHTER => Some(Key::Brighter),
                DARKER => Some(Key::Darker),
                LOUDER => Some(Key::VolumeUp),
                SOFTER => Some(Key::VolumeDown),
                PLAY if !repeat => Some(Key::Play),
                NEXT if !repeat => Some(Key::Next),
                PREVIOUS if !repeat => Some(Key::Previous),
                STOP if !repeat => Some(Key::Stop),
                _ => None,
            };
        }

        match code {
            0x01 => return Some(Key::Escape),
            0x0E => return Some(Key::Backspace),
            TAB if self.alt => {
                self.tabs = self.tabs.saturating_add(1);
                return Some(Key::AltTab(self.tabs));
            }
            TAB => return Some(Key::Tab),
            0x1C => return Some(Key::Enter),
            0x3E if self.alt => return (!repeat).then_some(Key::Desk(Desk::Close)),
            0x3B..=0x44 => return Some(Key::F(code - 0x3A)),
            0x57 | 0x58 => return Some(Key::F(code - 0x57 + 11)),
            0x39 if self.ctrl => return Some(Key::Ctrl(' ')),
            _ => {}
        }
        let layout = keymap::current();
        let accented = |c| match accent {
            Some(a) if c == ' ' || c == a => a,
            Some(a) => latin::with_accent(a, c).unwrap_or(c),
            None => c,
        };
        let plain = keymap::char_of(layout, code, Level::Plain)?;
        if self.logo && plain == 'l' {
            return Some(Key::Lock);
        }
        if self.logo && plain == 'a' {
            return Some(Key::Control);
        }
        // Ctrl first: Ctrl+C stops a program even with AltGr down.
        if self.ctrl {
            let shift = self.shift_left || self.shift_right;
            // The signs terminals have: where the layout puts them.
            let at = if self.altgr { Level::AltGr } else if shift { Level::Shift } else { Level::Plain };
            if let Some(c @ ('[' | '\\' | ']' | '_' | '/')) = keymap::char_of(layout, code, at) {
                return Some(Key::Ctrl(c));
            }
            return match plain {
                'c' if shift => Some(Key::Copy),
                'v' if shift => Some(Key::Paste),
                'c' => Some(Key::CtrlC),
                'l' => Some(Key::CtrlL),
                'd' => Some(Key::CtrlD),
                'a'..='z' => Some(Key::Ctrl(plain)),
                _ => None,
            };
        }
        if self.altgr {
            // A key with nothing on AltGr types its own character, as the
            // US layout's right Alt did.
            if let Some(c) = keymap::char_of(layout, code, Level::AltGr) {
                return Some(Key::Char(c));
            }
        }
        let shift = self.shift_left || self.shift_right;
        // Caps Lock gives É where Shift gives 2.
        let capital = Some(plain.to_uppercase()).filter(|u| self.caps && !shift && !plain.is_ascii() && u.len() == 1);
        let capital = capital.and_then(|mut u| u.next()).filter(|&c| c != plain && latin::code(c).is_some());
        if capital.is_some() {
            return capital.map(Key::Char);
        }
        let upper = if plain.is_ascii_alphabetic() { shift != self.caps } else { shift };
        let at = if upper { Level::Shift } else { Level::Plain };
        let c = keymap::char_of(layout, code, at)?;
        if !plainly && accent.is_none() && keymap::is_accent(layout, code, at) {
            self.accent = Some(c);
            return None;
        }
        Some(Key::Char(accented(c)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LSHIFT: u8 = 0x2A;
    const CAPS: u8 = 0x3A;
    const LCTRL: u8 = 0x1D;

    fn press(d: &mut Decoder, codes: &[u8]) -> Vec<Key> {
        codes.iter().filter_map(|&c| d.feed(c)).collect()
    }

    fn text(keys: &[Key]) -> String {
        keys.iter()
            .map(|k| match k {
                Key::Char(c) => *c,
                _ => '#',
            })
            .collect()
    }

    #[test]
    fn letters_and_digits() {
        let mut d = Decoder::new();
        // j i r o space 0 . 1
        let keys = press(&mut d, &[0x24, 0x17, 0x13, 0x18, 0x39, 0x0B, 0x34, 0x02]);
        assert_eq!(text(&keys), "jiro 0.1");
        assert_eq!(press(&mut d, &[0x1C, 0x0E, 0x0F]), vec![Key::Enter, Key::Backspace, Key::Tab]);
    }

    #[test]
    fn shift_gives_uppercase_and_symbols() {
        let mut d = Decoder::new();
        let keys = press(&mut d, &[LSHIFT, 0x24, 0x02, 0x35, LSHIFT | 0x80, 0x24]);
        assert_eq!(text(&keys), "J!?j");
    }

    #[test]
    fn caps_lock_toggles_letters_only() {
        let mut d = Decoder::new();
        let keys = press(&mut d, &[CAPS, CAPS | 0x80, 0x24, 0x02, CAPS, CAPS | 0x80, 0x24]);
        assert_eq!(text(&keys), "J1j");
    }

    #[test]
    fn releases_are_ignored() {
        let mut d = Decoder::new();
        assert_eq!(press(&mut d, &[0x24 | 0x80, 0x9C, 0xFF, 0x00, 0x81]), vec![]);
    }

    #[test]
    fn extended_arrows() {
        let mut d = Decoder::new();
        let keys = press(
            &mut d,
            &[0xE0, 0x48, 0xE0, 0xC8, 0xE0, 0x50, 0xE0, 0x4B, 0xE0, 0x4D, 0xE0, 0x47, 0xE0, 0x4F, 0xE0, 0x53],
        );
        use Key::*;
        assert_eq!(keys, vec![Up, Down, Left, Right, Home, End, Delete]);
        // Page Up, Page Down (and their releases), Escape.
        assert_eq!(press(&mut d, &[0xE0, 0x49, 0xE0, 0xC9, 0xE0, 0x51, 0xE0, 0xD1, 0x01, 0x81]), vec![PageUp, PageDown, Escape]);
        // The byte after a prefix is not read as a plain key.
        assert_eq!(press(&mut d, &[0xE0, 0x1C]), vec![Key::Enter]);
    }

    #[test]
    fn the_keypad() {
        let mut d = Decoder::new();
        use Key::*;
        assert_eq!(press(&mut d, &[0x48, 0x47, 0x4C, 0x4A, 0x4E, 0x53]), vec![Up, Home, Char('-'), Char('+'), Delete]);
        assert_eq!(lights(), 0);
        let keys = press(&mut d, &[NUM, NUM | 0x80, 0x47, 0x4C, 0x52, 0x53, 0x4A, LSHIFT, 0x48, LSHIFT | 0x80, 0xE0, 0x48]);
        assert_eq!(keys, vec![Char('7'), Char('5'), Char('0'), Char('.'), Char('-'), Up, Up]);
        assert_eq!(lights(), NUM_LOCK);
        press(&mut d, &[CAPS, CAPS | 0x80, NUM]);
        assert_eq!(lights(), CAPS_LOCK);
    }

    #[test]
    fn volume_keys() {
        let keys = press(&mut Decoder::new(), &[0xE0, 0x30, 0xE0, 0x30, 0xE0, 0xB0, 0xE0, 0x2E, 0xE0, 0xAE, 0xE0, 0x20, 0xE0, 0x20, 0xE0, 0xA0, 0xE0, 0x20]);
        assert_eq!(keys, vec![Key::VolumeUp, Key::VolumeUp, Key::VolumeDown, Key::Mute, Key::Mute], "held, Mute is one press");
        assert_eq!(press(&mut Decoder::new(), &[0xE0, 0x06, 0xE0, 0x86, 0xE0, 0x05]), [Key::Brighter, Key::Darker]);
    }

    #[test]
    fn the_keys_of_players() {
        let keys = press(&mut Decoder::new(), &[0xE0, 0x22, 0xE0, 0x22, 0xE0, 0xA2, 0xE0, 0x19, 0xE0, 0x99, 0xE0, 0x10, 0xE0, 0x90, 0xE0, 0x24, 0xE0, 0xA4, 0x22]);
        assert_eq!(keys, vec![Key::Play, Key::Next, Key::Previous, Key::Stop, Key::Char('g')], "held, one press");
    }

    #[test]
    fn other_layouts() {
        let mut d = Decoder::new();
        crate::keymap::set_current(crate::keymap::Layout::Fr);
        // a z (q w on US keys), & then Shift 1, AltGr 0 = @, à, < on the ISO key.
        let keys = press(&mut d, &[0x10, 0x11, 0x02, LSHIFT, 0x02, LSHIFT | 0x80, 0xE0, 0x38, 0x0B, 0xE0, 0xB8, 0x0B, 0x56]);
        crate::keymap::set_current(crate::keymap::Layout::Us);
        assert_eq!(text(&keys), "az&1@à<");
        // Back to US, and a left Alt changes nothing (`alt` tells).
        assert_eq!(text(&press(&mut d, &[0x38, 0x10, 0xB8, 0x10])), "qq");
    }

    #[test]
    fn ctrl_c_and_ctrl_l() {
        let mut d = Decoder::new();
        let keys = press(&mut d, &[LCTRL, 0x2E, 0x26, LCTRL | 0x80, 0x2E]);
        assert_eq!(keys, vec![Key::CtrlC, Key::CtrlL, Key::Char('c')]);
        // Right Ctrl (E0 1D) works too.
        assert_eq!(press(&mut d, &[0xE0, 0x1D, 0x2E, 0xE0, 0x9D]), vec![Key::CtrlC]);
    }

    #[test]
    fn desktop_keys() {
        let mut d = Decoder::new();
        // Print Screen as keyboards send it (with a fake Shift), held.
        assert_eq!(press(&mut d, &[0xE0, 0x2A, 0xE0, 0x37, 0xE0, 0x37, 0xE0, 0xB7, 0xE0, 0xAA]), vec![Key::PrintScreen]);
        assert_eq!(press(&mut d, &[0xE0, 0x37]), vec![Key::PrintScreen]);
        assert_eq!(press(&mut d, &[0x38, 0x0F, 0x8F, 0x0F, 0xB8, 0x0F]), vec![Key::AltTab(1), Key::AltTab(2), Key::Tab]);
        assert_eq!(press(&mut d, &[0x38, 0x0F, 0xB8]), vec![Key::AltTab(1)], "counted from Alt again");
        // Super + L, then l alone; the keypad's * is no Print Screen.
        assert_eq!(press(&mut d, &[0xE0, 0x5B, 0x26, 0xE0, 0xDB, 0x26, 0x37]), vec![Key::Lock, Key::Char('l'), Key::Char('*')]);
        assert_eq!(press(&mut d, &[0xE0, 0x5B, 0x1E, 0xE0, 0xDB, 0x1E]), vec![Key::Control, Key::Char('a')]);
        assert_eq!(press(&mut d, &[0xE0, 0x5B, 0xE0, 0x4B, 0xE0, 0xDB, 0xE0, 0x4B]), vec![Key::Desk(Desk::Snap(-1, 0)), Key::Left]);
        // Super + 2, with Shift, Tab held down; then 2 and Tab alone.
        let desk = [Desk::Show(1), Desk::Send(1), Desk::Overview].map(Key::Desk);
        assert_eq!(press(&mut d, &[0x8F, 0xE0, 0x5B, 0x03, 0x83, 0x2A, 0x03, 0x83, 0xAA, 0x0F, 0x0F, 0x8F, 0xE0, 0xDB]), desk);
        assert_eq!(press(&mut d, &[0x03, 0x0F, 0x0F, 0x8F]), vec![Key::Char('2'), Key::Tab, Key::Tab]);
        // Alt + F4 held closes one window; F4 alone is a program's.
        assert_eq!(press(&mut d, &[0x38, 0x3E, 0x3E, 0xBE, 0xB8, 0x3E, 0xBE]), vec![Key::Desk(Desk::Close), Key::F(4)]);
    }

    #[test]
    fn super_alone_is_the_menu() {
        let mut d = Decoder::new();
        assert_eq!(press(&mut d, &[0xE0, 0x5B, 0xE0, 0x5B, 0xE0, 0xDB]), vec![Key::Menu], "once, when it is up");
        assert_eq!(press(&mut d, &[0x1E, 0xE0, 0x5C, 0x9E, 0xE0, 0xDC]), vec![Key::Char('a'), Key::Menu], "a key let go of late");
        // Not after a key with it, one that does nothing either, nor with Ctrl.
        assert_eq!(press(&mut d, &[0xE0, 0x5B, 0x03, 0x83, 0xE0, 0xDB]), vec![Key::Desk(Desk::Show(1))]);
        assert_eq!(press(&mut d, &[0xE0, 0x5B, 0x2A, 0xAA, 0xE0, 0xDB]), vec![]);
        assert_eq!(press(&mut d, &[0x1D, 0xE0, 0x5B, 0xE0, 0xDB, 0x9D]), vec![]);
    }

    #[test]
    fn keys_for_terminals() {
        let mut d = Decoder::new();
        assert_eq!(press(&mut d, &[0x3B, 0x44, 0x57, 0x58, 0xE0, 0x52]), vec![Key::F(1), Key::F(10), Key::F(11), Key::F(12), Key::Insert]);
        // Ctrl + [ \ ] / space, then - with and without Shift.
        let keys = press(&mut d, &[LCTRL, 0x1A, 0x2B, 0x1B, 0x35, 0x39, 0x0C, LSHIFT, 0x0C]);
        assert_eq!(keys, ['[', '\\', ']', '/', ' ', '_'].map(Key::Ctrl));
    }

    #[test]
    fn ctrl_and_the_other_letters() {
        let mut d = Decoder::new();
        // Ctrl + s, v, 1, then with Shift + c, v, s.
        let keys = press(&mut d, &[LCTRL, 0x1F, 0x2F, 0x02, LSHIFT, 0x2E, 0x2F, 0x1F]);
        assert_eq!(keys, vec![Key::Ctrl('s'), Key::Ctrl('v'), Key::Copy, Key::Paste, Key::Ctrl('s')]);
        // The letter is the layout's: the key of the US's q types a here.
        crate::keymap::set_current(crate::keymap::Layout::Fr);
        let keys = press(&mut Decoder::new(), &[LCTRL, 0x10]);
        crate::keymap::set_current(crate::keymap::Layout::Us);
        assert_eq!(keys, vec![Key::Ctrl('a')]);
    }

    #[test]
    fn ctrl_c_with_altgr_down() {
        let mut d = Decoder::new();
        crate::keymap::set_current(crate::keymap::Layout::Fr);
        let keys = press(&mut d, &[0xE0, 0x38, LCTRL, 0x2E, LCTRL | 0x80, 0xE0, 0xB8]);
        crate::keymap::set_current(crate::keymap::Layout::Us);
        assert_eq!(keys, vec![Key::CtrlC]);
    }

    #[test]
    fn altgr_on_a_key_with_nothing_there() {
        let mut d = Decoder::new();
        // US: right Alt + q types q, as before layouts.
        assert_eq!(text(&press(&mut d, &[0xE0, 0x38, 0x10, 0xE0, 0xB8])), "q");
    }

    #[test]
    fn accents_on_a_french_keyboard() {
        keymap::set_current(keymap::Layout::Fr);
        let mut d = Decoder::new();
        // é; ^ then e; ^ then space; ^ twice; ^ then z, which has none.
        assert_eq!(text(&press(&mut d, &[0x03, 0x1A, 0x12, 0x1A, 0x39, 0x1A, 0x1A, 0x1A, 0x11])), "éê^^z");
        // Shift and ^: ¨, then i. The Shift between them does not end it.
        assert_eq!(text(&press(&mut d, &[LSHIFT, 0x1A, LSHIFT | 0x80, 0x17])), "ï");
        // An arrow does; Ctrl too.
        assert_eq!(press(&mut d, &[0x1A, 0xE0, 0x4B, 0x12]), vec![Key::Left, Key::Char('e')]);
        // Caps Lock: É, Ê, and 2 with Shift.
        assert_eq!(text(&press(&mut d, &[CAPS, 0x03, 0x1A, 0x12, LSHIFT, 0x03, LSHIFT | 0x80, CAPS])), "ÉÊ2");
        keymap::set_current(keymap::Layout::Us);
    }

    #[test]
    fn no_accents_in_a_password() {
        keymap::set_current(keymap::Layout::Fr);
        let mut d = Decoder::new();
        set_plain(true);
        let keys = press(&mut d, &[0x1A, 0x12, 0x1A, 0x1C]);
        set_plain(false);
        assert_eq!(keys, vec![Key::Char('^'), Key::Char('e'), Key::Char('^'), Key::Enter]);
        keymap::set_current(keymap::Layout::Us);
    }
}
