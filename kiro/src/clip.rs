//! The clipboard: one piece of text, for jyu and the programs' windows
//! (syscalls `clip_set` and `clip_get`, only for the window with the
//! keys: a program in the background can neither read nor change it).

/// The longest text it holds.
pub const MAX: usize = 64 << 10;

pub struct Clip {
    bytes: [u8; MAX],
    len: usize,
}

impl Clip {
    pub const fn new() -> Clip {
        Clip { bytes: [0; MAX], len: 0 }
    }

    /// Holds `text` in place of what it held. False, and nothing changes,
    /// if it is too long: half a text pasted would pass for all of it.
    pub fn set(&mut self, text: &str) -> bool {
        if text.len() > MAX {
            return false;
        }
        self.bytes[..text.len()].copy_from_slice(text.as_bytes());
        self.len = text.len();
        true
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    /// Copies as much as fits in `out`, and returns the length of it all
    /// (past `out.len()`, the program asks again with more room).
    pub fn read(&self, out: &mut [u8]) -> usize {
        let n = self.len.min(out.len());
        out[..n].copy_from_slice(&self.bytes[..n]);
        self.len
    }

    /// Its text for a command line, one line of printable ASCII: a space
    /// for a new line or a control character, so what is pasted never runs
    /// by itself, and `_` for a letter jyu does not have (not `?`, which
    /// jsh takes for any letter).
    pub fn line(&self) -> impl Iterator<Item = char> + '_ {
        self.text().trim_end().chars().map(|c| match c {
            ' '..='~' => c,
            _ if c.is_whitespace() || c.is_control() => ' ',
            _ => '_',
        })
    }
}

impl Default for Clip {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_one_text() {
        let mut c = Box::new(Clip::new());
        assert_eq!(c.text(), "");
        assert!(c.set("caf\u{e9}") && c.set("abc"));
        assert_eq!(c.text(), "abc");
        assert!(c.set(&"x".repeat(MAX)));
        assert!(!c.set(&"y".repeat(MAX + 1)), "never cut");
        assert_eq!(c.text().len(), MAX);
        assert!(c.set("hello"));
        let mut small = [0u8; 3];
        assert_eq!(c.read(&mut small), 5);
        assert_eq!(&small, b"hel");
        let mut big = [0u8; 8];
        assert_eq!(c.read(&mut big), 5);
        assert_eq!(&big, b"hello\0\0\0");
    }

    #[test]
    fn a_pasted_line_never_runs_by_itself() {
        let mut c = Box::new(Clip::new());
        c.set("rm -r a\nls\u{3}\tb \u{1b}[A\u{e9}\u{a0}c\r\n");
        assert_eq!(c.line().collect::<String>(), "rm -r a ls  b  [A_ c");
    }
}
