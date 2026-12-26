//! The open files of a Linux program, by number.
//!
//! A copy made by `dup` of a memfd keeps its own position (Linux shares
//! it); files and folders share theirs (`opens`).

/// Files a program may have open (Wine's server keeps one for each DLL
/// mapped by each of its programs).
pub const MAX_FDS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fd {
    Free,
    /// jyu: the screen, and the keyboard for programs started with `run`.
    Tty,
    /// An end of terminal `id` (`lx::pty`): 0 is jyu's too, as the program
    /// in front of generation `gen` had it.
    Pty { id: u8, gen: u16, master: bool, nonblock: bool },
    Null,
    Zero,
    Random,
    /// /dev/full: zeros to read, and no room to write.
    Full,
    /// A file: `open` is its entry in the table of open files (`opens`).
    File { open: u16 },
    /// A folder, the same.
    Dir { open: u16 },
    /// One end of pipe `id` (its writing end if `write`); `gen` tells it
    /// from a later pipe that reuses the id.
    Pipe { id: u8, gen: u16, write: bool, nonblock: bool },
    /// Both ends of one at once: a named pipe opened to read and write.
    Fifo { id: u8, gen: u16, nonblock: bool },
    /// A Unix socket (`id` in jinxed's table of sockets).
    Sock { id: u8, gen: u16, nonblock: bool },
    /// An IPv4 socket, TCP or UDP (`id` in jinxed's table of them).
    Inet { id: u8, gen: u16, nonblock: bool },
    /// Memory with a file's face (`memfd_create`), read and written at
    /// `pos`; `ro` if opened again to be read only (`/proc/self/fd/N`).
    Mem { id: u8, gen: u16, pos: u64, ro: bool },
    /// A list of files to wait on (`epoll_create`).
    Epoll { id: u8, gen: u16 },
    /// A counter to wait on (`eventfd`).
    Event { id: u8, gen: u16, nonblock: bool },
    /// A clock that rings (`timerfd_create`).
    Timer { id: u8, gen: u16, nonblock: bool },
    /// Files and folders watched for changes (`inotify_init`).
    Notify { id: u8, gen: u16, nonblock: bool },
    /// A POSIX message queue (`mq_open`), and whether it may be read and
    /// written.
    Queue { id: u8, gen: u16, read: bool, write: bool, nonblock: bool },
    /// The signals of `mask` sent to whoever reads it (`signalfd`).
    Signals { mask: u64, nonblock: bool },
    /// A stream of sound, played or recorded (`/dev/snd/pcmC0D0p`).
    Pcm { id: u8, gen: u16, nonblock: bool },
    /// The sound card's controls (`/dev/snd/controlC0`), opened as the
    /// `open`th file of its kind (`fresh`): the volume the
    /// program was last told, if it wants to hear of it.
    Ctl { open: u32, seen: Option<u8>, nonblock: bool },
    /// The host's GPU (`/dev/dri/renderD128`).
    Drm { id: u8, gen: u16, nonblock: bool },
    /// The camera (`/dev/video0`), opened as the `open`th file of its kind.
    Camera { open: u32, nonblock: bool },
    /// The process with this id (`pidfd_open`), for as long as one likes:
    /// ids are never used again.
    Pid { id: u32, nonblock: bool },
    /// Gamepad `id`, whose first `seen` events were read; told in the time
    /// since boot if `mono`.
    Input { open: u32, id: u8, gen: u16, seen: u32, nonblock: bool, mono: bool },
}

