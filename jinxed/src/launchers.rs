//! The programs listed in the arcane menu besides arcane's own: one small text
//! file each in `/arcane/menu`, named as the taskbar's file will know it.
//! `flat` writes them for the applications it installs; any program may, so
//! nothing in them is trusted.
//!
//! ```text
//! menu 1
//! name Calculator
//! run flat run org.gnome.Calculator
//! opens text/plain text/x-python
//! icon
//! 00000000ff3584e4...        (48 lines of 48 pixels, aarrggbb, premultiplied)
//! ```
//!
//! `run` names a program of `/arcane/system/programs`, never a path. `opens`
//! is for the file manager; lines jinxed does not know are skipped.

use crate::fs::{self, Path};
use crate::gfx::Color;

pub const FOLDER: &str = "/arcane/menu";
/// Zen: the menu has a row of its own for it, installed or not.
pub const BROWSER: &str = "app.zen_browser.zen";
/// shortcut: what comes after these is not in the menu (the store window
/// lists everything), until the menu scrolls.
pub const MAX: usize = 36;
/// The most files looked at: some may not be launchers.
const FILES: usize = 2 * MAX;
pub const FILE_MAX: usize = 24 << 10;
/// Icons are this wide and high; the classic menu shows them half as wide.
pub const ICON: usize = 48;
pub const ID_MAX: usize = 96;
const NAME_MAX: usize = 48;
const RUN_MAX: usize = 200;
const PROGRAMS: &str = "/arcane/system/programs/";

/// Text of at most `N` bytes, cut at a character boundary.
#[derive(Clone, Copy)]
struct Text<const N: usize> {
    b: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    const EMPTY: Text<N> = Text { b: [0; N], len: 0 };

    fn set(&mut self, s: &str) {
        self.len = 0;
        self.add(s);
    }

