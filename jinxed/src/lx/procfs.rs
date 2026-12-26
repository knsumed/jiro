//! What `/proc`, `/sys` and `/dev` tell, taken from jinxed as it is at each
//! read (`jinxed::linux::procfs` has the names and how the texts look).
//!
//! A program kept apart (`view`) sees itself and what it started: other
//! processes, their files and their sockets are not there for it.

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::fmt::Write;
use core::ptr::addr_of_mut;

use jinxed::fs::{self, Path};
use jinxed::linux::abi::*;
use jinxed::linux::attrs;
use jinxed::linux::elf::{MAX_LOADS, PROT_EXEC, PROT_WRITE};
use jinxed::linux::fds::{Fd, MAX_FDS};
use jinxed::linux::opens::{self as table, is_gone};
use jinxed::linux::procfs::{self, *};
use jinxed::linux::signal::SIG_IGN;
use jinxed::linux::view::{shown, View};
use jinxed::linux::vma::{Kind as Area, Vma};
use jinxed::linux::{page_down, PAGE};
use jinxed::memory::paging::{PageTables, BORROWED};
use jinxed::tasks::{self, State, JSH};

use super::{drm, files, jobs, memfd, misc, opens, shm, signal, snd, Lx};
use crate::{cpus, cputime};
use crate::process::{self, Identity};
use crate::{block, media, netdev, rng, sched};

type Row = &'static tasks::Task;

fn trimmed(b: &[u8; 16]) -> &[u8] {
    &b[..b.iter().position(|c| *c == 0).unwrap_or(16)]
}

fn at(lx: &Lx) -> u64 {
    lx as *const Lx as u64
}

fn linux(slot: usize) -> Option<&'static Lx> {
    Some(sched::linux_of(slot)).filter(|at| *at != 0).map(|at| &*signal::lx_at(at))
}

fn same(a: Option<&View>, b: Option<&View>) -> bool {
    a.map(|v| v as *const View) == b.map(|v| v as *const View)
}

/// Does a program with this view know of the task?
fn sees(view: Option<&View>, slot: usize, t: Row) -> bool {
    // One that ended has no view any more: it is its parent's to know.
    let of = if matches!(t.state, State::Ended(_)) { t.parent } else { slot };
    view.is_none() || linux(of).is_some_and(|l| same(l.view, view))
}

/// The process number of a task.
fn id(t: Row) -> u32 {
    if t.id == 0 { tasks::INIT } else { t.id }
}

fn task(view: Option<&View>, pid: u32) -> Option<(usize, Row)> {
    sched::tasks().find(|(slot, t)| id(t) == pid && sees(view, *slot, t))
}

/// The slot of the main thread of the process the task in `slot` is of.
fn main_of(slot: usize, t: Row) -> usize {
    if t.thread { t.parent } else { slot }
}

/// The view of the program that asks.
fn viewer() -> Option<&'static View> {
    super::current().and_then(|(_, lx)| lx.view)
}

/// A thing in the trees that is there.
struct Found<'a> {
    node: Node<'a>,
    /// The task whose folder it is in, and if that is all its process.
    task: Option<(usize, Row)>,
    whole: bool,
}

/// What is at `path`, for a program with this view.
fn found<'a>(view: Option<&View>, path: &'a str) -> Result<Found<'a>, i64> {
    let node = procfs::find(path).ok_or(-ENOENT)?;
    if procfs::is_gpu(path) && !gpu(view) {
        return Err(-ENOENT);
    }
    let mut f = Found { node, task: None, whole: false };
    if node.pid != 0 {
        let (slot, t) = task(view, node.pid).ok_or(-ENOENT)?;
        f.task = Some((slot, t));
        f.whole = !t.thread && node.tid == 0;
        if node.tid != 0 {
            let one = task(view, node.tid).filter(|(s, o)| main_of(*s, o) == main_of(slot, t));
            f.task = Some(one.ok_or(-ENOENT)?);
        }
        if matches!(node.what, What::Link(Link::Fd) | What::File(File::FdInfo)) {
            linux(slot).and_then(|l| l.fds.at(node.fd as usize)).ok_or(-ENOENT)?;
        }
    }
    let known = match path.strip_prefix("/sys/").map(|p| (p.starts_with("block/"), p.starts_with("class/net/"))) {
        Some((true, _)) => disk(view, node.name).is_some(),
        Some((_, true)) => node.name == "lo" || card(view) && node.name == CARD,
        _ if path.starts_with("/sys/devices/system/cpu/cpu") => cpus::online() >> node.fd & 1 != 0,
        _ => match node.what {
            What::Shm => shm::get(view, node.name).is_some(),
            What::Terminal => super::pty::exists(view, node.fd as u8),
            _ => true,
        },
    };
    if known { Ok(f) } else { Err(-ENOENT) }
}

/// Is the host's GPU there, for a program with this view?
fn gpu(view: Option<&View>) -> bool {
    view.is_none() && drm::there(None)
}

/// Is the network card there, for a program with this view?
fn card(view: Option<&View>) -> bool {
    view.is_none_or(|v| v.net) && netdev::present()
}

fn disk(view: Option<&View>, name: &str) -> Option<&'static block::Blk> {
    block::disks().find(|d| view.is_none() && d.name() == name)
}