/// A number for a new open file of what is not counted elsewhere.
pub fn fresh() -> u32 {
    static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    LAST.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

impl Fd {
    /// Are they the same open file (two programs', or two numbers')?
    pub fn same(&self, other: &Fd) -> bool {
        use Fd::*;
        match (self, other) {
            (Pipe { id, gen, write, .. }, Pipe { id: i, gen: g, write: w, .. }) => (id, gen, write) == (i, g, w),
            (Fifo { id, gen, .. }, Fifo { id: i, gen: g, .. })
            | (Sock { id, gen, .. }, Sock { id: i, gen: g, .. })
            | (Inet { id, gen, .. }, Inet { id: i, gen: g, .. })
            | (Mem { id, gen, .. }, Mem { id: i, gen: g, .. })
            | (Event { id, gen, .. }, Event { id: i, gen: g, .. })
            | (Timer { id, gen, .. }, Timer { id: i, gen: g, .. })
            | (Notify { id, gen, .. }, Notify { id: i, gen: g, .. })
            | (Queue { id, gen, .. }, Queue { id: i, gen: g, .. })
            | (Drm { id, gen, .. }, Drm { id: i, gen: g, .. })
            | (Pcm { id, gen, .. }, Pcm { id: i, gen: g, .. }) => (id, gen) == (i, g),
            (Pty { id, gen, master, .. }, Pty { id: i, gen: g, master: m, .. }) => (id, gen, master) == (i, g, m),
            // `F_SETFL` turns jyu's into one with a mark of its own.
            (Tty, Pty { id: 0, .. }) | (Pty { id: 0, .. }, Tty) => true,
            (Pid { id, .. }, Pid { id: i, .. }) => id == i,
            // One gamepad, the camera or the sound card, opened twice is two files.
            (Input { open, .. }, Input { open: o, .. }) | (Ctl { open, .. }, Ctl { open: o, .. }) | (Camera { open, .. }, Camera { open: o, .. }) => open == o,
            // One is told from another by nothing here.
            (Signals { .. }, Signals { .. }) => true,
            _ => self == other,
        }
    }

    /// May this file travel to another program over a socket? Unix sockets
    /// and epoll lists may not: a socket holding itself would never go
    /// away. IPv4 sockets carry no files, so they may.
    pub fn may_travel(&self) -> bool {
        // Sockets may (Firefox hands its processes their channels): the
        // collector follows what reachable sockets carry, so a cycle of
        // sockets nobody holds is still freed.
        !matches!(self, Fd::Free | Fd::Epoll { .. })
    }
}

impl Fd {
    /// Does it name an object of jinxed's that others may hold too, freed (or
    /// its other end told) when the last holder closes it? Then
    /// `lx::io::collect` must look.
    pub fn collected(&self) -> bool {
        matches!(
            self,
            Fd::Pty { .. } | Fd::Pipe { .. } | Fd::Fifo { .. } | Fd::Sock { .. } | Fd::Inet { .. } | Fd::Mem { .. } | Fd::Epoll { .. } | Fd::Event { .. } | Fd::Timer { .. } | Fd::Notify { .. } | Fd::Queue { .. } | Fd::Pcm { .. } | Fd::Drm { .. } | Fd::Camera { .. }
        )
    }
}

#[derive(Clone, Copy)]
struct Entry {
    fd: Fd,
    cloexec: bool,
}

#[derive(Clone, Copy)]
pub struct Fds {
    all: [Entry; MAX_FDS],
    /// One past the highest number ever open: looking through every
    /// program's files stops there.
    top: usize,
    /// New ones are numbered below this (RLIMIT_NOFILE).
    limit: usize,
}

impl Default for Fds {
    fn default() -> Self {
        Self::new()
    }
}

impl Fds {
    /// 0, 1 and 2 are jyu.
    pub const fn new() -> Fds {
        let mut all = [Entry { fd: Fd::Free, cloexec: false }; MAX_FDS];
        all[0].fd = Fd::Tty;
        all[1].fd = Fd::Tty;
        all[2].fd = Fd::Tty;
        Fds { all, top: 3, limit: MAX_FDS }
    }

    /// `new`, in place: 24 KiB are too much for the kernel stack.
    ///
    /// # Safety
    /// `at` is memory for an `Fds` nobody else uses.
    pub unsafe fn make(at: *mut Fds) {
        for i in 0..MAX_FDS {
            let fd = if i < 3 { Fd::Tty } else { Fd::Free };
            core::ptr::addr_of_mut!((*at).all[i]).write(Entry { fd, cloexec: false });
        }
        core::ptr::addr_of_mut!((*at).top).write(3);
        core::ptr::addr_of_mut!((*at).limit).write(MAX_FDS);
    }

    /// Those open past it stay.
    pub fn set_limit(&mut self, n: usize) {
        self.limit = n.min(MAX_FDS);
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    fn index(n: i64) -> Option<usize> {
        usize::try_from(n).ok().filter(|i| *i < MAX_FDS)
    }

    /// Takes the lowest free number at or above `from`.
    pub fn open_from(&mut self, fd: Fd, from: usize, cloexec: bool) -> Option<i64> {
        let i = (from..self.limit).find(|i| self.all[*i].fd == Fd::Free)?;
        self.all[i] = Entry { fd, cloexec };
        self.top = self.top.max(i + 1);
        Some(i as i64)
    }

    /// The open files, with their close-on-exec mark.
    pub fn all(&self) -> impl Iterator<Item = (Fd, bool)> + '_ {
        self.all[..self.top].iter().filter(|e| e.fd != Fd::Free).map(|e| (e.fd, e.cloexec))
    }

    /// Open file `n`, to look at.
    pub fn at(&self, n: usize) -> Option<Fd> {
        self.all.get(n).map(|e| e.fd).filter(|f| *f != Fd::Free)
    }

    /// Closes every file marked close-on-exec.
    pub fn close_on_exec(&mut self) {
        for e in self.all.iter_mut().filter(|e| e.cloexec) {
            *e = Entry { fd: Fd::Free, cloexec: false };
        }
    }

    pub fn open(&mut self, fd: Fd, cloexec: bool) -> Option<i64> {
        self.open_from(fd, 0, cloexec)
    }

    pub fn get(&mut self, n: i64) -> Option<&mut Fd> {
        let e = &mut self.all[Self::index(n)?];
        (e.fd != Fd::Free).then_some(&mut e.fd)
    }

    pub fn close(&mut self, n: i64) -> bool {
        match Self::index(n) {
            Some(i) if self.all[i].fd != Fd::Free => {
                self.all[i] = Entry { fd: Fd::Free, cloexec: false };
                true
            }
            _ => false,
        }
    }

    /// Copies `old` to `new` (closing what `new` held), or to the lowest
    /// free number.
    pub fn dup(&mut self, old: i64, new: Option<i64>, cloexec: bool) -> Option<i64> {
        let fd = *self.get(old)?;
        match new {
            Some(n) => {
                let i = Self::index(n)?;
                self.all[i] = Entry { fd, cloexec };
                self.top = self.top.max(i + 1);
                Some(n)
            }
            None => self.open(fd, cloexec),
        }
    }

    pub fn cloexec(&self, n: i64) -> Option<bool> {
        let e = &self.all[Self::index(n)?];
        (e.fd != Fd::Free).then_some(e.cloexec)
    }

    pub fn set_cloexec(&mut self, n: i64, on: bool) -> bool {
        match Self::index(n) {
            Some(i) if self.all[i].fd != Fd::Free => {
                self.all[i].cloexec = on;
                true
            }
            _ => false,
        }
    }
}
