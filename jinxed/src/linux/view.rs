//! What a Linux program kept apart (a Flatpak application) sees as `/`: a
//! folder of its own, with a few of arcane's folders at places in it. Every
//! path it gives goes through here, so it can name nothing else.

use core::cell::Cell;

use super::abi::{self, ENAMETOOLONG};
use crate::fs::{self, Path};

/// Folders and files one view may show.
pub const MOUNTS: usize = 32;

/// Where the user's files are.
const USERS: [&str; 2] = [fs::HOME, "/arcane/usb"];

/// Where the program finds its message bus, if it has one.
pub const BUS: &str = "/run/user/1000/bus";

/// What the program may do with a thing shown to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Right {
    /// A folder or a file it only reads.
    See,
    /// A folder it changes, but not its name.
    Open,
    /// A file it changes; a save may put another in its place.
    File,
}

/// arcane's `to`, at the program's `at`.
#[derive(Clone, Copy)]
struct Mount {
    at: Path,
    to: Path,
    right: Right,
}

const NOTHING: Mount = Mount { at: Path::NONE, to: Path::NONE, right: Right::See };

pub struct View {
    /// What is not in a mount: the program's own folder.
    root: Path,
    /// More may come while it runs (`show`).
    mounts: [Cell<Mount>; MOUNTS],
    n: Cell<usize>,
    /// It may use the network.
    pub net: bool,
    /// It may play sound and listen to the microphone.
    pub sound: bool,
    /// It may ask to see through the camera.
    pub camera: bool,
    /// The task that answers on its bus (any, from `read`); 0: it has none.
    pub bus: u32,
}

/// What follows `folder` in `path` (`""`, or it starts with `/`), if
/// `path` is `folder` or in it.
fn within<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    if folder == "/" {
        return Some(if path == "/" { "" } else { path });
    }
    path.strip_prefix(folder).filter(|r| r.is_empty() || r.starts_with('/'))
}

fn joined(folder: &str, rest: &str) -> Option<Path> {
    let folder = if folder == "/" { "" } else { folder };
    let mut b = [0u8; fs::MAX_PATH];
    let n = folder.len() + rest.len();
    b.get_mut(..folder.len())?.copy_from_slice(folder.as_bytes());
    b.get_mut(folder.len()..n)?.copy_from_slice(rest.as_bytes());
    if n == 0 { Some(Path::root()) } else { Path::from_str(core::str::from_utf8(&b[..n]).ok()?) }
}

/// A path as `resolve` would write it.
fn whole(p: &str) -> Option<Path> {
    fs::resolve(&Path::root(), p).ok().filter(|r| r.as_str() == p)
}

impl View {
    /// Whether it is shown the folder gamepads are in.
    pub fn pads(&self) -> bool {
        Path::from_str("/dev/input").is_some_and(|p| self.arcane(&p).is_ok_and(|p| within(p.as_str(), abi::PADS).is_some()))
    }

    /// The arcane folder it sees as `/`.
    pub fn root(&self) -> &str {
        self.root.as_str()
    }

    pub const EMPTY: View = View { root: Path::NONE, mounts: [const { Cell::new(NOTHING) }; MOUNTS], n: Cell::new(0), net: false, sound: false, camera: false, bus: 0 };

    /// Reads what `flat` asks for, one thing a line, its parts between
    /// tabs: `root PATH`, then `see AT PATH`, `open AT PATH`,
    /// `file AT PATH`, `net`, `sound`, `camera` and `bus`. Other lines are for who starts the
    /// program. None: a line is wrong, or shows what no program may see. In
    /// place: a view is too big for jinxed's stack.
    pub fn read(&mut self, text: &str) -> Option<()> {
        (self.n, self.net, self.sound, self.camera, self.bus) = (Cell::new(0), false, false, false, 0);
        let path = |p: Option<&str>| whole(p?).filter(|p| !fs::has_private(p.as_str()));
        let mut lines = text.lines();
        self.root = path(lines.next()?.strip_prefix("root\t"))?;
        for l in lines {
            let mut parts = l.split('\t');
            let right = match parts.next()? {
                "see" => Right::See,
                "open" => Right::Open,
                "file" => Right::File,
                "net" => {
                    self.net = true;
                    continue;
                }
                "sound" => {
                    self.sound = true;
                    continue;
                }
                "camera" => {
                    self.camera = true;
                    continue;
                }
                "bus" => {
                    self.bus = u32::MAX;
                    continue;
                }
                _ => continue,
            };
            let at = whole(parts.next()?).filter(|p| p.as_str() != "/")?;
            let to = path(parts.next())?;
            if !self.add(Mount { at, to, right }) {
                return None;
            }
        }
        Some(())
    }

    fn add(&self, m: Mount) -> bool {
        let n = self.n.get();
        let Some(place) = self.mounts.get(n) else { return false };
        place.set(m);
        self.n.set(n + 1);
        true
    }

    /// Shows arcane path `p` too, at the same place, to be changed: a file, or
    /// a folder with what is in it. False: it is not the user's (arcane's own
    /// folders are never given, whatever was clicked), or there is no room.
    pub fn show(&self, p: &Path, folder: bool) -> bool {
        if !USERS.iter().any(|f| within(p.as_str(), f).is_some()) {
            return false;
        }
        let right = if folder { Right::Open } else { Right::File };
        self.open(p.as_str()) && self.shown(p.as_str()) == *p || self.add(Mount { at: *p, to: *p, right })
    }

