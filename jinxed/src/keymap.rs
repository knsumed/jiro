//! Keyboard layouts: what each key of scancode set 1 types, without and
//! with Shift, and with AltGr (right Alt).

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Us,
    Uk,
    Fr,
    De,
    Es,
}

/// The layouts, their names in `/arcane/system/region.txt`, and what the
/// installer shows.
pub const LAYOUTS: [(Layout, &str, &str); 5] = [
    (Layout::Us, "us", "US (QWERTY)"),
    (Layout::Uk, "uk", "UK (QWERTY)"),
    (Layout::Fr, "fr", "French (AZERTY)"),
    (Layout::De, "de", "German (QWERTZ)"),
    (Layout::Es, "es", "Spanish (QWERTY)"),
];

/// Keys 0x00-0x39 of one layout, one character each ('\0': none).
struct Table {
    plain: &'static str,
    shift: &'static str,
    /// With AltGr: the few keys that type something.
    altgr: &'static [(u8, char)],
    /// The key between left Shift and Z on ISO keyboards (0x56).
    iso: [char; 3],
}

const US: Table = Table {
    plain: "\0\x001234567890-=\0\0qwertyuiop[]\0\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ",
    shift: "\0\0!@#$%^&*()_+\0\0QWERTYUIOP{}\0\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ",
    altgr: &[],
    iso: ['\\', '|', '\0'],
};

const UK: Table = Table {
    plain: "\0\x001234567890-=\0\0qwertyuiop[]\0\0asdfghjkl;'`\0#zxcvbnm,./\0*\0 ",
    shift: "\0\0!\"£$%^&*()_+\0\0QWERTYUIOP{}\0\0ASDFGHJKL:@¬\0~ZXCVBNM<>?\0*\0 ",
    altgr: &[(0x05, '€')],
    iso: ['\\', '|', '\0'],
};

const FR: Table = Table {
    plain: "\0\0&é\"'(-è_çà)=\0\0azertyuiop^$\0\0qsdfghjklmù²\0*wxcvbn,;:!\0*\0 ",
    shift: "\0\x001234567890°+\0\0AZERTYUIOP¨£\0\0QSDFGHJKLM%\0\0µWXCVBN?./§\0*\0 ",
    altgr: &[
        (0x03, '~'), (0x04, '#'), (0x05, '{'), (0x06, '['), (0x07, '|'), (0x08, '`'), (0x09, '\\'),
        (0x0A, '^'), (0x0B, '@'), (0x0C, ']'), (0x0D, '}'), (0x12, '€'), (0x1B, '¤'),
    ],
    iso: ['<', '>', '\0'],
};

const DE: Table = Table {
    plain: "\0\x001234567890ß´\0\0qwertzuiopü+\0\0asdfghjklöä^\0#yxcvbnm,.-\0*\0 ",
    shift: "\0\0!\"§$%&/()=?`\0\0QWERTZUIOPÜ*\0\0ASDFGHJKLÖÄ°\0'YXCVBNM;:_\0*\0 ",
    altgr: &[
        (0x03, '²'), (0x04, '³'), (0x08, '{'), (0x09, '['), (0x0A, ']'), (0x0B, '}'), (0x0C, '\\'),
        (0x10, '@'), (0x12, '€'), (0x1B, '~'), (0x32, 'µ'),
    ],
    iso: ['<', '>', '|'],
};

const ES: Table = Table {
    plain: "\0\x001234567890'¡\0\0qwertyuiop`+\0\0asdfghjklñ´º\0çzxcvbnm,.-\0*\0 ",
    shift: "\0\0!\"·$%&/()=?¿\0\0QWERTYUIOP^*\0\0ASDFGHJKLÑ¨ª\0ÇZXCVBNM;:_\0*\0 ",
    altgr: &[
        (0x02, '|'), (0x03, '@'), (0x04, '#'), (0x05, '~'), (0x07, '¬'), (0x12, '€'), (0x1A, '['),
        (0x1B, ']'), (0x28, '{'), (0x29, '\\'), (0x2B, '}'),
    ],
    iso: ['<', '>', '\0'],
};

fn table(l: Layout) -> &'static Table {
    match l {
        Layout::Us => &US,
        Layout::Uk => &UK,
        Layout::Fr => &FR,
        Layout::De => &DE,
        Layout::Es => &ES,
    }
}

pub const ISO_KEY: u8 = 0x56;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Plain,
    Shift,
    AltGr,
}

/// What `code` types on layout `l` at `level`, if anything.
pub fn char_of(l: Layout, code: u8, level: Level) -> Option<char> {
    let t = table(l);
    let c = if code == ISO_KEY {
        t.iso[level as usize]
    } else {
        match level {
            Level::Plain => t.plain.chars().nth(code as usize)?,
            Level::Shift => t.shift.chars().nth(code as usize)?,
            Level::AltGr => t.altgr.iter().find(|k| k.0 == code)?.1,
        }
    };
    (c != '\0').then_some(c)
}

/// Whether that key's character is an accent for the letter typed next.
pub fn is_accent(l: Layout, code: u8, level: Level) -> bool {
    use Level::{Plain, Shift};
    matches!(
        (l, code, level),
        (Layout::Fr, 0x1A, Plain | Shift) | (Layout::De, 0x0D, Plain | Shift) | (Layout::De, 0x29, Plain) | (Layout::Es, 0x1A | 0x28, Plain | Shift)
    )
}

pub fn name(l: Layout) -> &'static str {
    LAYOUTS.iter().find(|x| x.0 == l).map_or("us", |x| x.1)
}

pub fn named(s: &str) -> Option<Layout> {
    LAYOUTS.iter().find(|x| x.1 == s).map(|x| x.0)
}

#[cfg(not(test))]
static CURRENT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

#[cfg(test)]
std::thread_local! {
    static CURRENT: core::cell::Cell<u8> = const { core::cell::Cell::new(0) };
}

/// The layout the keyboard types with.
pub fn current() -> Layout {
    #[cfg(not(test))]
    let i = CURRENT.load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    let i = CURRENT.with(|c| c.get());
    LAYOUTS[(i as usize).min(LAYOUTS.len() - 1)].0
}

pub fn set_current(l: Layout) {
    let i = LAYOUTS.iter().position(|x| x.0 == l).unwrap_or(0) as u8;
    #[cfg(not(test))]
    CURRENT.store(i, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    CURRENT.with(|c| c.set(i));
}
