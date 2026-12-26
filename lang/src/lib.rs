//! lang: arcane's own texts in the languages it speaks. The English text is
//! the key: `t!("shut down")` finds its row when the program is built (a text
//! with no row does not build) and is the word of the language in use when it
//! runs. Nothing is allocated, and a program holds only the rows it uses.
//!
//! - `t!("text")`: the text in the language in use
//! - `key!("text")`: the English text, for a table or an error; it is there
//!   in the other languages, which `tr` gives where it is shown
//! - `say!(out, "{} of {}", a, b)`: written with its `{}` filled in
//!   (`{1}` takes the second one, where a language turns them round);
//!   `sayln!` ends the line, `text!` makes a `String`
#![cfg_attr(not(any(test, feature = "std")), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;
#[cfg(feature = "alloc")]
pub use alloc::string::String;

use core::fmt::{self, Display, Write};

mod apps;
mod more;
pub mod bluetooth;
pub mod desk;
mod devices;
pub mod shell;
pub mod web;

/// A text in English, French, Spanish and German.
pub type Row = [&'static str; 4];

const TABLES: [&[Row]; 7] = [bluetooth::ROWS, desk::ROWS, shell::ROWS, apps::ROWS, web::ROWS, more::ROWS, devices::ROWS];

/// Languages: the name in region.txt, its own name for itself, what Linux
/// programs call it, and whether arcane speaks it yet. In the order of `Row`.
pub const LANGUAGES: [(&str, &str, &str, bool); 5] = [
    ("english", "English", "en_US", true),
    ("french", "Français", "fr_FR", true),
    ("spanish", "Español", "es_ES", true),
    ("german", "Deutsch", "de_DE", true),
    ("japanese", "Japanese", "ja_JP", false),
];

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The row of `key`, when a program is built.
pub const fn find(key: &str) -> &'static Row {
    let mut t = 0;
    while t < TABLES.len() {
        let mut i = 0;
        while i < TABLES[t].len() {
            if same(TABLES[t][i][0], key) {
                return &TABLES[t][i];
            }
            i += 1;
        }
        t += 1;
    }
    panic!("this text is in no table of lang/src")
}

#[cfg(not(feature = "std"))]
mod now {
    use core::sync::atomic::{AtomicUsize, Ordering};

    static NOW: AtomicUsize = AtomicUsize::new(0);

    pub fn current() -> usize {
        NOW.load(Ordering::Relaxed)
    }

    pub fn set(i: usize) {
        NOW.store(i, Ordering::Relaxed);
    }

    pub fn miss(_: &str) {}
}

#[cfg(feature = "std")]
mod now {
    use std::cell::{Cell, RefCell};

    thread_local! {
        static NOW: Cell<usize> = const { Cell::new(0) };
        static MISSED: RefCell<Vec<std::string::String>> = const { RefCell::new(Vec::new()) };
    }

    pub fn current() -> usize {
        NOW.get()
    }

    pub fn set(i: usize) {
        NOW.set(i);
    }

    pub fn miss(s: &str) {
        if s.bytes().any(|b| b.is_ascii_alphabetic()) {
            MISSED.with_borrow_mut(|m| m.push(s.into()));
        }
    }

    /// The texts `tr` had no row for since the last call.
    pub fn missed() -> Vec<std::string::String> {
        MISSED.take()
    }
}
#[cfg(feature = "std")]
pub use now::missed;

/// The language in use, as an index into `LANGUAGES`.
pub fn current() -> usize {
    now::current()
}

pub fn set(i: usize) {
    now::set(i.min(LANGUAGES.len() - 1));
}

/// The index of the language that region.txt calls `name`.
pub fn named(name: &str) -> Option<usize> {
    LANGUAGES.iter().position(|l| l.0 == name)
}

/// The language in the text of region.txt; English when it says nothing.
pub fn in_region(file: &[u8]) -> usize {
    let line = file.split(|&b| b == b'\n').find_map(|l| l.strip_prefix(b"language "));
    line.and_then(|l| core::str::from_utf8(l).ok()).and_then(|l| named(l.trim())).unwrap_or(0)
}

/// A row's text in the language in use, or in English.
pub fn pick(row: &Row) -> &'static str {
    row.get(current()).copied().filter(|s| !s.is_empty()).unwrap_or(row[0])
}