    fn add(&mut self, s: &str) {
        let n = s.floor_char_boundary(N - self.len);
        self.b[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
    }

    fn get(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

struct Launcher {
    /// Empty: a free place.
    id: Text<ID_MAX>,
    name: Text<NAME_MAX>,
    /// The program's path, a space, its arguments.
    run: Text<RUN_MAX>,
    has_icon: bool,
    icon: [Color; ICON * ICON],
    /// The last task started from it (its windows are this launcher's).
    group: u32,
    /// Its file was seen by the reload going on.
    seen: bool,
}

struct List {
    /// A launcher keeps its place as long as its file is there.
    at: [Launcher; MAX],
    /// The places in the menu's order: by name.
    order: [u8; MAX],
    n: usize,
    found: [Text<ID_MAX>; FILES],
    file: [u8; FILE_MAX],
}

/// All zeros: in .bss.
const EMPTY: List = List {
    at: [const { Launcher { id: Text::EMPTY, name: Text::EMPTY, run: Text::EMPTY, has_icon: false, icon: [0; ICON * ICON], group: 0, seen: false } }; MAX],
    order: [0; MAX],
    n: 0,
    found: [Text::EMPTY; FILES],
    file: [0; FILE_MAX],
};

#[cfg(not(test))]
fn list() -> &'static mut List {
    static mut LIST: List = EMPTY;
    // SAFETY: jinxed runs one thing at a time, and no one keeps what it reads
    // here across a switch.
    unsafe { &mut *core::ptr::addr_of_mut!(LIST) }
}

/// Each test, a thread, has its own.
#[cfg(test)]
fn list() -> &'static mut List {
    std::thread_local!(static L: *mut List = std::boxed::Box::into_raw(std::boxed::Box::new(EMPTY)));
    // SAFETY: this thread's, never freed.
    unsafe { &mut *L.with(|l| *l) }
}

/// Something in the folder changed: `take_changed` says so once.
static CHANGED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn changed() {
    CHANGED.store(true, core::sync::atomic::Ordering::Relaxed);
}

pub fn take_changed() -> bool {
    CHANGED.swap(false, core::sync::atomic::Ordering::Relaxed)
}

/// Names of files that are launchers: with a dot, so that none is one of
/// arcane's own words in the taskbar's file.
pub fn valid_id(id: &str) -> bool {
    id.len() <= ID_MAX && !id.starts_with('.') && id.contains('.') && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn low(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(char::to_lowercase)
}

/// Names the menu's own rows and windows have: another's launcher shows its
/// id instead, not to pass for them.
fn is_ours(name: &str) -> bool {
    use crate::desktop::{APPS, MORE, PLACES};
    let own = APPS.iter().map(|a| a.1).chain(MORE.map(|m| m.1)).chain(PLACES.iter().map(|p| p.1)).chain(["jyu", "arcane", "lock", "restart", "shut down"]);
    // As the menu shows them, in English and in the language in use.
    own.into_iter().any(|o| low(name).eq(low(o)) || low(name).eq(low(lang::tr(o))))
}

impl Launcher {
    /// Reads its file; `None`: it is not a launcher.
    fn parse(&mut self, id: &str, text: &str) -> Option<()> {
        let mut lines = text.lines();
        if lines.next()?.trim_end() != "menu 1" {
            return None;
        }
        self.name.set(id);
        self.run.set("");
        self.has_icon = false;
        while let Some(line) = lines.next() {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let rest = rest.trim();
            let plain = !rest.is_empty() && !rest.chars().any(char::is_control);
            match key {
                "name" if plain && !is_ours(rest) => self.name.set(rest),
                "run" if plain => {
                    let (program, args) = rest.split_once(' ').unwrap_or((rest, ""));
                    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
                    if !program.bytes().all(word) || PROGRAMS.len() + rest.len() + ".jx ".len() > RUN_MAX {
                        return None;
                    }
                    self.run.set(PROGRAMS);
                    for s in [program, ".jx ", args.trim_start()] {
                        self.run.add(s);
                    }
                }
                "icon" => {
                    for row in self.icon.chunks_exact_mut(ICON) {
                        let line = lines.next()?.trim_end().as_bytes();
                        if line.len() != ICON * 8 {
                            return None;
                        }
                        for (p, hex) in row.iter_mut().zip(line.chunks_exact(8)) {
                            let hex = core::str::from_utf8(hex).ok().filter(|h| !h.starts_with('+'))?;
                            *p = u32::from_str_radix(hex, 16).ok()?;
                        }
                    }
                    self.has_icon = true;
                }
                _ => {}
            }
        }
        (self.run.len > 0).then_some(())
    }
}

/// Reads the folder again: `names` gives each file's name to its argument,
/// `read` fills a buffer with a file and says how much of it there is.
/// `pinned` ones and those listed already come first: when there are too
/// many, a new one does not take their place.
pub fn reload(pinned: impl Fn(&str) -> bool, names: impl Fn(&mut dyn FnMut(&str)), mut read: impl FnMut(&str, &mut [u8]) -> Option<usize>) {
    let List { at, order, n, found, file } = list();
    // The names first: `read` uses the same disk as `names`.
    let mut count = 0;
    for first in [true, false] {
        names(&mut |name| {
            let known = pinned(name) || at.iter().any(|l| l.id.get() == name);
            if count < FILES && valid_id(name) && known == first {
                found[count].set(name);
                count += 1;
            }
        });
    }
    let found = &found[..count];
    for l in at.iter_mut() {
        l.seen = false;
        if !found.iter().any(|f| f.get() == l.id.get()) {
            l.id.len = 0;
        }
    }
    for id in found.iter().map(|f| f.get()) {
        let Some(path) = Path::from_str(FOLDER).and_then(|f| fs::resolve(&f, id).ok()) else { continue };
        let Some(size) = read(path.as_str(), file).filter(|&s| s < FILE_MAX) else { continue };
        let Ok(text) = core::str::from_utf8(&file[..size]) else { continue };
        let i = at.iter().position(|l| l.id.get() == id).or_else(|| at.iter().position(|l| l.id.len == 0));
        let Some(l) = i.map(|i| &mut at[i]) else { continue };
        if l.id.get() != id {
            l.group = 0;
        }
        l.seen = l.parse(id, text).is_some();
        l.id.set(if l.seen { id } else { "" });
    }
    *n = 0;
    for i in 0..MAX {
        if !at[i].seen {
            at[i].id.len = 0;
        }
        if !at[i].seen || at[i].id.get() == BROWSER {
            continue;
        }
        let key = |i: usize| at[i].name.get().chars().flat_map(char::to_lowercase);
        let to = order[..*n].iter().position(|&o| key(i).lt(key(o as usize))).unwrap_or(*n);
        order.copy_within(to..*n, to + 1);
        order[to] = i as u8;
        *n += 1;
    }
}

/// The launchers' places, in the menu's order; the browser's is not there.
pub fn order() -> &'static [u8] {
    let l = list();
    &l.order[..l.n]
}

fn all() -> core::ops::Range<u8> {
    0..MAX as u8
}

fn get(i: u8) -> Option<&'static mut Launcher> {
    list().at.get_mut(i as usize).filter(|l| l.id.len > 0)
}

pub fn id(i: u8) -> Option<&'static str> {
    get(i).map(|l| l.id.get())
}

pub fn name(i: u8) -> Option<&'static str> {
    get(i).map(|l| l.name.get())
}

/// `ICON` x `ICON` premultiplied pixels.
pub fn icon(i: u8) -> Option<&'static [Color]> {
    get(i).filter(|l| l.has_icon).map(|l| &l.icon[..])
}

/// The program it starts and the arguments.
pub fn run(i: u8) -> Option<(&'static str, &'static str)> {
    get(i)?.run.get().split_once(' ')
}

pub fn find(id: &str) -> Option<u8> {
    all().find(|&i| self::id(i) == Some(id))
}

/// `path` was started with `args`, as task `task`: from which launcher, or
/// as one would (a file opened with its application)?
pub fn started(path: &str, args: &str, task: u32) {
    let same = |i: u8| run(i).is_some_and(|(p, a)| p == path && args.strip_prefix(a).is_some_and(|r| r.is_empty() || r.starts_with(' ')));
    if let Some(l) = all().find(|&i| same(i)).and_then(get) {
        l.group = task;
    }
}

/// The launcher the program `group` was started from.
pub fn of_group(group: u32) -> Option<u8> {
    all().find(|&i| group != 0 && get(i).is_some_and(|l| l.group == group))
}

#[cfg(test)]
pub(crate) mod tests;
