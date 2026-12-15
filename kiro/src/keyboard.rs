//! PS/2 keyboard: scancode set 1 to keys, US QWERTY layout.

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
    CtrlC,
    CtrlL,
}

/// Characters for scancodes 0x00-0x39 without and with Shift (0 = no character).
const PLAIN: &[u8; 0x3A] = b"\0\x001234567890-=\0\0qwertyuiop[]\0\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SHIFTED: &[u8; 0x3A] = b"\0\0!@#$%^&*()_+\0\0QWERTYUIOP{}\0\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

const EXTENDED: u8 = 0xE0;
const RELEASE: u8 = 0x80;
const LSHIFT: u8 = 0x2A;
const RSHIFT: u8 = 0x36;
const CTRL: u8 = 0x1D;
const CAPS: u8 = 0x3A;

pub struct Decoder {
    extended: bool,
    shift_left: bool,
    shift_right: bool,
    ctrl: bool,
    caps: bool,
}

impl Decoder {
    pub const fn new() -> Decoder {
        Decoder { extended: false, shift_left: false, shift_right: false, ctrl: false, caps: false }
    }

    /// Feeds one byte from the keyboard; returns a key when one was pressed.
    pub fn feed(&mut self, scancode: u8) -> Option<Key> {
        if scancode == EXTENDED {
            self.extended = true;
            return None;
        }
        let extended = core::mem::replace(&mut self.extended, false);
        let released = scancode & RELEASE != 0;
        let code = scancode & !RELEASE;

        // Modifiers track both press and release.
        match (extended, code) {
            (false, LSHIFT) => self.shift_left = !released,
            (false, RSHIFT) => self.shift_right = !released,
            (_, CTRL) => self.ctrl = !released,
            (false, CAPS) if !released => self.caps = !self.caps,
            _ => {}
        }
        if released {
            return None;
        }
        let modifier = if extended { code == CTRL } else { matches!(code, LSHIFT | RSHIFT | CTRL | CAPS) };
        if modifier {
            return None;
        }

        if extended {
            return match code {
                0x48 => Some(Key::Up),
                0x50 => Some(Key::Down),
                0x4B => Some(Key::Left),
                0x4D => Some(Key::Right),
                0x47 => Some(Key::Home),
                0x4F => Some(Key::End),
                0x53 => Some(Key::Delete),
                0x1C => Some(Key::Enter), // keypad Enter
                _ => None,
            };
        }

        match code {
            0x0E => return Some(Key::Backspace),
            0x0F => return Some(Key::Tab),
            0x1C => return Some(Key::Enter),
            _ => {}
        }
        let i = code as usize;
        if i >= PLAIN.len() || PLAIN[i] == 0 {
            return None;
        }
        let plain = PLAIN[i];
        if self.ctrl {
            return match plain {
                b'c' => Some(Key::CtrlC),
                b'l' => Some(Key::CtrlL),
                _ => None,
            };
        }
        let shift = self.shift_left || self.shift_right;
        let upper = if plain.is_ascii_alphabetic() { shift != self.caps } else { shift };
        let c = if upper { SHIFTED[i] } else { plain };
        Some(Key::Char(c as char))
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
        assert_eq!(press(&mut d, &[0x24 | 0x80, 0x9C, 0xFF, 0x00, 0x01]), vec![]);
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
        // The byte after a prefix is not read as a plain key.
        assert_eq!(press(&mut d, &[0xE0, 0x1C]), vec![Key::Enter]);
    }

    #[test]
    fn ctrl_c_and_ctrl_l() {
        let mut d = Decoder::new();
        let keys = press(&mut d, &[LCTRL, 0x2E, 0x26, LCTRL | 0x80, 0x2E]);
        assert_eq!(keys, vec![Key::CtrlC, Key::CtrlL, Key::Char('c')]);
        // Right Ctrl (E0 1D) works too.
        assert_eq!(press(&mut d, &[0xE0, 0x1D, 0x2E, 0xE0, 0x9D]), vec![Key::CtrlC]);
    }
}
