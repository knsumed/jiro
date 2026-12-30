//! What a file is, by its name (and, with no known ending, its first
//! bytes), and what opens it.

use alloc::format;
use alloc::string::String;
use lang::{t, text};

pub const HOME: &str = "/arcane/home";
/// What is deleted waits here, on arcane's own disk.
pub const BIN: &str = "/arcane/home/.bin";
/// A line for each thing thrown there: its name in the bin, a tab, its folder.
pub const BIN_LIST: &str = "/arcane/home/.files/bin";
/// Each stick's files are in a folder of it.
pub const STICKS: &str = "/arcane/usb";
const PROGRAMS: &str = "/arcane/system/programs";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Page,
    Picture,
    Sound,
    Text,
    Program,
    Other,
}

/// The system's icon of each.
pub const ICONS: [(Kind, &str); 7] = [
    (Kind::Folder, "files"),
    (Kind::Page, "page"),
    (Kind::Picture, "picture"),
    (Kind::Sound, "sound"),
    (Kind::Text, "text"),
    (Kind::Program, "program"),
    (Kind::Other, "other"),
];

impl Kind {
    pub fn of(name: &str, folder: bool) -> Kind {
        if folder {
            return Kind::Folder;
        }
        let Some((_, end)) = name.rsplit_once('.') else { return Kind::Other };
        match end.to_ascii_lowercase().as_str() {
            "html" | "htm" => Kind::Page,
            "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "svg" | "ico" | "cur" | "qoi" | "tif" | "tiff" => Kind::Picture,
            "wav" | "flac" | "mp3" | "ogg" | "oga" => Kind::Sound,
            "jx" => Kind::Program,
            "txt" | "md" | "jl" | "rs" | "c" | "h" | "py" | "js" | "css" | "json" | "toml" | "csv" | "log" | "conf" | "ini"
            | "sh" | "xml" => Kind::Text,
            _ => Kind::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Folder => t!("folder"),
            Kind::Page => t!("web page"),
            Kind::Picture => t!("picture"),
            Kind::Sound => t!("sound"),
            Kind::Text => t!("text"),
            Kind::Program => t!("program"),
            Kind::Other => t!("file"),
        }
    }

    /// The program that opens it.
    pub fn opener(self) -> Option<&'static str> {
        match self {
            Kind::Page => Some("tabi"),
            Kind::Picture => Some("view"),
            Kind::Sound => Some("music"),
            Kind::Text => Some("edit"),
            Kind::Folder | Kind::Program | Kind::Other => None,
        }
    }
}

pub fn program_path(name: &str) -> String {
    format!("{PROGRAMS}/{name}.jx")
}

/// What the opener is given for `path`: tabi reads a web address.
pub fn argument(kind: Kind, path: &str) -> String {
    if kind != Kind::Page {
        return String::from(path);
    }
    let mut a = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            a.push(b as char);
        } else {
            a.push_str(&format!("%{b:02X}"));
        }
    }
    a
}

/// Whether a file that starts with `b` (cut anywhere) looks like text.
pub fn is_text(b: &[u8]) -> bool {
    let whole = match core::str::from_utf8(b) {
        Ok(_) => true,
        // Cut in the middle of a character.
        Err(e) => e.error_len().is_none() && e.valid_up_to() > 0,
    };
    whole && !b.iter().any(|&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t' | 0x0C | 0x1B))
}

pub fn size_text(n: u32) -> String {
    let unit = |shift: u32, name: &str| {
        let rounded = |by: u64| (n as u64 * by + (1 << (shift - 1))) >> shift;
        let tenths = rounded(10);
        if tenths < 100 { format!("{}{}{} {name}", tenths / 10, lang::point(), tenths % 10) } else { format!("{} {name}", rounded(1)) }
    };
    match n {
        0..=1023 => text!("{} B", n),
        // From 1023.5 KiB on it would say 1024 KiB.
        1024..=1_048_063 => unit(10, t!("KiB")),
        1_048_064..=1_073_217_535 => unit(20, t!("MiB")),
        _ => unit(30, t!("GiB")),
    }
}

/// Why `name` cannot name a file or a folder.
pub fn name_error(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some(t!("type a name"))
    } else if name == "." || name == ".." {
        Some(t!("that name stands for a folder"))
    } else if name.contains('/') {
        Some(t!("a name has no / in it"))
    } else if name.len() > 255 {
        Some(t!("the name is too long"))
    } else if name.starts_with(' ') || name.ends_with(' ') {
        Some(t!("a name does not start or end with a space"))
    } else {
        None
    }
}

