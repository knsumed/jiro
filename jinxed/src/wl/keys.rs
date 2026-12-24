//! Keyboard scancodes (PS/2 set 1) to Linux key codes, as Wayland clients
//! get them, with the XKB modifier masks of arcane's keymaps (pc+us...).

use super::server::Mods;
use crate::keymap::{self, Layout};

pub const SHIFT: u32 = 1;
pub const LOCK: u32 = 2;
pub const CONTROL: u32 = 4;
pub const ALT: u32 = 8;
pub const NUM: u32 = 16;
pub const SUPER: u32 = 64;
/// AltGr (Mod5).
pub const LEVEL3: u32 = 128;

/// The Linux code of an extended (E0) scancode; 0 if there is none.
fn extended(sc: u8) -> u32 {
    match sc {
        0x10 => 165, // previous song
        0x19 => 163, // next song
        0x1C => 96,  // keypad enter
        0x1D => 97,  // right control
        0x20 => 113, // mute
        0x21 => 140, // calculator
        0x22 => 164, // play, pause
        0x24 => 166, // stop
        0x2E => 114, // volume down
        0x30 => 115, // volume up
        0x32 => 172, // home page
        0x35 => 98,  // keypad /
        0x37 => 99,  // print screen
        0x38 => 100, // right alt
        0x47 => 102, // home
        0x48 => 103, // up
        0x49 => 104, // page up
        0x4B => 105, // left
        0x4D => 106, // right
        0x4F => 107, // end
        0x50 => 108, // down
        0x51 => 109, // page down
        0x52 => 110, // insert
        0x53 => 111, // delete
        0x5B => 125, // left super
        0x5C => 126, // right super
        0x5D => 127, // menu
        0x65 => 217, // search
        0x67 => 173, // reload
        0x69 => 159, // forward
        0x6A => 158, // back
        0x6C => 155, // mail
        _ => 0,
    }
}

/// The scancode of Linux code `code`, and whether it is an extended one.
pub fn scancode(code: u32) -> Option<(bool, u8)> {
    match code {
        0 => None,
        1..=0x58 => Some((false, code as u8)),
        _ => (0..0x80).find(|&sc| extended(sc) == code).map(|sc| (true, sc)),
    }
}

fn modifier(code: u32) -> u32 {
    match code {
        42 | 54 => SHIFT,
        29 | 97 => CONTROL,
        // The right one is AltGr, but on the US layout.
        100 if keymap::current() != Layout::Us => LEVEL3,
        56 | 100 => ALT,
        125 | 126 => SUPER,
        _ => 0,
    }
}

/// A key change for clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub code: u32,
    pub down: bool,
    pub mods: Mods,
}

#[derive(Default)]
pub struct Keys {
    e0: bool,
    /// Bytes of a Pause sequence still to skip.
    skip: u8,
    down: [u64; 4],
    depressed: u32,
    locked: u32,
}

impl Keys {
    pub const fn new() -> Keys {
        Keys { e0: false, skip: 0, down: [0; 4], depressed: 0, locked: 0 }
    }

    /// The next scancode byte; a change once a key is whole. The keyboard
    /// repeating a held key is no change (clients repeat it themselves).
    pub fn feed(&mut self, b: u8) -> Option<Change> {
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        match b {
            0xE0 => {
                self.e0 = true;
                return None;
            }
            0xE1 => {
                self.skip = 5;
                return None;
            }
            _ => {}
        }
        let e0 = core::mem::take(&mut self.e0);
        let (sc, down) = (b & 0x7F, b & 0x80 == 0);
        let code = if e0 { extended(sc) } else if (1..=0x58).contains(&sc) { sc as u32 } else { 0 };
        if code == 0 {
            return None; // E0 2A and the like: not a key
        }
        let (word, bit) = ((code / 64) as usize, 1u64 << (code % 64));
        if (self.down[word] & bit != 0) == down {
            return None;
        }
        self.down[word] ^= bit;
        let before = (self.depressed, self.locked);
        if modifier(code) != 0 {
            // Either key of a pair holds it.
            self.depressed = (0..128).filter(|&c| self.is_down(c)).fold(0, |m, c| m | modifier(c));
        }
        if down && code == 58 {
            self.locked ^= LOCK;
        }
        if down && code == 69 {
            self.locked ^= NUM;
        }
        let mods = Mods { depressed: self.depressed, locked: self.locked, changed: before != (self.depressed, self.locked) };
        Some(Change { code, down, mods })
    }