fn may_write(f: File) -> bool {
    matches!(f, File::Comm | File::OomScoreAdj)
}

pub fn meta(path: &str) -> Result<Meta, i64> {
    let f = found(viewer(), path)?;
    if let What::Shm = f.node.what {
        let (id, gen) = shm::get(viewer(), f.node.name).ok_or(-ENOENT)?;
        return Ok(files::memory(id, gen));
    }
    let (kind, writable) = match f.node.what {
        What::Dir(..) => (Kind::Dir, path == "/dev/shm"),
        What::Link(_) => (Kind::Link, false),
        What::File(f) => (Kind::File, may_write(f)),
        _ => (Kind::File, false),
    };
    let mtime = f.task.map_or(0, |t| t.1.started / 1000) + misc::boot_unix();
    Ok(Meta { kind, size: 0, ino: attrs::ino(path) as u64, writable, rdev: place(path).0, mtime })
}

/// The open file that the link at `path` leads to.
pub fn fd(path: &str) -> Result<Fd, i64> {
    let f = found(viewer(), path)?;
    f.task.and_then(|t| linux(t.0)).and_then(|l| l.fds.at(f.node.fd as usize)).ok_or(-ENOENT)
}

/// Opens `path` (not a device, nor a link to an open file).
pub fn open(lx: &Lx, path: &Path, flags: u32) -> Result<Fd, i64> {
    let p = path.as_str();
    if let Some(name) = shm::name_in(p) {
        return shm::open(lx, name, flags);
    }
    let f = found(lx.view, p)?;
    if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
        return Err(-EEXIST);
    }
    let reads = flags & O_ACCMODE == O_RDONLY;
    match f.node.what {
        What::Dir(..) if !reads => Err(-EISDIR),
        What::Dir(..) => Ok(Fd::Dir { open: opens::new(path, flags)? }),
        What::Link(_) => Err(-ELOOP),
        _ if flags & O_DIRECTORY != 0 => Err(-ENOTDIR),
        What::File(f) if !reads && may_write(f) => Ok(Fd::File { open: opens::new(path, flags)? }),
        _ if !reads => Err(-EACCES),
        _ => Ok(Fd::File { open: opens::new(path, flags)? }),
    }
}

/// `unlink`, or `rmdir` if `folder`.
pub fn unlink(lx: &Lx, path: &str, folder: bool) -> Result<i64, i64> {
    match shm::name_in(path) {
        Some(name) if folder => Err(if shm::get(lx.view, name).is_some() { -ENOTDIR } else { -ENOENT }),
        Some(name) => shm::unlink(lx.view, name),
        None => found(lx.view, path).and(Err(-EACCES)),
    }
}