    /// Lets what would start in the view `new` start in this one, of the same
    /// application: the files it was to be given are shown here too. False:
    /// it may do something else (a new version, say), or there is no room.
    pub fn takes(&self, new: &View) -> bool {
        let same = |a: &Mount, b: &Mount| (a.at, a.to, a.right) == (b.at, b.to, b.right);
        let file = |m: &Mount| m.right == Right::File;
        let has = |v: &View, m: &Mount| v.all().any(|o| same(&o, m));
        let rights = |v: &View| (v.root, v.net, v.sound, v.camera, v.bus != 0);
        rights(self) == rights(new)
            && new.all().all(|m| file(&m) || has(self, &m))
            // More was shown to this one while it ran.
            && self.all().all(|m| m.right != Right::See || has(new, &m))
            && new.all().filter(file).all(|m| has(self, &m) || self.show(&m.to, false))
    }

    /// Does the program's `p` name its bus?
    pub fn is_bus(&self, cwd: &Path, p: &[u8]) -> bool {
        self.bus != 0 && abi::text(p).ok().and_then(|p| fs::resolve(&self.shown(cwd.as_str()), p).ok()).is_some_and(|p| p.as_str() == BUS)
    }

    fn all(&self) -> impl Iterator<Item = Mount> + '_ {
        self.mounts[..self.n.get()].iter().map(Cell::get)
    }

    /// The arcane path of the program's path `p` (absolute).
    pub fn arcane(&self, p: &Path) -> Result<Path, i64> {
        let best = self.all().filter_map(|m| Some((m, within(p.as_str(), m.at.as_str())?))).min_by_key(|(_, r)| r.len());
        let (to, rest) = best.map_or((self.root, within(p.as_str(), "/").unwrap_or("")), |(m, r)| (m.to, r));
        joined(to.as_str(), rest).ok_or(-ENAMETOOLONG)
    }

    /// The mount arcane path `p` is in, and what follows it there.
    fn mount<'a>(&self, p: &'a str) -> Option<(Mount, &'a str)> {
        self.all().filter_map(|m| Some((m, within(p, m.to.as_str())?))).min_by_key(|(_, r)| r.len())
    }

    /// What the program calls arcane path `p`.
    pub fn shown(&self, p: &str) -> Path {
        if super::procfs::is_made(p) {
            return Path::from_str(p).unwrap_or(Path::root());
        }
        match self.mount(p) {
            Some((m, rest)) => joined(m.at.as_str(), rest),
            None => joined("", within(p, self.root.as_str()).unwrap_or("")),
        }
        .unwrap_or(Path::root())
    }

    /// Does the program see `folder`, or a thing in it?
    pub fn uses(&self, folder: &str) -> bool {
        self.all().map(|m| m.to).chain([self.root]).any(|p| within(p.as_str(), folder).is_some())
    }

    /// How much of arcane path `p` leads to what the program sees: no link is
    /// looked for there.
    pub fn outside(&self, p: &str) -> usize {
        self.mount(p).map_or(self.root.as_str().len(), |(m, _)| m.to.as_str().len())
    }

    /// Calls `f` with each place something is shown at, and whether the
    /// program may change it.
    pub fn each_place(&self, mut f: impl FnMut(&str, bool)) {
        for m in self.all() {
            f(m.at.as_str(), m.right != Right::See);
        }
    }

    /// May the program change arcane path `p`, or what is in it?
    pub fn open(&self, p: &str) -> bool {
        match self.mount(p) {
            Some((m, _)) => m.right != Right::See,
            None => within(p, self.root.as_str()).is_some(),
        }
    }

    /// May the program change, replace or delete `p` itself?
    pub fn may_change(&self, p: &str) -> bool {
        let place = p.len() == self.outside(p);
        self.open(p) && (!place || self.mount(p).is_some_and(|(m, _)| m.right == Right::File))
    }
}

/// `abi::path`, for a program with a view or without.
pub fn path(view: Option<&View>, cwd: &Path, p: &[u8]) -> Result<abi::Target, i64> {
    let Some(v) = view else { return abi::path(cwd, p) };
    let s = abi::text(p)?;
    let full = fs::resolve(&v.shown(cwd.as_str()), s).map_err(|_| -ENAMETOOLONG)?;
    match abi::device(full.as_str()) {
        Some(abi::Target::Snd(_)) if !v.sound => Err(-abi::ENOENT),
        Some(abi::Target::Camera) if !v.camera => Err(-abi::ENOENT),
        Some(abi::Target::Gpu) => Err(-abi::ENOENT),
        // Gamepads, if it is shown their folder.
        Some(abi::Target::Pad(_)) if !v.pads() => Err(-abi::ENOENT),
        Some(t) => Ok(t),
        None => v.arcane(&full).map(abi::Target::Arcane),
    }
}

/// `abi::shown`, for a program with a view or without.
pub fn shown(view: Option<&View>, p: &str) -> Path {
    match view {
        Some(v) => v.shown(p),
        None => Path::from_str(abi::shown(p)).unwrap_or(Path::root()),
    }
}