/// `s`, one of arcane's texts, in the language in use; as it is when no
/// table has it.
pub fn tr(s: &str) -> &str {
    if current() == 0 {
        return s;
    }
    match TABLES.iter().flat_map(|t| t.iter()).find(|r| r[0] == s) {
        Some(row) => pick(row),
        None => {
            now::miss(s);
            s
        }
    }
}

/// A day (`"2026-12-24"`) as the language in use writes it, as long.
pub fn date(iso: [u8; 10]) -> [u8; 10] {
    let sep = match current() {
        1 | 2 => b'/',
        3 => b'.',
        _ => return iso,
    };
    let [a, b, c, d, _, m, n, _, x, y] = iso;
    [x, y, sep, m, n, sep, a, b, c, d]
}

/// What stands between units and tenths.
pub fn point() -> char {
    if matches!(current(), 1..=3) { ',' } else { '.' }
}

/// Whether the noun after `n` is in the singular: after 1, in French after 0
/// too.
fn singular(n: &dyn Display) -> bool {
    /// Fails at the first thing written that is not in what is left of it.
    struct Same(&'static str);
    impl Write for Same {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 = self.0.strip_prefix(s).ok_or(fmt::Error)?;
            Ok(())
        }
    }
    let is = |s| {
        let mut left = Same(s);
        write!(left, "{}", n).is_ok() && left.0.is_empty()
    };
    is("1") || (current() == 1 && is("0"))
}

pub trait Say: Write {
    /// `text` with its `{}` replaced by `args` one after the other, and
    /// `{0}` to `{9}` by the one of that number. `{|s}` or `{y|ies}` is what
    /// the noun after the last number ends with: for one, for more.
    fn say(&mut self, text: &str, args: &[&dyn Display]) -> fmt::Result {
        let (mut rest, mut next, mut last) = (text, 0, 0);
        while let Some(at) = rest.find('{') {
            self.write_str(&rest[..at])?;
            let b = rest.as_bytes();
            let choice = rest[at + 1..].split_once('}').and_then(|(c, after)| Some((c.split_once('|')?, after)));
            if let Some(((one, more), after)) = choice {
                self.write_str(if args.get(last).is_some_and(|n| singular(*n)) { one } else { more })?;
                rest = after;
                continue;
            }
            let (which, len) = match (b.get(at + 1), b.get(at + 2)) {
                (Some(b'}'), _) => {
                    next += 1;
                    (next - 1, 2)
                }
                (Some(d @ b'0'..=b'9'), Some(b'}')) => ((d - b'0') as usize, 3),
                _ => {
                    self.write_char('{')?;
                    rest = &rest[at + 1..];
                    continue;
                }
            };
            last = which;
            if let Some(a) = args.get(which) {
                write!(self, "{}", a)?;
            }
            rest = &rest[at + len..];
        }
        self.write_str(rest)
    }
}

impl<W: Write + ?Sized> Say for W {}

/// What `told!` makes: a text and what goes in it, to show later.
pub struct Told<'a>(pub &'static str, pub &'a [&'a dyn Display]);

impl Display for Told<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.say(self.0, self.1)
    }
}

/// Like `format_args!`, in the language in use.
#[macro_export]
macro_rules! told {
    ($s:expr $(, $a:expr)* $(,)?) => {
        $crate::Told($crate::t!($s), &[$(&$a),*])
    };
}

#[macro_export]
macro_rules! t {
    ($s:expr) => {{
        const ROW: $crate::Row = *$crate::find($s);
        $crate::pick(&ROW)
    }};
}

#[macro_export]
macro_rules! key {
    ($s:expr) => {{
        const KEY: &str = $crate::find($s)[0];
        KEY
    }};
}

#[macro_export]
macro_rules! say {
    ($out:expr, $s:expr $(, $a:expr)* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::Say as _;
        $out.say($crate::t!($s), &[$(&$a),*])
    }};
}

#[macro_export]
macro_rules! sayln {
    ($out:expr, $s:expr $(, $a:expr)* $(,)?) => {
        $crate::say!($out, $s $(, $a)*).and_then(|()| {
            #[allow(unused_imports)]
            use core::fmt::Write as _;
            $out.write_str("\n")
        })
    };
}

#[cfg(feature = "alloc")]
#[macro_export]
macro_rules! text {
    ($s:expr $(, $a:expr)* $(,)?) => {{
        let mut text = $crate::String::new();
        let _ = $crate::say!(text, $s $(, $a)*);
        text
    }};
}

#[cfg(test)]
mod tests;