/// `name`, or with a number if it is taken: `notes 2.txt`. Case does not
/// make a difference: it does not on a stick.
pub fn free_name(name: &str, taken: &[String]) -> String {
    let is_taken = |n: &str| taken.iter().any(|t| t.trim_end_matches('/').to_lowercase() == n.to_lowercase());
    if !is_taken(name) {
        return String::from(name);
    }
    let (stem, end) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    let mut n = 2;
    loop {
        let new = format!("{stem} {n}{end}");
        if !is_taken(&new) {
            return new;
        }
        n += 1;
    }
}

pub fn join(folder: &str, name: &str) -> String {
    format!("{}/{}", folder.trim_end_matches('/'), name)
}

/// The folder a path is in, and its name; ("/", "") for the root.
pub fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(x) => x,
        None => ("/", path),
    }
}

/// Whether arcane keeps `path` where it is, with all it holds: its own
/// folders (as jinxed's `is_arcane_folder`), and a stick as a whole.
pub fn is_arcanes(path: &str) -> bool {
    path.split('/').filter(|n| !n.is_empty()).count() < 3 || path.strip_prefix(STICKS).is_some_and(|r| !r[1..].contains('/'))
}

/// Whether two paths are on the same disk: arcane's, or one stick.
pub fn same_disk(a: &str, b: &str) -> bool {
    let stick = |p: &str| p.strip_prefix(STICKS).and_then(|r| r.strip_prefix('/')).map(|r| String::from(r.split('/').next().unwrap_or("")));
    stick(a) == stick(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_openers() {
        for (name, kind, opener) in [
            ("a.HTML", Kind::Page, Some("tabi")),
            ("a.b.jpeg", Kind::Picture, Some("view")),
            ("a.WebP", Kind::Picture, Some("view")),
            ("chime.wav", Kind::Sound, Some("music")),
            ("a.Mp3", Kind::Sound, Some("music")),
            ("notes.txt", Kind::Text, Some("edit")),
            ("snake.jx", Kind::Program, None),
            ("txt", Kind::Other, None),
            ("x.pdf", Kind::Other, None),
        ] {
            assert_eq!((Kind::of(name, false), Kind::of(name, false).opener()), (kind, opener), "{name}");
        }
        assert_eq!(Kind::of("site.html", true), Kind::Folder);
        assert_eq!(argument(Kind::Page, "/arcane/home/été 1#.html"), "file:///arcane/home/%C3%A9t%C3%A9%201%23.html");
        assert_eq!(argument(Kind::Text, "/arcane/home/a b.txt"), "/arcane/home/a b.txt");
    }

    #[test]
    fn text_or_not() {
        assert!(is_text(b"") && is_text("caf\u{e9}\n".as_bytes()));
        assert!(is_text(&"caf\u{e9}".as_bytes()[..4]), "cut in the e");
        assert!(!is_text(b"\x7fELF\0") && !is_text(b"a\xff\xfeb") && !is_text(b"\xe9"));
    }

    #[test]
    fn sizes() {
        for (n, s) in [(0, "0 B"), (1023, "1023 B"), (1024, "1.0 KiB"), (12844, "13 KiB"), (1_048_063, "1023 KiB"), (1_048_064, "1.0 MiB"),
            (1_258_291, "1.2 MiB"), (u32::MAX, "4.0 GiB")] {
            assert_eq!(size_text(n), s);
        }
    }

    #[test]
    fn names() {
        for bad in ["", ".", "..", "a/b", " a", "a ", &"x".repeat(256)] {
            assert!(name_error(bad).is_some(), "{bad}");
        }
        for good in ["a", ".tabi", "my file.txt", &"x".repeat(255)] {
            assert_eq!(name_error(good), None);
        }
        let taken = ["notes.txt", "Notes 2.TXT", "docs/", ".tabi/"].map(String::from);
        assert_eq!(free_name("a.txt", &taken), "a.txt");
        assert_eq!(free_name("notes.txt", &taken), "notes 3.txt");
        assert_eq!(free_name("docs", &taken), "docs 2");
        assert_eq!(free_name(".tabi", &taken), ".tabi 2");
    }

    #[test]
    fn paths() {
        assert_eq!((join("/", "a").as_str(), join("/a", "b").as_str()), ("/a", "/a/b"));
        assert_eq!((split("/a/b"), split("/a"), split("/")), (("/a", "b"), ("/", "a"), ("/", "")));
        for p in ["/", "/arcane", "/arcane/home", "/arcane/linux", "/arcane/usb", "/arcane/usb/usb0"] {
            assert!(is_arcanes(p), "{p}");
        }
        assert!(!is_arcanes("/arcane/home/a") && !is_arcanes("/arcane/usb/usb0/a"));
        assert!(same_disk("/arcane/home/a", "/arcane/b") && same_disk("/arcane/usb/usb0/a", "/arcane/usb/usb0"));
        assert!(!same_disk("/arcane/usb/usb0/a", "/arcane/usb/usb1/a") && !same_disk("/arcane/usb/usb0/a", "/arcane/home"));
    }
}
