//! Paths in the arcane file tree. The files themselves live on the disk
//! (jfs); this module only turns what the user types into a normalized
//! absolute path.

use crate::linux::notify::Did;

pub const HOME: &str = "/arcane/home";
/// Longest path in bytes (as jfs), and most names in one path.
pub const MAX_PATH: usize = jfs::MAX_PATH;
pub const MAX_DEPTH: usize = 32;

pub const SYSTEM_FOLDER: &str = "/arcane/system";
pub const PROGRAMS_FOLDER: &str = "/arcane/system/programs";
pub const SERVICES_FOLDER: &str = "/arcane/system/services";
pub const LOGS_FOLDER: &str = "/arcane/system/logs";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsError {
    TooLong,
}

/// A normalized absolute path such as `/arcane/home`.
#[derive(Clone, Copy)]
pub struct Path {
    buf: [u8; MAX_PATH],
    len: usize,
}

impl Path {
    /// No path yet: all zeros, so a table of them takes no room in jinxed's
    /// file.
    pub const NONE: Path = Path { buf: [0; MAX_PATH], len: 0 };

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

impl PartialEq for Path {
    fn eq(&self, other: &Path) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Path {}

impl core::fmt::Debug for Path {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolves `path` (absolute, or relative to `cwd`) to its normalized form.
/// `.` is skipped, `..` goes up (and stays at `/`).
pub fn resolve(cwd: &Path, path: &str) -> Result<Path, FsError> {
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
    Ok(out)
}

/// Programs may write any file but those under /arcane/system: the system
/// programs, services and logs are changed from jsh only. `path` is
/// normalized and absolute.
pub fn program_may_write(path: &str) -> bool {
    let rest = path.strip_prefix(SYSTEM_FOLDER);
    !matches!(rest, Some(r) if r.is_empty() || r.starts_with('/'))
}

/// May a program drag what it asked `kind` of to another's window, which reads
/// it as itself? One the user did not start, only a file it can read.
pub fn may_drag(trusted: bool, path: &str, kind: Result<jfs::Kind, jfs::Error>) -> bool {
    trusted || !is_private(path) && matches!(kind, Ok(jfs::Kind::File | jfs::Kind::Link))
}

/// Programs may delete or move any file or folder they may write, but
/// arcane's own folders and where the sticks are.
pub fn program_may_remove(path: &str) -> bool {
    program_may_write(path) && !has_private(path) && !is_arcane_folder(path) && !is_mount(path)
}

/// What a program gets for a change of the files: 0, or a negative code
/// (their texts: `error_text` in jrt/src/sys.rs).
pub fn change_code(r: Result<(), jfs::Error>) -> i64 {
    use jfs::Error::*;
    match r {
        Ok(()) => 0,
        Err(NotFound | NotAFolder) => -2,
        Err(Exists) => -3,
        Err(BadName) => -4,
        Err(TooLong) => -5,
        Err(DiskFull | TableFull) => -6,
        Err(NotEmpty) => -7,
        Err(IntoItself) => -8,
        Err(Protected) => -9,
        Err(_) => -1,
    }
}

/// A folder's things for a program (`list`): one line per thing, `name`
/// or `name/` for a folder, as many whole lines as fit in `buf`; returns
/// the length all the lines need (past `buf.len()`, the program asks again
/// with more room). `list` calls its argument for each thing and is false
/// for a missing folder (then None). The private files are never named.
pub fn list_lines(folder: &str, buf: &mut [u8], list: impl FnOnce(&mut dyn FnMut(&str, bool)) -> bool) -> Option<usize> {
    let mut need = 0usize;
    let mut full = false;
    let ok = list(&mut |name, is_folder| {
        let in_folder = |p: &'static str| p.strip_prefix(folder.trim_end_matches('/')).and_then(|r| r.strip_prefix('/'));
        if PRIVATE.iter().any(|p| in_folder(p) == Some(name)) {
            return;
        }
        let n = name.len() + is_folder as usize + 1;
        if !full && need + n <= buf.len() {
            buf[need..need + name.len()].copy_from_slice(name.as_bytes());
            if is_folder {
                buf[need + name.len()] = b'/';
            }
            buf[need + n - 1] = b'\n';
        } else {
            full = true;
        }
        need += n;
    });
    if ok { Some(need) } else { None }
}

/// The account, the keys of the devices paired over Bluetooth and the Wi-Fi's
/// passwords: no program reads or writes them, and jsh does not show or
/// change them (the installer and the settings write them).
const PRIVATE: [&str; 3] = [crate::account::PATH, crate::bt::bonds::PATH, crate::wifi::known::PATH];

pub fn is_private(path: &str) -> bool {
    PRIVATE.contains(&path)
}

/// True for the folders below /arcane that hold a private file: moving or
/// deleting them would take it along. (/ and /arcane themselves can never be
/// changed: jfs refuses.)
pub fn holds_private(path: &str) -> bool {
    path.len() > jfs::ROOT.len()
        && PRIVATE.iter().any(|p| p.strip_prefix(path).is_some_and(|rest| rest.starts_with('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Path {
        Path::from_str(HOME).unwrap()
    }

    #[test]
    fn list_lines_names_things_and_hides_the_account() {
        let things: &[(&str, bool)] = &[("account.txt", false), ("wifi.txt", false), ("programs", true), ("certs.pem", false)];
        let each = |f: &mut dyn FnMut(&str, bool)| {
            for &(n, d) in things {
                f(n, d);
            }
            true
        };
        let mut buf = [0u8; 64];
        let n = list_lines("/arcane/system", &mut buf, each).unwrap();
        assert_eq!(&buf[..n], b"programs/\ncerts.pem\n");
        // In another folder, account.txt is an ordinary name.
        let n = list_lines("/arcane/home", &mut buf, each).unwrap();
        assert_eq!(&buf[..n], b"account.txt\nwifi.txt\nprograms/\ncerts.pem\n");
        // Too small: whole lines only, and the length all of them need.
        let mut small = [b'x'; 12];
        assert_eq!(list_lines("/arcane/home", &mut small, each), Some(41));
        assert_eq!(&small, b"account.txt\n");
        let mut none = [0u8; 0];
        assert_eq!(list_lines("/", &mut none, each), Some(41));
        assert_eq!(list_lines("/nothing", &mut buf, |_| false), None);
    }

    #[test]
    fn a_program_drags_only_what_it_reads() {
        use jfs::{Error, Kind};
        // A folder may hold what it may not read.
        for (kind, may) in [(Ok(Kind::File), true), (Ok(Kind::Folder), false), (Err(Error::Protected), false), (Err(Error::NotFound), false)] {
            assert_eq!((may_drag(false, "/a", kind), may_drag(true, "/a", kind)), (may, true));
        }
        assert!(!may_drag(false, PRIVATE[0], Ok(Kind::File)));
    }

    #[test]
    fn the_account_file_is_private() {
        assert!(is_private("/arcane/system/account.txt"));
        assert!(is_private("/arcane/system/bluetooth.txt"));
        assert!(is_private("/arcane/system/wifi.txt"));
        assert!(!is_private("/arcane/system/account.txt2"));
        assert!(!is_private("/arcane/home/account.txt"));
        assert!(holds_private("/arcane/system"));
        assert!(!holds_private("/arcane"));
        assert!(!holds_private("/"));
        assert!(!holds_private("/arcane/sys"));
        assert!(!holds_private("/arcane/system/account.txt"));
        assert!(!holds_private("/arcane/home"));
    }

    #[test]
    fn programs_may_not_write_the_system() {
        assert!(!program_may_write("/arcane/system"));
        assert!(!program_may_write("/arcane/system/programs/hello.jx"));
        assert!(!program_may_write("/arcane/system/services/evil.txt"));
        assert!(program_may_write("/arcane/home/notes.txt"));
        assert!(program_may_write("/arcane/systems.txt"));
        assert!(program_may_write("/arcane/system2/x"));
    }

    #[test]
    fn programs_may_not_remove_arcanes_folders() {
        for p in ["/", "/arcane", "/arcane/home", "/arcane/linux", "/arcane/system", "/arcane/system/account.txt", "/arcane/system/a/b",
            "/arcane/usb", "/arcane/usb/usb0"] {
            assert!(!program_may_remove(p), "{p}");
        }
        for p in ["/arcane/home/a", "/arcane/home/downloads", "/arcane/usb/usb0/a"] {
            assert!(program_may_remove(p), "{p}");
        }
        assert_eq!(change_code(Ok(())), 0);
        assert_eq!(change_code(Err(jfs::Error::Protected)), -9);
        assert_eq!(change_code(Err(jfs::Error::Io)), -1);
    }

    fn ok(cwd: &Path, path: &str) -> String {
        resolve(cwd, path).unwrap().as_str().to_string()
    }

    #[test]
    fn absolute_path() {
        assert_eq!(ok(&home(), "/arcane/system/version.txt"), "/arcane/system/version.txt");
        assert_eq!(ok(&home(), "/"), "/");
    }

    #[test]
    fn relative_path() {
        assert_eq!(ok(&home(), "notes.txt"), "/arcane/home/notes.txt");
        assert_eq!(ok(&Path::root(), "arcane"), "/arcane");
    }

    #[test]
    fn dot_and_dot_dot() {
        assert_eq!(ok(&home(), ".."), "/arcane");
        assert_eq!(ok(&home(), "./../system/./about.txt"), "/arcane/system/about.txt");
        assert_eq!(ok(&home(), "."), "/arcane/home");
    }

    #[test]
    fn parent_of_root_is_root() {
        assert_eq!(ok(&Path::root(), ".."), "/");
        assert_eq!(ok(&home(), "../../../../arcane"), "/arcane");
    }

    #[test]
    fn trailing_slash_ok() {
        assert_eq!(ok(&home(), "/arcane/system/"), "/arcane/system");
        assert_eq!(ok(&home(), "//arcane//home"), "/arcane/home");
    }

    #[test]
    fn what_is_within_what() {
        assert!(is_within("/arcane/home", "/"));
        assert!(is_within("/arcane/home/a", "/arcane/home"));
        assert!(is_within("/arcane/home", "/arcane/home"));
        assert!(!is_within("/arcane/homes", "/arcane/home"));
        assert!(!is_within("/arcane/Home/a", "/arcane/home"), "case counts on jfs");
        assert!(is_within("/arcane/usb/usb0/a/b", "/arcane/usb/usb0/A"), "not on a stick");
        assert!(is_within("/arcane/usb/usb0/é/b", "/arcane/usb/usb0/é"));
        assert!(!is_within("/arcane/usb/usb0/éa", "/arcane/usb/usb0/é"));
        assert!(has_private("/") && has_private("/arcane") && has_private("/arcane/system"));
        assert!(!has_private("/arcane/home"));
        assert!(is_arcane_folder("/arcane/home") && is_arcane_folder(PROGRAMS_FOLDER) && !is_arcane_folder("/arcane/home/a"));
    }

    #[test]
    fn disks_of_paths() {
        assert!(same_disk("/arcane/home/a", "/arcane/b"));
        assert!(same_disk("/arcane/usb/usb0/a", "/arcane/usb/usb0/x/b"));
        assert!(!same_disk("/arcane/usb/usb0/a", "/arcane/usb/usb1/a"));
        assert!(!same_disk("/arcane/usb/usb0/a", "/arcane/home/a"));
        assert!(!same_disk("/arcane/home/a", "/arcane/usb/usb0"));
        assert!(same_disk("/arcane/usbx/a", "/arcane/home"), "not a stick");
    }

    #[test]
    fn too_long_is_rejected() {
        let deep = "a/".repeat(MAX_DEPTH + 1);
        assert_eq!(resolve(&Path::root(), &deep).err(), Some(FsError::TooLong));
        let long = format!("/{}", "x".repeat(MAX_PATH));
        assert_eq!(resolve(&Path::root(), &long).err(), Some(FsError::TooLong));
    }
}

/// Where USB sticks' files appear: `/arcane/usb/usb0`, ...
pub const MEDIA: &str = "/arcane/usb";

/// Files that are not on jfs (USB sticks), as jinxed answers for them: each
/// says None for a path that is not theirs.
pub struct Mounted {
    pub info: fn(&str) -> Option<Result<jfs::Info, jfs::Error>>,
    pub list: fn(&str, &mut dyn FnMut(&str, bool)) -> Option<Result<(), jfs::Error>>,
    pub read: fn(&str, u32, &mut [u8]) -> Option<Result<usize, jfs::Error>>,
    /// Names to add to jfs folder `folder` (`usb` in `/arcane`).
    pub more: fn(&str, &mut dyn FnMut(&str)),
    /// A change, by full paths.
    pub change: fn(crate::fat::Change) -> Option<Result<(), jfs::Error>>,
}

static MOUNTED: core::sync::atomic::AtomicPtr<Mounted> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Set once by jinxed at boot.
pub fn set_mounted(m: &'static Mounted) {
    MOUNTED.store(m as *const Mounted as *mut Mounted, core::sync::atomic::Ordering::Release);
}

pub fn mounted() -> Option<&'static Mounted> {
    // SAFETY: only ever a `&'static Mounted`, or null.
    unsafe { MOUNTED.load(core::sync::atomic::Ordering::Acquire).as_ref() }
}

/// What a long command of jsh calls between two pieces of its work: lets
/// the desktop and the programs go on, and says whether to stop (Ctrl+C;
/// then until the end of the line).
pub struct Pause(pub fn() -> bool);

static PAUSE: core::sync::atomic::AtomicPtr<Pause> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Set once by jinxed at boot.
pub fn set_pause(p: &'static Pause) {
    PAUSE.store(p as *const Pause as *mut Pause, core::sync::atomic::Ordering::Release);
}

/// Calls the `Pause`, if there is one. Never in the middle of a change or a
/// list of `vol`: others may use the files meanwhile.
pub fn pause<D: jfs::Disk>(vol: &mut jfs::Volume<'_, D>) -> bool {
    // SAFETY: only ever a `&'static Pause`, or null.
    let Some(p) = (unsafe { PAUSE.load(core::sync::atomic::Ordering::Acquire).as_ref() }) else { return false };
    // Nothing read from `vol` before may be taken for what it holds after.
    core::hint::black_box(&mut *vol);
    let stop = (p.0)();
    core::hint::black_box(&mut *vol);
    stop
}

/// What jsh tells the Linux programs that have a file open or mapped.
pub struct Holders {
    /// The file at this path is being deleted: true if it only lost its
    /// name, as someone still holds it.
    pub park: fn(&Path) -> bool,
    /// The first path is now the second.
    pub renamed: fn(&Path, &Path),
    /// See `did`.
    pub did: fn(&str, Did),
    /// The file at this path has these bytes more at its end, or (None) was
    /// written anew.
    pub changed: fn(&str, Option<&[u8]>),
}

/// Does a program watch files or folders (`inotify`)?
static WATCHERS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn tell_changes(yes: bool) {
    WATCHERS.store(yes, core::sync::atomic::Ordering::Relaxed);
}

pub fn someone_watches() -> bool {
    WATCHERS.load(core::sync::atomic::Ordering::Relaxed)
}

/// `what` happened to `path`: its times change, and the programs that watch
/// it hear of it, and the arcane menu.
pub fn did(path: &str, what: Did) {
    let to = if let Did::Renamed { to, .. } = what { to } else { path };
    if [path, to].iter().any(|p| is_within(p, crate::launchers::FOLDER)) {
        crate::launchers::changed();
    }
    if let Some(h) = holders() {
        (h.did)(path, what);
    }
}

static HOLDERS: core::sync::atomic::AtomicPtr<Holders> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Set once by jinxed at boot.
pub fn set_holders(h: &'static Holders) {
    HOLDERS.store(h as *const Holders as *mut Holders, core::sync::atomic::Ordering::Release);
}

pub fn holders() -> Option<&'static Holders> {
    // SAFETY: only ever a `&'static Holders`, or null.
    unsafe { HOLDERS.load(core::sync::atomic::Ordering::Acquire).as_ref() }
}

/// The file or folder jsh is moving to another disk, and whether a program
/// changed something in it since.
#[cfg(not(test))]
static mut WATCHED: Option<(Path, bool)> = None;

/// Each test, a thread, has its own.
#[cfg(test)]
fn watched() -> &'static mut Option<(Path, bool)> {
    std::thread_local!(static W: *mut Option<(Path, bool)> = std::boxed::Box::into_raw(std::boxed::Box::new(None)));
    // SAFETY: this thread's, never freed.
    unsafe { &mut *W.with(|w| *w) }
}

#[cfg(not(test))]
fn watched() -> &'static mut Option<(Path, bool)> {
    // SAFETY: jinxed runs one thing at a time.
    unsafe { &mut *core::ptr::addr_of_mut!(WATCHED) }
}

pub fn watch(path: Option<Path>) {
    *watched() = path.map(|p| (p, false));
}

/// A program changes `path`.
pub fn touched(path: &str) {
    if let Some((p, hit)) = watched() {
        let (a, b) = (p.as_str(), path);
        *hit |= is_within(b, a) || is_within(a, b);
    }
}

/// Did a program change what is watched?
pub fn was_touched() -> bool {
    matches!(watched(), Some((_, true)))
}

/// Whether `path` is under `MEDIA` (or is it): never on jfs.
pub fn is_media(path: &str) -> bool {
    path.strip_prefix(MEDIA).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// Whether `path` holds a private file or is one, `/` included: never
/// copied, moved or deleted with all it holds.
pub fn has_private(path: &str) -> bool {
    PRIVATE.iter().any(|p| is_within(p, path))
}

/// arcane's own folders: `/`, `/arcane`, the folders in it, and the system's
/// programs, services and logs. Never deleted or moved with all they hold.
pub fn is_arcane_folder(path: &str) -> bool {
    path.split('/').filter(|n| !n.is_empty()).count() < 3 || [PROGRAMS_FOLDER, SERVICES_FOLDER, LOGS_FOLDER].contains(&path)
}

/// Whether `a` and `b` name the same thing: names on a stick are the same
/// whatever their case.
pub fn same_path(a: &str, b: &str) -> bool {
    if is_media(a) && is_media(b) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// Whether `inner` is inside folder `outer` (or is it), as `same_path`.
pub fn is_within(inner: &str, outer: &str) -> bool {
    if outer == "/" {
        return true;
    }
    let (i, o) = (inner.as_bytes(), outer.as_bytes());
    i.len() >= o.len() && same_path(core::str::from_utf8(&i[..o.len()]).unwrap_or(""), outer) && (i.len() == o.len() || i[o.len()] == b'/')
}

/// Whether `path` is `/arcane/usb` or where a stick is in it
/// (`/arcane/usb/usb0`): never changed, moved or deleted.
pub fn is_mount(path: &str) -> bool {
    path.strip_prefix(MEDIA).is_some_and(|r| r.is_empty() || (r.starts_with('/') && !r[1..].contains('/')))
}

/// Whether `a` and `b` are on the same disk: jfs, or one stick.
pub fn same_disk(a: &str, b: &str) -> bool {
    fn stick(p: &str) -> Option<&str> {
        p.strip_prefix(MEDIA).map(|r| r.trim_start_matches('/').split('/').next().unwrap_or(""))
    }
    match (is_media(a), is_media(b)) {
        (false, false) => true,
        (true, true) => stick(a) == stick(b),
        _ => false,
    }
}

/// Change `c` made on a stick, if its path is under `MEDIA`; None if it
/// is not. A rename between a stick and jfs is refused: neither side can
/// make it alone.
pub fn media_change(c: crate::fat::Change) -> Option<Result<(), jfs::Error>> {
    let from = is_media(c.path());
    let to = match c {
        crate::fat::Change::Rename(_, to) => is_media(to),
        _ => from,
    };
    if !from && !to {
        return None;
    }
    if from != to {
        return Some(Err(jfs::Error::Protected));
    }
    Some(mounted().and_then(|m| (m.change)(c)).unwrap_or(Err(jfs::Error::Protected)))
}
