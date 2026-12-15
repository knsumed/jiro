//! The jiro file tree. In M3 it is read-only and compiled into kiro; the
//! on-disk file system comes in M5.

pub const HOME: &str = "/jiro/home";
/// Longest path in bytes, and most names in one path.
pub const MAX_PATH: usize = 128;
pub const MAX_DEPTH: usize = 16;

pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
}

pub enum Kind {
    Folder(&'static [Entry]),
    File(&'static str),
}

impl Entry {
    pub fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder(_))
    }

    /// Entries of a folder (empty for a file).
    pub fn children(&self) -> &'static [Entry] {
        match self.kind {
            Kind::Folder(c) => c,
            Kind::File(_) => &[],
        }
    }
}

const fn file(name: &'static str, text: &'static str) -> Entry {
    Entry { name, kind: Kind::File(text) }
}

const fn folder(name: &'static str, children: &'static [Entry]) -> Entry {
    Entry { name, kind: Kind::Folder(children) }
}

pub static ROOT: Entry = folder(
    "",
    &[folder(
        "jiro",
        &[
            folder(
                "home",
                &[
                    file(
                        "welcome.txt",
                        "Welcome to jiro 0.1.\n\
                         You are in jsh, the jiro shell, inside the jyu terminal.\n\
                         Try: ls, cat notes.txt, cd /jiro/system, where, help.\n\
                         Tab completes commands and paths; Up and Down recall commands.\n",
                    ),
                    file("notes.txt", "jiro is written from scratch: no Linux, Unix or BSD inside.\n"),
                ],
            ),
            folder(
                "system",
                &[
                    file(
                        "about.txt",
                        "jiro - a from-scratch operating system.\n\
                         kernel: kiro (micro-kernel)\n\
                         terminal: jyu\n\
                         shell: jsh\n\
                         boot loader: jiro-boot\n",
                    ),
                    file("version.txt", "jiro 0.1\n"),
                    folder("programs", &[]),
                ],
            ),
        ],
    )],
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    NotAFolder,
    TooLong,
}

/// A normalized absolute path such as `/jiro/home`.
#[derive(Clone, Copy)]
pub struct Path {
    buf: [u8; MAX_PATH],
    len: usize,
}

impl Path {
    pub fn root() -> Path {
        let mut p = Path { buf: [0; MAX_PATH], len: 1 };
        p.buf[0] = b'/';
        p
    }

    /// Wraps an already normalized absolute path.
    pub fn from_str(s: &str) -> Option<Path> {
        if !s.starts_with('/') || s.len() > MAX_PATH {
            return None;
        }
        let mut p = Path { buf: [0; MAX_PATH], len: s.len() };
        p.buf[..s.len()].copy_from_slice(s.as_bytes());
        Some(p)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("/")
    }
}

impl core::fmt::Debug for Path {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolves `path` (absolute, or relative to `cwd`) to its normalized form and
/// its entry. `.` is skipped, `..` goes up (and stays at `/`).
pub fn resolve(cwd: &Path, path: &str) -> Result<(Path, &'static Entry), FsError> {
    // 1. Names of the target, from cwd (if relative) and path.
    let mut names: [&str; MAX_DEPTH] = [""; MAX_DEPTH];
    let mut depth: usize = 0;
    let start = if path.starts_with('/') { "" } else { cwd.as_str() };
    for name in start.split('/').chain(path.split('/')) {
        match name {
            "" | "." => {}
            ".." => depth = depth.saturating_sub(1),
            _ => {
                if depth == MAX_DEPTH {
                    return Err(FsError::TooLong);
                }
                names[depth] = name;
                depth += 1;
            }
        }
    }
    let names = &names[..depth];

    // 2. Normalized text.
    let len: usize = names.iter().map(|n| n.len() + 1).sum::<usize>().max(1);
    if len > MAX_PATH {
        return Err(FsError::TooLong);
    }
    let mut out = Path::root();
    out.len = 0;
    for n in names {
        out.buf[out.len] = b'/';
        out.buf[out.len + 1..out.len + 1 + n.len()].copy_from_slice(n.as_bytes());
        out.len += n.len() + 1;
    }
    if out.len == 0 {
        out = Path::root();
    }

    // 3. Walk the tree.
    let mut entry: &'static Entry = &ROOT;
    for n in names {
        if !entry.is_folder() {
            return Err(FsError::NotAFolder);
        }
        entry = entry.children().iter().find(|e| e.name == *n).ok_or(FsError::NotFound)?;
    }
    Ok((out, entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Path {
        Path::from_str(HOME).unwrap()
    }

    fn ok(cwd: &Path, path: &str) -> String {
        let (p, _) = resolve(cwd, path).unwrap();
        p.as_str().to_string()
    }

    #[test]
    fn absolute_path() {
        assert_eq!(ok(&home(), "/jiro/system/version.txt"), "/jiro/system/version.txt");
        let (_, e) = resolve(&home(), "/jiro/system/version.txt").unwrap();
        assert!(matches!(e.kind, Kind::File("jiro 0.1\n")));
        assert_eq!(ok(&home(), "/"), "/");
    }

    #[test]
    fn relative_path() {
        assert_eq!(ok(&home(), "notes.txt"), "/jiro/home/notes.txt");
        assert_eq!(ok(&Path::root(), "jiro"), "/jiro");
    }

    #[test]
    fn dot_and_dot_dot() {
        assert_eq!(ok(&home(), ".."), "/jiro");
        assert_eq!(ok(&home(), "./../system/./about.txt"), "/jiro/system/about.txt");
        assert_eq!(ok(&home(), "."), "/jiro/home");
    }

    #[test]
    fn parent_of_root_is_root() {
        assert_eq!(ok(&Path::root(), ".."), "/");
        assert_eq!(ok(&home(), "../../../../jiro"), "/jiro");
    }

    #[test]
    fn trailing_slash_ok() {
        assert_eq!(ok(&home(), "/jiro/system/"), "/jiro/system");
        assert_eq!(ok(&home(), "//jiro//home"), "/jiro/home");
    }

    #[test]
    fn missing_is_not_found() {
        assert_eq!(resolve(&home(), "nothing.txt").err(), Some(FsError::NotFound));
        assert_eq!(resolve(&home(), "/jiro/HOME").err(), Some(FsError::NotFound));
    }

    #[test]
    fn file_in_middle_is_not_a_folder() {
        assert_eq!(resolve(&home(), "/jiro/home/notes.txt/x").err(), Some(FsError::NotAFolder));
    }

    #[test]
    fn too_long_is_rejected() {
        let deep = "a/".repeat(MAX_DEPTH + 1);
        assert_eq!(resolve(&Path::root(), &deep).err(), Some(FsError::TooLong));
        let long = format!("/{}", "x".repeat(MAX_PATH));
        assert_eq!(resolve(&Path::root(), &long).err(), Some(FsError::TooLong));
    }
}