    fn is_down(&self, code: u32) -> bool {
        self.down[(code / 64) as usize] & (1 << (code % 64)) != 0
    }

    /// The modifiers now.
    pub fn mods(&self) -> Mods {
        Mods { depressed: self.depressed, locked: self.locked, changed: true }
    }

    /// The keys held down (Linux codes), as wl_keyboard.enter lists them.
    pub fn held(&self, out: &mut [u32]) -> usize {
        let mut n = 0;
        for c in 0..256u32 {
            if n < out.len() && self.is_down(c) {
                out[n] = c;
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(k: &mut Keys, bytes: &[u8]) -> Vec<(u32, bool, u32, u32, bool)> {
        bytes.iter().filter_map(|b| k.feed(*b)).map(|c| (c.code, c.down, c.mods.depressed, c.mods.locked, c.mods.changed)).collect()
    }

    #[test]
    fn plain_keys_keep_their_numbers() {
        let mut k = Keys::new();
        // a down, a up, esc, F12
        assert_eq!(feed(&mut k, &[0x1E, 0x9E, 0x01, 0x81, 0x58]), vec![(30, true, 0, 0, false), (30, false, 0, 0, false), (1, true, 0, 0, false), (1, false, 0, 0, false), (88, true, 0, 0, false)]);
    }

    #[test]
    fn extended_keys_and_modifiers() {
        let mut k = Keys::new();
        // right ctrl down, up arrow, right ctrl up
        assert_eq!(feed(&mut k, &[0xE0, 0x1D, 0xE0, 0x48, 0xE0, 0xC8, 0xE0, 0x9D]), vec![(97, true, CONTROL, 0, true), (103, true, CONTROL, 0, false), (103, false, CONTROL, 0, false), (97, false, 0, 0, true)]);
        // both shifts: one up still leaves shift held
        assert_eq!(feed(&mut k, &[0x2A, 0x36, 0xAA, 0xB6]).iter().map(|e| e.2).collect::<Vec<_>>(), vec![SHIFT, SHIFT, SHIFT, 0]);
        // caps lock locks until pressed again
        assert_eq!(feed(&mut k, &[0x3A, 0xBA]).iter().map(|e| e.3).collect::<Vec<_>>(), vec![LOCK, LOCK]);
        assert_eq!(feed(&mut k, &[0x3A]).iter().map(|e| e.3).collect::<Vec<_>>(), vec![0]);
    }

    #[test]
    fn right_alt_follows_the_layout() {
        let mut k = Keys::new();
        for (layout, _, _) in keymap::LAYOUTS {
            keymap::set_current(layout);
            let m = if layout == Layout::Us { ALT } else { LEVEL3 };
            assert_eq!(feed(&mut k, &[0xE0, 0x38, 0x38]).iter().map(|e| e.2).collect::<Vec<_>>(), vec![m, m | ALT]);
            // Let go of after a change of layout: nothing stays held.
            keymap::set_current(Layout::Us);
            assert_eq!(feed(&mut k, &[0xE0, 0xB8, 0xB8]).last().unwrap().2, 0);
        }
    }

    #[test]
    fn repeats_fake_shifts_and_pause_are_dropped() {
        let mut k = Keys::new();
        assert_eq!(feed(&mut k, &[0x1E, 0x1E, 0x1E]).len(), 1);
        assert_eq!(feed(&mut k, &[0xE0, 0x2A, 0xE0, 0x37]), vec![(99, true, 0, 0, false)]);
        assert!(feed(&mut k, &[0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5]).is_empty());
        let mut held = [0; 8];
        let n = k.held(&mut held);
        assert_eq!(&held[..n], &[30, 99]);
        assert!(k.feed(0x9E).is_some() && k.feed(0xE0).is_none());
    }
}