/// What is in the folder `path`, from `from` on: `add` gets each name, its
/// kind and its number (they grow), until it says there is no more room.
pub fn list(path: &str, from: u64, mut add: impl FnMut(&str, Kind, u64) -> bool) -> Result<(), i64> {
    /// The numbers of what comes and goes start here.
    const MORE: u64 = 1 << 16;
    let view = viewer();
    let f = found(view, path)?;
    let What::Dir(entries, more) = f.node.what else { return Err(-ENOTDIR) };
    let fixed = [(".", What::Dir(&[], More::Nothing)), ("..", What::Dir(&[], More::Nothing))];
    for (i, (name, what)) in fixed.iter().chain(entries).enumerate().skip(from as usize) {
        let kind = match what {
            What::Dir(..) => Kind::Dir,
            What::Link(_) => Kind::Link,
            What::Device | What::Terminal => Kind::Char,
            _ => Kind::File,
        };
        let camera = path != "/dev" || *name != "video0" || crate::camera::there() && view.is_none_or(|v| v.camera);
        if camera && (!procfs::is_gpu_in(path, name) || gpu(view)) && !add(name, kind, i as u64) {
            return Ok(());
        }
    }
    let from = from.saturating_sub(MORE);
    let mut numbered = |n: u32, kind| {
        let mut b = [0u8; 10];
        let mut w = Window::new(0, &mut b);
        let _ = write!(w, "{n}");
        let len = w.count();
        add(core::str::from_utf8(&b[..len]).unwrap_or(""), kind, MORE + n as u64)
    };
    match more {
        More::Nothing => {}
        More::Processes | More::Threads => {
            let of = f.task.map(|(slot, t)| main_of(slot, t));
            let here = |slot: usize, t: Row| match of {
                Some(main) => main_of(slot, t) == main,
                None => !t.thread && sees(view, slot, t),
            };
            let mut last = from;
            // By number: the table is not in that order.
            while let Some(n) = sched::tasks().filter(|(s, t)| here(*s, t)).map(|t| id(t.1)).filter(|n| *n as u64 >= last).min() {
                if !numbered(n, Kind::Dir) {
                    break;
                }
                last = n as u64 + 1;
            }
        }
        More::Fds | More::FdInfos => {
            let Some(l) = f.task.and_then(|t| linux(t.0)) else { return Ok(()) };
            let kind = if more == More::Fds { Kind::Link } else { Kind::File };
            for n in from as usize..MAX_FDS {
                if l.fds.at(n).is_some() && !numbered(n as u32, kind) {
                    break;
                }
            }
        }
        More::Nets => {
            let cards = ["lo", CARD];
            for (i, name) in cards.iter().enumerate().take(1 + card(view) as usize).skip(from as usize) {
                if !add(name, Kind::Dir, MORE + i as u64) {
                    break;
                }
            }
        }
        More::Disks => {
            for (i, d) in block::disks().enumerate().filter(|_| view.is_none()).skip(from as usize) {
                if !add(d.name(), Kind::Dir, MORE + i as u64) {
                    break;
                }
            }
        }
        More::Terminals => {
            for n in (from as u32..256).filter(|n| super::pty::exists(view, *n as u8)) {
                if !numbered(n, Kind::Char) {
                    break;
                }
            }
        }
        More::Cpus => {
            let mut b = [0u8; 8];
            for n in (from as u32..cpus::MAX_CPUS as u32).filter(|n| cpus::online() >> n & 1 != 0) {
                let mut w = Window::new(0, &mut b);
                let _ = write!(w, "cpu{n}");
                let len = w.count();
                if !add(core::str::from_utf8(&b[..len]).unwrap_or(""), Kind::Dir, MORE + n as u64) {
                    break;
                }
            }
        }
        More::Pads => {
            let shown = view.is_none_or(|v| v.pads());
            for n in (from as u8..10).filter(|n| shown && super::pad::there(*n)) {
                let name = [b'e', b'v', b'e', b'n', b't', b'0' + n];
                if !add(core::str::from_utf8(&name).unwrap_or(""), Kind::Char, MORE + n as u64) {
                    break;
                }
            }
        }
        More::Shm => {
            for (i, name) in shm::list(view).filter(|(i, _)| *i as u64 >= from) {
                if !add(name, Kind::File, MORE + i as u64) {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// What the link at `path` says, if it is one.
pub fn link(path: &str, buf: &mut [u8]) -> Option<usize> {
    let view = viewer();
    let f = found(view, path).ok()?;
    let What::Link(l) = f.node.what else { return None };
    let its = f.task.and_then(|t| linux(t.0));
    let mut w = Window::new(0, buf);
    match l {
        Link::Me => write!(w, "{}", super::current()?.1.leader).ok()?,
        Link::MeThread => write!(w, "{}/task/{}", super::current()?.1.leader, sched::current_id()).ok()?,
        Link::To(to) => w.raw(to.as_bytes()),
        // Where a program kept apart has its `/`, from outside; for one
        // that looks at itself, `/`.
        Link::Root => match its {
            Some(l) if !same(l.view, view) => file(&mut w, view, l.view?.arcane(&Path::root()).ok()?.as_str()),
            _ => w.raw(b"/"),
        },
        Link::Exe => file(&mut w, view, its?.exe.as_str()),
        Link::Cwd => file(&mut w, view, its.map_or(f.task.and_then(|t| sched::space_of(t.0))?.cwd, |l| l.cwd).as_str()),
        Link::Fd => open_file(&mut w, view, its?.fds.at(f.node.fd as usize)?),
    }
    Some(w.count())
}

/// The name of a file for who looks, and if it was deleted.
fn file(w: &mut Window, view: Option<&View>, path: &str) {
    w.raw(shown(view, path).as_str().as_bytes());
    if is_gone(path) {
        w.raw(b" (deleted)");
    }
}

/// What Linux calls an open file.
fn open_file(w: &mut Window, view: Option<&View>, f: Fd) {
    let ino = files::meta_fd(f).map_or(0, |m| m.ino);
    let _ = match f {
        // Which file a terminal is (`ttyname`).
        Fd::Tty | Fd::Pty { .. } => match (super::pty::number(&f), f) {
            (Some(n), _) => write!(w, "/dev/pts/{n}"),
            (None, Fd::Pty { master: true, .. }) => write!(w, "/dev/ptmx"),
            _ => write!(w, "/dev/console"),
        },
        Fd::Null => write!(w, "/dev/null"),
        Fd::Zero => write!(w, "/dev/zero"),
        Fd::Random => write!(w, "/dev/urandom"),
        Fd::Full => write!(w, "/dev/full"),
        Fd::Drm { .. } => write!(w, "/dev/dri/renderD128"),
        Fd::Camera { .. } => write!(w, "/dev/video0"),
        Fd::Pcm { id, .. } => write!(w, "/dev/snd/pcmC0D0{}", if snd::what(id) == Snd::Record { "c" } else { "p" }),
        Fd::Ctl { .. } => write!(w, "/dev/snd/controlC0"),
        Fd::Input { id, .. } => write!(w, "/dev/input/event{id}"),
        Fd::File { open } | Fd::Dir { open } => {
            file(w, view, opens::get(open).path.as_str());
            Ok(())
        }
        Fd::Pipe { id, gen, .. } | Fd::Fifo { id, gen, .. } => match super::fifo::path_of(id, gen) {
            Some(p) => {
                file(w, view, p.as_str());
                Ok(())
            }
            None => write!(w, "pipe:[{ino}]"),
        },
        Fd::Sock { .. } | Fd::Inet { .. } => write!(w, "socket:[{ino}]"),
        Fd::Mem { id, gen, .. } => match shm::name_of(id, gen) {
            Some(name) => write!(w, "/dev/shm/{name}"),
            None => write!(w, "/memfd: (deleted)"),
        },
        Fd::Epoll { .. } => write!(w, "anon_inode:[eventpoll]"),
        Fd::Event { .. } => write!(w, "anon_inode:[eventfd]"),
        Fd::Timer { .. } => write!(w, "anon_inode:[timerfd]"),
        Fd::Notify { .. } => write!(w, "anon_inode:inotify"),
        Fd::Queue { .. } => write!(w, "/dev/mqueue"),
        Fd::Pid { .. } => write!(w, "anon_inode:[pidfd]"),
        Fd::Signals { .. } => write!(w, "anon_inode:[signalfd]"),
        Fd::Free => Ok(()),
    };
}

/// Writes `data` in the file at `path` (`open` let it).
pub fn write(path: &str, data: &[u8]) -> Result<(), i64> {
    let f = found(viewer(), path).map_err(|_| -ESRCH)?;
    let (slot, t) = f.task.ok_or(-EINVAL)?;
    match f.node.what {
        // As Linux: a program names its own threads only.
        What::File(File::Comm) if super::current().is_none_or(|(_, lx)| linux(main_of(slot, t)).is_none_or(|l| at(l) != at(lx))) => return Err(-EINVAL),
        What::File(File::Comm) => jobs::rename(slot, data.strip_suffix(b"\n").unwrap_or(data)),
        What::File(File::OomScoreAdj) => {
            let to = score(data).ok_or(-EINVAL)?;
            let at = Some(sched::linux_of(slot)).filter(|at| *at != 0).ok_or(-EACCES)?;
            let l = signal::lx_at(at);
            // As Linux without rights: up, never down.
            if to < l.oom_score_adj {
                return Err(-EACCES);
            }
            l.oom_score_adj = to;
        }
        _ => return Err(-EINVAL),
    }
    Ok(())
}

/// Does this file take looking at much memory? Then it is read a page at a
/// time, as in Linux, and others may run before `read` comes back: `out`
/// must be jinxed's own.
pub fn is_long(path: &str) -> bool {
    matches!(procfs::find(path), Some(Node { what: What::File(File::Maps | File::Smaps | File::SmapsRollup), .. }))
}

/// The text of the file at `path` from byte `from` on, in `out`.
pub fn read(path: &str, from: u64, out: &mut [u8]) -> Result<usize, i64> {
    let view = viewer();
    // It was there when opened: the process ended since.
    let f = found(view, path).map_err(|_| -ESRCH)?;
    let mut w = Window::new(from, out);
    match f.node.what {
        What::Text(t) => w.raw(t.as_bytes()),
        What::Number(n) => {
            let _ = writeln!(w, "{n}");
        }
        What::File(file) => match f.task {
            Some((slot, t)) => of_task(&mut w, view, file, slot, t, &f),
            None => of_machine(&mut w, view, file, &f.node),
        },
        _ => return Err(-EINVAL),
    }
    Ok(w.count())
}

fn of_task(w: &mut Window, view: Option<&View>, what: File, slot: usize, t: Row, f: &Found) {
    let its = linux(slot);
    match what {
        File::Auxv => {
            if let Some(l) = its {
                memory_of(w, slot, l.aux);
            }
        }
        File::Cgroup => w.raw(b"0::/\n"),
        File::Cmdline => cmdline(w, slot, its),
        File::Comm => {
            w.raw(trimmed(&jobs::name(slot)));
            w.raw(b"\n");
        }
        File::Environ => {
            if let Some(l) = its {
                memory_of(w, slot, l.env);
            }
        }
        File::FdInfo => {
            let n = f.node.fd as usize;
            if let Some((l, fd)) = its.and_then(|l| Some((l, l.fds.at(n)?))) {
                let pos = match fd {
                    Fd::File { open } => opens::get(open).pos,
                    Fd::Mem { pos, .. } => pos,
                    _ => 0,
                };
                let cloexec = if l.fds.cloexec(n as i64) == Some(true) { O_CLOEXEC } else { 0 };
                let m = files::meta_fd(fd).map_or(0, |m| m.ino);
                let _ = writeln!(w, "pos:\t{pos}\nflags:\t0{:o}\nmnt_id:\t1\nino:\t{m}", files::open_flags(fd) | cloexec);
            }
        }
        File::Limits => limits(w, |which| {
            let [now, most] = jobs::at(main_of(slot, t)).limits[which as usize];
            (now, most)
        }),
        File::Maps | File::Smaps | File::SmapsRollup => maps(w, view, what, t.id),
        File::MountInfo => mounts(w, view, true),
        File::Mounts => mounts(w, view, false),
        File::NetArp | File::NetDev | File::NetRoute | File::NetTcp | File::NetTcp6 | File::NetUdp | File::NetUdp6 | File::NetUnix => network(w, view, what),
        File::OomScoreAdj => {
            let _ = writeln!(w, "{}", its.map_or(0, |l| l.oom_score_adj));
        }
        File::Stat | File::Status | File::Statm => {
            let name = jobs::name(slot);
            let t = told(view, slot, t, trimmed(&name), f.whole);
            match what {
                File::Stat => procfs::stat(w, &t),
                File::Status => status(w, &t),
                _ => statm(w, &t.mem),
            }
        }
        _ => {}
    }
}

/// What jinxed knows of a task: as a whole process, or a thread alone.
fn told<'a>(view: Option<&View>, slot: usize, t: Row, name: &'a [u8], whole: bool) -> procfs::Task<'a> {
    let its = linux(slot);
    let row = |slot: usize| sched::tasks().find(|t| t.0 == slot).map(|t| t.1);
    let main = main_of(slot, t);
    let leader = its.map_or(id(t), |l| l.leader);
    // The process that started its process; 0 if who looks cannot see it.
    let parent = row(main).filter(|_| main != JSH).and_then(|m| row(m.parent).map(|p| main_of(m.parent, p)));
    let parent = parent.and_then(|s| row(s).filter(|p| sees(view, s, p)).map(id)).unwrap_or(0);
    let mut threads = 0;
    sched::each_thread(its.map_or(0, at), |_| threads += 1);
    let (own, blocked) = if its.is_some() { signal::of(slot) } else { (0, 0) };
    let mut sets = [own, its.map_or(0, |l| l.pending.set()), blocked, 0, 0];
    for (i, a) in its.iter().flat_map(|l| l.actions.iter().enumerate()) {
        // Signal n is bit n - 1, and the actions start at signal 1.
        match a.handler {
            0 => {}
            SIG_IGN => sets[3] |= 1 << i,
            _ => sets[4] |= 1 << i,
        }
    }
    let group = if t.group == 0 { id(t) } else { t.group };
    procfs::Task {
        id: id(t),
        leader,
        parent,
        name,
        cpus: sched::allowed(slot),
        state: match t.state {
            State::Ended(_) => b'Z',
            _ if its.is_some_and(|l| l.stopped) => b'T',
            State::Ready => b'R',
            _ => b'S',
        },
        group: if its.is_some() { jobs::at(main).pgid } else { group },
        session: if its.is_some() { jobs::at(main).sid } else { group },
        tty: match its {
            Some(l) => super::pty::told(l),
            None => (t.id == 0 || !crate::hajime::is_service(t.group)).then(|| (procfs::TTY, sched::jsh_foreground_group(t.id).map_or(-1, |g| g as i64))),
        },
        threads: threads.max(1),
        started: t.started,
        cpu: if its.is_some() && whole {
            let (own, children) = (jobs::cpu(main), jobs::at(main).children);
            [own[0], own[1], children[0], children[1]]
        } else {
            let own = cputime::of(slot);
            [own[0], own[1], 0, 0]
        },
        mem: memory_told(slot, its),
        signals: sets,
        files: if its.is_some() { MAX_FDS as u32 } else { 0 },
        kept: {
            let (mode, filters) = super::seccomp::mode(slot);
            [super::ptrace::tracer(slot), jobs::at(slot).no_new_privs as u32, mode, filters as u32]
        },
        exit: if let State::Ended(o) = t.state { super::proc::status(o) } else { 0 },
    }
}

/// The bytes of memory the program in `slot` has.
pub fn resident(slot: usize) -> u64 {
    memory_told(slot, linux(slot)).resident
}

fn memory_told(slot: usize, its: Option<&Lx>) -> Memory {
    let mut m = Memory::default();
    let Some(s) = sched::space_of(slot) else { return m };
    let Some(l) = its else {
        // A .jx program: its pages are all its own, and all there.
        m.size = s.areas().iter().map(|(start, end)| end - start).sum();
        (m.resident, m.data) = (m.size, m.size);
        return m;
    };
    m.resident = l.pages * PAGE;
    for v in l.vmas.all() {
        let len = v.end - v.start;
        let mine = v.kind == Area::Image && v.end <= l.brk_start;
        m.size += len;
        match v.kind {
            Area::Stack => m.stack += len,
            _ if v.prot & PROT_EXEC != 0 && mine => {
                m.code += len;
                m.code_at = (if m.code_at.0 == 0 { v.start } else { m.code_at.0 }, v.end);
            }
            _ if v.prot & PROT_EXEC != 0 => m.libraries += len,
            Area::Shared { .. } => {}
            _ if v.prot & PROT_WRITE != 0 => {
                m.data += len;
                if mine {
                    m.data_at = (if m.data_at.0 == 0 { v.start } else { m.data_at.0 }, v.end);
                }
            }
            _ => {}
        }
    }
    (m.brk, m.stack_top, m.args, m.env) = (l.brk_start, s.start_rsp, l.args, l.env);
    m
}

/// The bytes of `[range.0, range.1)` in the memory of the task in `slot`:
/// those of its pages that are there.
fn memory_of(w: &mut Window, slot: usize, range: (u64, u64)) {
    let Some(s) = sched::space_of(slot) else { return };
    let t = PageTables::from_root(s.root);
    let mut from = range.0;
    while from < range.1 && !w.full() {
        let n = (page_down(from) + PAGE).min(range.1) - from;
        if !w.passes(n) {
            let Some(f) = t.translate(&mut Identity, from) else { return };
            // SAFETY: inside one of the program's pages, which stays while
            // jinxed works.
            w.raw(unsafe { core::slice::from_raw_parts(process::frame_ptr(page_down(f)).add((from % PAGE) as usize), n as usize) });
        }
        from += n;
    }
}

fn cmdline(w: &mut Window, slot: usize, its: Option<&Lx>) {
    match its {
        Some(l) => memory_of(w, slot, l.args),
        None if sched::space_of(slot).is_some() => {
            // A .jx program keeps its arguments its own way: its name.
            w.raw(trimmed(&jobs::name(slot)));
            w.raw(b"\0");
        }
        None => {}
    }
}

/// How many programs have each memfd in their memory.
fn holders() -> [u16; memfd::MAX] {
    let mut all = [0; memfd::MAX];
    for l in super::all() {
        let mut seen = [false; memfd::MAX];
        for (id, _) in l.vmas.all().iter().filter_map(|v| v.kind.memfd()) {
            if !core::mem::replace(&mut seen[id as usize], true) {
                all[id as usize] += 1;
            }
        }
    }
    all
}

/// The page tables and the areas of task `id`, if it is a live Linux one.
fn memory_at(id: u32) -> Option<(PageTables, &'static Lx)> {
    let slot = sched::slot_of(id)?;
    Some((PageTables::from_root(sched::space_of(slot)?.root), linux(slot)?))
}

/// The pages task `id` has from `at` to `to`. Others run meanwhile: the
/// task may end, or change its areas.
fn counted(id: u32, at: u64, to: u64, holders: &[u16; memfd::MAX]) -> Tally {
    let (mut all, mut next) = (Tally::default(), Some(at));
    while let (Some(at), Some((t, l))) = (next, memory_at(id)) {
        next = tally_some(&t, &mut Identity, l.vmas.all(), at, to, &mut all, |v, page| {
            // A memfd's page is no program's own: who maps it counts.
            let own = t.entry_flags(&mut Identity, page)[3] & BORROWED == 0;
            let held = if own { t.translate(&mut Identity, page).map_or(1, |f| process::frames().holders(f)) } else { v.kind.memfd().map_or(1, |m| holders[m.0 as usize] as u64) };
            (held, own)
        });
        if next.is_some() {
            sched::yield_now();
        }
    }
    all
}

fn maps(w: &mut Window, view: Option<&View>, what: File, id: u32) {
    let Some((_, l)) = memory_at(id) else { return };
    if what == File::SmapsRollup {
        let (Some(first), Some(last)) = (l.vmas.all().first(), l.vmas.all().last()) else { return };
        let (start, end) = (first.start, last.end);
        rollup(w, start, end);
        if !w.passes(TALLY_LEN) {
            tally(w, &counted(id, start, end, &holders()));
        }
        return;
    }
    let holders = if what == File::Smaps { holders() } else { [0; memfd::MAX] };
    let mut at = 0;
    // Looked for again each time: `counted` lets others run.
    while let Some((_, l)) = memory_at(id).filter(|_| !w.full()) {
        let areas = l.vmas.all();
        let Some(v) = areas.get(areas.partition_point(|v| v.start < at)).copied() else { return };
        at = v.end;
        area_of(w, view, l, &v);
        if what == File::Smaps {
            let _ = writeln!(w, "{:<16}{:>8} kB", "Size:", (v.end - v.start) / 1024);
            if !w.passes(TALLY_LEN) {
                tally(w, &counted(id, v.start, v.end, &holders));
            }
        }
    }
}

/// The line of `maps` for `v`.
fn area_of(w: &mut Window, view: Option<&View>, l: &Lx, v: &Vma) {
    let mut a = procfs::Area { start: v.start, end: v.end, prot: v.prot, shared: matches!(v.kind, Area::Shared { .. }), ..Default::default() };
    let mut from: Option<Path> = None;
    match v.kind {
        Area::Image => {
            // The load it is of: the last one that starts before it.
            let loads = l.loads.iter().enumerate().filter(|(_, l)| l.0 != 0 && l.0 <= v.start);
            if let Some((i, load)) = loads.max_by_key(|(_, l)| l.0) {
                from = Some(if i < MAX_LOADS { l.exe } else { l.loader });
                a.offset = load.1 + (v.start - load.0);
            }
        }
        Area::File { file, base } => {
            from = super::mapped::path(file);
            a.offset = v.start.wrapping_sub(base);
        }
        Area::Stack => a.name = "[stack]",
        Area::Brk => a.name = "[heap]",
        // A file mapped shared: its pages are a memfd's.
        Area::Shared { mem, gen, base, .. } if super::shared::path(mem, gen).is_some() => {
            from = super::shared::path(mem, gen);
            a.offset = v.start.wrapping_sub(base);
        }
        _ => {}
    }
    if let Some((id, gen)) = v.kind.memfd().filter(|_| from.is_none()) {
        let base = if let Area::Shared { base, .. } | Area::Private { base, .. } = v.kind { base } else { 0 };
        (a.dev, a.ino, a.offset) = (SHM_DEV, files::memory(id, gen).ino, v.start.wrapping_sub(base));
        let mut b = [0u8; 80];
        let mut n = Window::new(0, &mut b);
        a.gone = shm::name_of(id, gen).is_none();
        let _ = if let Some(name) = shm::name_of(id, gen) { write!(n, "/dev/shm/{name}") } else { write!(n, "/memfd:") };
        let n = n.count();
        a.name = core::str::from_utf8(&b[..n]).unwrap_or("");
        return area(w, &a);
    }
    if let Some(p) = from {
        let name = shown(view, p.as_str());
        (a.dev, a.ino, a.name, a.gone) = (1, attrs::ino(p.as_str()) as u64, name.as_str(), is_gone(p.as_str()));
        return area(w, &a);
    }
    area(w, &a);
}

fn mounts(w: &mut Window, view: Option<&View>, info: bool) {
    let mut n = 0;
    let mut one = |m: &Mount| {
        n += 1;
        mount(w, m, info.then_some(n));
    };
    fn jfs(at: &str, writable: bool) -> Mount<'_> {
        Mount { at, kind: "jfs", source: "jfs", dev: 1, writable }
    }
    one(&jfs("/", true));
    MADE_MOUNTS.iter().for_each(&mut one);
    match view {
        Some(v) => v.each_place(|at, writable| one(&jfs(at, writable))),
        None => media::mounted(|name, kind| {
            let mut b = [0u8; fs::MAX_PATH];
            let mut p = Window::new(0, &mut b);
            let _ = write!(p, "/arcane/usb/{name}");
            let len = p.count();
            one(&Mount { at: core::str::from_utf8(&b[..len]).unwrap_or(""), kind, source: name, dev: 1, writable: !matches!(kind, "ext4" | "ntfs3") });
        }),
    }
}

/// The sockets the program may know of: all, or those that what it sees
/// holds.
fn held(view: Option<&View>, one: fn(Fd) -> Option<u8>) -> [bool; 256] {
    let mut ids = [view.is_none(); 256];
    for l in super::all().filter(|l| view.is_some() && same(l.view, view)) {
        for id in l.fds.all().filter_map(|f| one(f.0)) {
            ids[id as usize] = true;
        }
    }
    ids
}

fn network(w: &mut Window, view: Option<&View>, what: File) {
    let card = card(view);
    match what {
        File::NetDev => {
            net_dev_head(w);
            // shortcut: what goes through lo is not counted, when a program
            // needs it: count in `inet`'s and `sock`'s rings.
            net_dev(w, "lo", &[0; 4]);
            if card {
                net_dev(w, CARD, &netdev::traffic());
            }
        }
        File::NetRoute => net_route(w, netdev::config().filter(|_| card).map(|c| (c.ip, c.mask, c.gateway))),
        File::NetArp => {
            net_arp_head(w);
            if let Some((stack, _)) = netdev::stack_now().filter(|_| card) {
                stack.neighbours().for_each(|(ip, mac)| net_arp(w, ip, &mac));
            }
        }
        File::NetTcp | File::NetTcp6 | File::NetUdp | File::NetUdp6 => {
            let (tcp, v6) = (matches!(what, File::NetTcp | File::NetTcp6), matches!(what, File::NetTcp6 | File::NetUdp6));
            net_inet_head(w, tcp, v6);
            let ids = held(view, |f| if let Fd::Inet { id, .. } = f { Some(id) } else { None });
            super::inet::each(|id, s| {
                if (s.tcp, s.v6) == (tcp, v6) && ids[id as usize] {
                    net_inet(w, id as usize, s);
                }
            });
        }
        _ => {
            net_unix_head(w);
            let ids = held(view, |f| if let Fd::Sock { id, .. } = f { Some(id) } else { None });
            super::sock::each(|id, listening, connected, ty, name| {
                if ids[id as usize] {
                    // A name on the disk is an arcane path.
                    let path = core::str::from_utf8(name).ok().filter(|n| n.starts_with('/')).map(|n| shown(view, n));
                    let name = path.as_ref().map_or(name, |p| p.as_str().as_bytes());
                    net_unix(w, listening, connected, ty, super::sock::ino(id), name);
                }
            });
        }
    }
}

fn of_machine(w: &mut Window, view: Option<&View>, what: File, node: &Node) {
    let name = node.name;
    let running = sched::running() as u32;
    match what {
        File::CpuInfo => cpu_told(w),
        File::LoadAvg => {
            let last = if view.is_some() { super::current().map_or(0, |c| c.1.leader) } else { sched::started() };
            cputime::load().show(w, running, sched::tasks().count() as u32, last);
        }
        File::MemInfo => {
            let f = process::frames();
            let (high_free, high) = f.high_counts();
            let programs: u64 = super::all().map(|l| l.pages).sum();
            memory(w, (f.total_count() + high) * PAGE, (f.free_count() + high_free) * PAGE, programs * PAGE, memfd::pages() * PAGE);
        }
        File::MachineStat => {
            let interrupts = sched::now_ms() * HZ / 1000;
            machine(w, &Machine { interrupts, switches: cputime::switches(), boot: misc::boot_unix(), started: sched::started(), running }, spent());
        }
        File::Uptime => uptime(w, sched::boot_ms(), spent().map(|(_, t)| t[2]).sum()),
        File::CpuNumber => {
            let _ = writeln!(w, "{}", node.fd);
        }
        File::CpuMask => procfs::cpu_mask(w, 1 << node.fd),
        File::CpuList => procfs::cpu_list(w, 1 << node.fd),
        File::AllCpusMask => procfs::cpu_mask(w, cpus::online()),
        File::AllCpusList => procfs::cpu_list(w, cpus::online()),
        File::BootId => {
            static mut ID: [u8; 16] = [0; 16];
            // SAFETY: jinxed runs one task at a time.
            let id = unsafe { &mut *addr_of_mut!(ID) };
            if *id == [0; 16] {
                rng::bytes(id);
            }
            uuid(w, id);
        }
        File::Uuid => {
            let mut id = [0; 16];
            rng::bytes(&mut id);
            uuid(w, &id);
        }
        File::FileNr => {
            let _ = writeln!(w, "{}\t0\t{}", opens::count(), table::MAX);
        }
        File::Model | File::Removable | File::Sectors => {
            let Some(d) = disk(view, name) else { return };
            let _ = match what {
                File::Model => writeln!(w, "{}", d.model()),
                File::Removable => writeln!(w, "{}", d.removable() as u8),
                _ => writeln!(w, "{}", d.sectors()),
            };
        }
        File::GpuPlace => {
            let (bus, slot, func) = crate::gpu::slot();
            let _ = writeln!(w, "DRIVER=virtio-pci\nPCI_CLASS=30000\nPCI_ID=1AF4:1050\nPCI_SUBSYS_ID=1AF4:1100\nPCI_SLOT_NAME=0000:{bus:02x}:{slot:02x}.{func}");
        }
        _ => interface(w, what, name == "lo"),
    }
}

/// A file of `/sys/class/net/NAME`.
fn interface(w: &mut Window, what: File, lo: bool) {
    const UP: u32 = 1;
    const BROADCAST: u32 = 2;
    const LOOPBACK: u32 = 8;
    const RUNNING: u32 = 0x40;
    const MULTICAST: u32 = 0x1000;
    let up = lo || netdev::config().is_some();
    let t = if lo { [0; 4] } else { netdev::traffic() };
    let _ = match what {
        File::Address => writeln!(w, "{}", Mac(&netdev::mac().filter(|_| !lo).unwrap_or([0; 6]))),
        File::Carrier => writeln!(w, "{}", up as u8),
        File::IfIndex => writeln!(w, "{}", if lo { 1 } else { 2 }),
        File::IfFlags => {
            let kind = if lo { LOOPBACK } else { BROADCAST | MULTICAST };
            writeln!(w, "{:#x}", kind | if up { UP | RUNNING } else { UP })
        }
        File::IfType => writeln!(w, "{}", if lo { 772 } else { 1 }),
        File::Mtu => writeln!(w, "{}", if lo { 65536 } else { 1500 }),
        File::OperState => writeln!(w, "{}", if lo { "unknown" } else if up { "up" } else { "down" }),
        File::RxBytes => writeln!(w, "{}", t[0]),
        File::RxPackets => writeln!(w, "{}", t[1]),
        File::TxBytes => writeln!(w, "{}", t[2]),
        File::TxPackets => writeln!(w, "{}", t[3]),
        _ => Ok(()),
    };
}

fn cpu_told(w: &mut Window) {
    let (zero, one) = (__cpuid(0), __cpuid(1));
    let more = |leaf: u32| if __cpuid(0x8000_0000).eax >= leaf { Some(__cpuid(leaf)) } else { None };
    let mut brand = [0u8; 48];
    let name = crate::arch::cpu_brand(&mut brand);
    let mut c = Cpu { name, level: zero.eax, signature: one.eax, khz: cputime::khz(), line: (one.ebx >> 8 & 0xff) * 8, bits: (36, 48), ..Cpu::default() };
    for (to, r) in c.vendor.chunks_mut(4).zip([zero.ebx, zero.edx, zero.ecx]) {
        to.copy_from_slice(&r.to_le_bytes());
    }
    if let Some(r) = more(0x8000_0008) {
        c.bits = (r.eax & 0xff, r.eax >> 8 & 0xff);
    }
    // The last cache: Intel lists them, AMD tells the second one's size.
    c.cache = more(0x8000_0006).map_or(0, |r| r.ecx >> 16);
    if zero.eax >= 4 {
        for r in (0..8).map(|i| __cpuid_count(4, i)).take_while(|r| r.eax & 0x1f != 0) {
            let size = ((r.ebx >> 22) as u64 + 1) * ((r.ebx >> 12 & 0x3ff) as u64 + 1) * ((r.ebx & 0xfff) as u64 + 1) * (r.ecx as u64 + 1);
            c.cache = (size / 1024) as u32;
        }
    }
    let (seven, more7) = if zero.eax >= 7 { let r = __cpuid_count(7, 0); (r.ebx, r.ecx) } else { (0, 0) };
    let (edx, ecx) = more(0x8000_0001).map_or((0, 0), |r| (r.edx, r.ecx));
    c.features = [one.edx, one.ecx, seven, edx, ecx, more7];
    c.saved = crate::arch::fpu::features();
    // shortcut: what CPUID says of the CPU that reads this, for all of them;
    // ask each if a PC with two kinds of cores is to show both.
    c.count = cpus::count() as u32;
    for n in (0..cpus::MAX_CPUS as u32).filter(|n| cpus::online() >> n & 1 != 0) {
        c.number = n;
        procfs::cpu(w, &c);
    }
}

/// The CPUs and the time each spent, for `procfs::machine`.
pub fn spent() -> impl Iterator<Item = (usize, [u64; 3])> + Clone {
    (0..cpus::MAX_CPUS).filter(|n| cpus::online() >> n & 1 != 0).map(|n| {
        let ([user, system], idle) = cputime::machine(n);
        (n, [user, system, idle])
    })
}
