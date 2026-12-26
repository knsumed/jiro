//! `/proc`, `/sys` and `/dev`: files jinxed makes up when a Linux program
//! reads them. Here are their names and how each one's text reads; what the
//! texts tell (tasks, memory, sockets...) comes from `lx::procfs`. A text
//! is written anew at each read, straight into the reader's memory: jinxed
//! keeps none of them.

use core::fmt::{self, Write};

use super::ipc;
use super::abi::{self, UID};
use crate::acpi::platform::MAX_CPUS;
use super::{fds::MAX_FDS, opens, vma::{Kind, Vma, MAX_AREAS}, PAGE, USER_LOW};
use crate::memory::paging::{PageTables, PhysMem};
use crate::net::Addr;
use crate::tasks::MAX_TASKS;
use crate::xstate;

#[cfg(test)]
mod tests;

/// Clock ticks a second in these files (`sysconf(_SC_CLK_TCK)`).
pub const HZ: u64 = 100;
/// `stat`'s device number for what is in each tree (arcane's files have 1).
pub const PROC_DEV: u64 = 2;
pub const SYS_DEV: u64 = 3;
pub const DEV_DEV: u64 = 4;
pub const SHM_DEV: u64 = 5;
/// jyu, in `stat`: /dev/console.
pub const TTY: u64 = 0x501;
/// jinxed's one network card, whatever its driver.
pub const CARD: &str = "eth0";

/// The part of a text a read asked for: what comes before it is counted,
/// not kept, and what comes after is dropped.
pub struct Window<'a> {
    skip: u64,
    out: &'a mut [u8],
    n: usize,
}

impl<'a> Window<'a> {
    /// The text from byte `from` on, in `out`.
    pub fn new(from: u64, out: &'a mut [u8]) -> Window<'a> {
        Window { skip: from, out, n: 0 }
    }

    pub fn raw(&mut self, b: &[u8]) {
        let k = self.skip.min(b.len() as u64) as usize;
        self.skip -= k as u64;
        let b = &b[k..];
        let n = b.len().min(self.out.len() - self.n);
        self.out[self.n..self.n + n].copy_from_slice(&b[..n]);
        self.n += n;
    }

    /// Nothing more fits: the rest of the text need not be made.
    pub fn full(&self) -> bool {
        self.n == self.out.len()
    }

    /// Does the part asked for start after the next `len` bytes? Then they
    /// are passed, and need not be made.
    pub fn passes(&mut self, len: u64) -> bool {
        let past = self.skip >= len;
        if past {
            self.skip -= len;
        }
        past
    }

    /// How many bytes were put in `out`.
    pub fn count(&self) -> usize {
        self.n
    }
}

impl Write for Window<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.raw(s.as_bytes());
        Ok(())
    }
}

/// A thing in one of the trees.
#[derive(Clone, Copy, Debug)]
pub enum What {
    /// A folder: what is always in it, and what comes and goes.
    Dir(&'static [Entry], More),
    /// A symbolic link.
    Link(Link),
    /// A text made at each read.
    File(File),
    /// A text that never changes, or a number (and the end of its line).
    Text(&'static str),
    Number(u64),
    /// A device (`abi::device` knows which).
    Device,
    /// `/dev/pts/N`.
    Terminal,
    /// Shared memory with a name (`shm_open`), in /dev/shm.
    Shm,
}

pub type Entry = (&'static str, What);

/// What comes and goes in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum More {
    Nothing,
    /// A folder for each process, named by its number.
    Processes,
    /// One for each thread of a process.
    Threads,
    /// A link, or a file, for each open file.
    Fds,
    FdInfos,
    /// The network interfaces, the disks.
    Nets,
    Disks,
    Shm,
    /// Gamepads: `event0` and up.
    Pads,
    /// The pseudo-terminals, by number.
    Terminals,
    /// The CPUs: `cpu0` and up.
    Cpus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// The process (and the thread) that looks.
    Me,
    MeThread,
    Exe,
    Cwd,
    Root,
    /// What an open file is.
    Fd,
    To(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File {
    Auxv,
    Cgroup,
    Cmdline,
    Comm,
    Environ,
    FdInfo,
    Limits,
    Maps,
    MountInfo,
    Mounts,
    OomScoreAdj,
    Smaps,
    SmapsRollup,
    Stat,
    Statm,
    Status,
    CpuInfo,
    LoadAvg,
    MemInfo,
    MachineStat,
    Uptime,
    BootId,
    Uuid,
    FileNr,
    NetArp,
    NetDev,
    NetRoute,
    NetTcp,
    NetTcp6,
    NetUdp,
    NetUdp6,
    NetUnix,
    Address,
    Carrier,
    IfIndex,
    Mtu,
    OperState,
    IfFlags,
    IfType,
    RxBytes,
    RxPackets,
    TxBytes,
    TxPackets,
    Model,
    Removable,
    Sectors,
    /// Where the host's GPU is on the PCI bus.
    GpuPlace,
    /// The number of a CPU; and it, or all of them, as a mask and as a list.
    CpuNumber,
    CpuMask,
    CpuList,
    AllCpusMask,
    AllCpusList,
}

const fn dir(entries: &'static [Entry]) -> What {
    What::Dir(entries, More::Nothing)
}

const ROOT: &[Entry] = &[
    ("proc", What::Dir(PROC, More::Processes)),
    ("sys", dir(SYS)),
    ("dev", dir(DEV)),
];

const PROC: &[Entry] = &[
    ("self", What::Link(Link::Me)),
    ("thread-self", What::Link(Link::MeThread)),
    ("cpuinfo", What::File(File::CpuInfo)),
    ("filesystems", What::Text("nodev\tproc\nnodev\tsysfs\nnodev\tdevtmpfs\nnodev\ttmpfs\n\tjfs\n\tvfat\n\texfat\n")),
    ("loadavg", What::File(File::LoadAvg)),
    ("meminfo", What::File(File::MemInfo)),
    ("mounts", What::Link(Link::To("self/mounts"))),
    ("net", What::Link(Link::To("self/net"))),
    ("stat", What::File(File::MachineStat)),
    ("sys", dir(SYSCTL)),
    ("uptime", What::File(File::Uptime)),
    ("version", What::Text(abi::VERSION_LINE)),
];

/// `task` last: a thread's folder has the rest.
const PROCESS: &[Entry] = &[
    ("auxv", What::File(File::Auxv)),
    ("cgroup", What::File(File::Cgroup)),
    ("cmdline", What::File(File::Cmdline)),
    ("comm", What::File(File::Comm)),
    ("cwd", What::Link(Link::Cwd)),
    ("environ", What::File(File::Environ)),
    ("exe", What::Link(Link::Exe)),
    ("fd", What::Dir(&[], More::Fds)),
    ("fdinfo", What::Dir(&[], More::FdInfos)),
    ("limits", What::File(File::Limits)),
    ("maps", What::File(File::Maps)),
    ("mountinfo", What::File(File::MountInfo)),
    ("mounts", What::File(File::Mounts)),
    ("net", dir(NET)),
    ("oom_score_adj", What::File(File::OomScoreAdj)),
    ("root", What::Link(Link::Root)),
    ("smaps", What::File(File::Smaps)),
    ("smaps_rollup", What::File(File::SmapsRollup)),
    ("stat", What::File(File::Stat)),
    ("statm", What::File(File::Statm)),
    ("status", What::File(File::Status)),
    ("task", What::Dir(&[], More::Threads)),
];
const THREAD: &[Entry] = PROCESS.split_at(PROCESS.len() - 1).0;

const NET: &[Entry] = &[
    ("arp", What::File(File::NetArp)),
    ("dev", What::File(File::NetDev)),
    ("raw", What::Text("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops\n")),
    ("route", What::File(File::NetRoute)),
    ("tcp", What::File(File::NetTcp)),
    ("tcp6", What::File(File::NetTcp6)),
    ("udp", What::File(File::NetUdp)),
    ("udp6", What::File(File::NetUdp6)),
    ("unix", What::File(File::NetUnix)),
];

const SYSCTL: &[Entry] = &[
    (
        "fs",
        dir(&[
            ("file-max", What::Number(opens::MAX as u64)),
            ("file-nr", What::File(File::FileNr)),
            (
                "inotify",
                dir(&[
                    ("max_queued_events", What::Number(super::notify::EVENTS as u64)),
                    ("max_user_instances", What::Number(super::notify::LISTS as u64)),
                    ("max_user_watches", What::Number(super::notify::WATCHES as u64)),
                ]),
            ),
            (
                "mqueue",
                dir(&[
                    ("msg_default", What::Number(ipc::MQ_LETTERS)),
                    ("msg_max", What::Number(ipc::MQ_LETTERS)),
                    ("msgsize_default", What::Number(ipc::MQ_SIZE)),
                    ("msgsize_max", What::Number(ipc::MQ_SIZE)),
                    ("queues_max", What::Number(ipc::MAX as u64)),
                ]),
            ),
            ("nr_open", What::Number(MAX_FDS as u64)),
            ("pipe-max-size", What::Number(super::PIPE_MAX)),
        ]),
    ),
    (
        "kernel",
        dir(&[
            ("cap_last_cap", What::Number(40)),
            ("core_pattern", What::Text("core\n")),
            ("domainname", What::Text("(none)\n")),
            ("hostname", What::Text("arcane\n")),
            ("msgmax", What::Number(ipc::LETTER_MAX)),
            ("msgmnb", What::Number(ipc::QUEUE_BYTES)),
            ("msgmni", What::Number(ipc::MAX as u64)),
            ("osrelease", What::Text(abi::RELEASE_LINE)),
            ("ostype", What::Text("Linux\n")),
            ("overflowgid", What::Number(65534)),
            ("overflowuid", What::Number(65534)),
            // Numbers are never used again: they may pass it one day.
            ("pid_max", What::Number(4 << 20)),
            (
                "random",
                dir(&[
                    ("boot_id", What::File(File::BootId)),
                    ("entropy_avail", What::Number(256)),
                    ("poolsize", What::Number(256)),
                    ("uuid", What::File(File::Uuid)),
                ]),
            ),
            ("sem", What::Text("512\t16384\t100\t32\n")),
            ("shmall", What::Number(ipc::SHM_BYTES / PAGE * ipc::MAX as u64)),
            ("shmmax", What::Number(ipc::SHM_BYTES)),
            ("shmmni", What::Number(ipc::MAX as u64)),
            ("tainted", What::Number(0)),
            ("threads-max", What::Number(MAX_TASKS as u64)),
            ("version", What::Text(abi::VERSION_NAME_LINE)),
        ]),
    ),
    (
        "vm",
        dir(&[
            ("max_map_count", What::Number(MAX_AREAS as u64)),
            ("mmap_min_addr", What::Number(USER_LOW)),
            // Memory is taken when touched, whatever was asked for.
            ("overcommit_memory", What::Number(1)),
        ]),
    ),
];

const SYS: &[Entry] = &[
    ("block", What::Dir(&[], More::Disks)),
    // No battery driver: a PC on mains power, as far as jinxed knows.
    ("class", dir(&[("drm", dir(&[("renderD128", What::Link(Link::To(GPU)))])), ("net", What::Dir(&[], More::Nets)), ("power_supply", dir(&[]))])),
    ("dev", dir(&[("char", dir(&[("226:128", dir(GPU_NODE))]))])),
    ("devices", dir(&[("system", dir(&[("cpu", What::Dir(CPUS, More::Cpus))]))])),
    ("kernel", dir(&[("mm", dir(&[("transparent_hugepage", dir(&[("enabled", What::Text("always madvise [never]\n"))]))]))])),
];

/// The host's GPU (`drm`), as libdrm looks for it: a PCI device with a node
/// to draw with, none to show with.
const GPU: &str = "/sys/dev/char/226:128";
const GPU_NODE: &[Entry] = &[
    (
        "device",
        dir(&[
            ("device", What::Text("0x1050\n")),
            ("drm", dir(&[("renderD128", What::Link(Link::To(GPU)))])),
            ("revision", What::Text("0x01\n")),
            ("subsystem", What::Link(Link::To("/sys/bus/pci"))),
            ("subsystem_device", What::Text("0x1100\n")),
            ("subsystem_vendor", What::Text("0x1af4\n")),
            ("uevent", What::File(File::GpuPlace)),
            ("vendor", What::Text("0x1af4\n")),
        ]),
    ),
    ("uevent", What::Text("MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\nDEVTYPE=drm_minor\n")),
];

/// Is `path` one of the places the host's GPU is at (or in one)? They are
/// there only when it is.
pub fn is_gpu(path: &str) -> bool {
    ["/dev/dri", "/sys/class/drm", GPU].iter().any(|g| path.strip_prefix(g).is_some_and(|r| r.is_empty() || r.starts_with('/')))
}

/// The same of the entry `name` of folder `path`.
pub fn is_gpu_in(path: &str, name: &str) -> bool {
    ["/dev/dri", "/sys/class/drm", GPU].iter().any(|g| g.strip_prefix(path).and_then(|r| r.strip_prefix('/')) == Some(name))
}

const CPUS: &[Entry] = &[
    ("kernel_max", What::Number(MAX_CPUS as u64 - 1)),
    ("offline", What::Text("\n")),
    ("online", What::File(File::AllCpusList)),
    ("possible", What::File(File::AllCpusList)),
    ("present", What::File(File::AllCpusList)),
];

const CPU: &[Entry] = &[(
    "topology",
    dir(&[
        ("core_cpus", What::File(File::CpuMask)),
        ("core_cpus_list", What::File(File::CpuList)),
        ("core_id", What::File(File::CpuNumber)),
        ("core_siblings", What::File(File::AllCpusMask)),
        ("core_siblings_list", What::File(File::AllCpusList)),
        ("die_id", What::Text("0\n")),
        ("package_cpus", What::File(File::AllCpusMask)),
        ("package_cpus_list", What::File(File::AllCpusList)),
        ("physical_package_id", What::Text("0\n")),
        ("thread_siblings", What::File(File::CpuMask)),
        ("thread_siblings_list", What::File(File::CpuList)),
    ]),
)];

const INTERFACE: &[Entry] = &[
    ("address", What::File(File::Address)),
    ("carrier", What::File(File::Carrier)),
    ("flags", What::File(File::IfFlags)),
    ("ifindex", What::File(File::IfIndex)),
    ("mtu", What::File(File::Mtu)),
    ("operstate", What::File(File::OperState)),
    (
        "statistics",
        dir(&[
            ("rx_bytes", What::File(File::RxBytes)),
            ("rx_packets", What::File(File::RxPackets)),
            ("tx_bytes", What::File(File::TxBytes)),
            ("tx_packets", What::File(File::TxPackets)),
        ]),
    ),
    ("type", What::File(File::IfType)),
];

const DISK: &[Entry] = &[
    ("device", dir(&[("model", What::File(File::Model))])),
    ("queue", dir(&[("logical_block_size", What::Text("512\n"))])),
    ("removable", What::File(File::Removable)),
    ("ro", What::Text("0\n")),
    ("size", What::File(File::Sectors)),
];

const DEV: &[Entry] = &[
    ("console", What::Device),
    ("dri", dir(&[("renderD128", What::Device)])),
    ("fd", What::Link(Link::To("/proc/self/fd"))),
    ("full", What::Device),
    ("input", What::Dir(&[], More::Pads)),
    ("null", What::Device),
    ("ptmx", What::Device),
    ("pts", What::Dir(&[("ptmx", What::Device)], More::Terminals)),
    ("random", What::Device),
    ("shm", What::Dir(&[], More::Shm)),
    ("snd", dir(&[("controlC0", What::Device), ("pcmC0D0c", What::Device), ("pcmC0D0p", What::Device)])),
    ("stderr", What::Link(Link::To("/proc/self/fd/2"))),
    ("stdin", What::Link(Link::To("/proc/self/fd/0"))),
    ("stdout", What::Link(Link::To("/proc/self/fd/1"))),
    ("tty", What::Device),
    ("urandom", What::Device),
    ("video0", What::Device),
    ("zero", What::Device),
];

/// Is `path` (a Linux path, resolved) in a tree of jinxed's?
pub fn is_made(path: &str) -> bool {
    ["/proc", "/sys", "/dev"].iter().any(|t| path.strip_prefix(t).is_some_and(|r| r.is_empty() || r.starts_with('/')))
}

/// What a path of the trees names, if anything can have that name: whether
/// that process, file or disk is there, jinxed looks.
#[derive(Clone, Copy, Debug)]
pub struct Node<'a> {
    pub what: What,
    /// The process whose folder it is in (0: none), and the thread, if by
    /// `task`.
    pub pid: u32,
    pub tid: u32,
    /// The open file, or the CPU.
    pub fd: u32,
    /// The interface, the disk or the shared memory.
    pub name: &'a str,
}

/// A number as these trees write it.
fn number(s: &str) -> Option<u32> {
    let plain = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    if plain { s.parse().ok() } else { None }
}

/// What `path` (resolved) names in the trees.
pub fn find(path: &str) -> Option<Node<'_>> {
    let mut node = Node { what: dir(ROOT), pid: 0, tid: 0, fd: 0, name: "" };
    for part in path.split('/').filter(|p| !p.is_empty()) {
        let What::Dir(entries, more) = node.what else { return None };
        node.what = match entries.iter().find(|e| e.0 == part) {
            Some(e) => e.1,
            None => match more {
                More::Nothing => return None,
                More::Processes => {
                    node.pid = number(part).filter(|n| *n > 0)?;
                    dir(PROCESS)
                }
                More::Threads => {
                    node.tid = number(part).filter(|n| *n > 0)?;
                    dir(THREAD)
                }
                More::Fds | More::FdInfos => {
                    node.fd = number(part).filter(|n| (*n as usize) < MAX_FDS)?;
                    if more == More::Fds { What::Link(Link::Fd) } else { What::File(File::FdInfo) }
                }
                More::Terminals => {
                    node.fd = number(part).filter(|n| *n < 256)?;
                    What::Terminal
                }
                More::Cpus => {
                    node.fd = part.strip_prefix("cpu").and_then(number).filter(|n| (*n as usize) < MAX_CPUS)?;
                    dir(CPU)
                }
                More::Pads => {
                    node.fd = part.strip_prefix("event").and_then(number).filter(|n| *n < 10)?;
                    What::Device
                }
                More::Nets | More::Disks | More::Shm => {
                    node.name = part;
                    match more {
                        More::Nets => dir(INTERFACE),
                        More::Disks => dir(DISK),
                        _ => What::Shm,
                    }
                }
            },
        };
    }
    Some(node)
}

/// Is `path` a link to an open file? Opened, it is that file, which may
/// have no path (a pipe, a memfd).
pub fn is_fd(path: &str) -> bool {
    path.starts_with("/proc/") && matches!(find(path), Some(Node { what: What::Link(Link::Fd), .. }))
}

/// The device number and file system type (`statfs`) of what is at `path`.
pub fn place(path: &str) -> (u64, u64) {
    const PROC_MAGIC: u64 = 0x9fa0;
    const SYS_MAGIC: u64 = 0x6265_6572;
    const TMPFS_MAGIC: u64 = 0x0102_1994;
    match path.as_bytes().get(1..4) {
        Some(b"pro") => (PROC_DEV, PROC_MAGIC),
        Some(b"sys") => (SYS_DEV, SYS_MAGIC),
        _ if path.starts_with("/dev/shm") => (SHM_DEV, TMPFS_MAGIC),
        _ => (DEV_DEV, TMPFS_MAGIC),
    }
}

fn ticks(ns: u64) -> u64 {
    ns / (1_000_000_000 / HZ)
}

/// What the files of a process, or of one of its threads, say.
#[derive(Clone, Copy, Debug, Default)]
pub struct Task<'a> {
    pub id: u32,
    /// Its process.
    pub leader: u32,
    pub parent: u32,
    pub name: &'a [u8],
    /// The CPUs it may run on.
    pub cpus: u64,
    /// `R`, `S`, `T` or `Z`.
    pub state: u8,
    pub group: u32,
    pub session: u32,
    /// Its terminal's device number and the group in front there; None: it
    /// has no terminal.
    pub tty: Option<(u64, i64)>,
    pub threads: u32,
    /// When it started, in ms after jinxed did.
    pub started: u64,
    /// CPU time in ns: its own code, jinxed for it, and the same for the
    /// children that ended.
    pub cpu: [u64; 4],
    pub mem: Memory,
    /// Signal sets: waiting for the thread, for the program, blocked,
    /// ignored, caught.
    pub signals: [u64; 5],
    /// Who traces it, whether it may never have more rights, its seccomp
    /// mode and filters.
    pub kept: [u32; 4],
    /// Room in its table of open files, and how it ended (`wait4`).
    pub files: u32,
    pub exit: u32,
}

/// A process's memory: bytes of its areas, and where some are.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    pub size: u64,
    /// In memory now.
    pub resident: u64,
    pub data: u64,
    pub stack: u64,
    pub code: u64,
    pub libraries: u64,
    pub code_at: (u64, u64),
    pub data_at: (u64, u64),
    pub brk: u64,
    pub stack_top: u64,
    pub args: (u64, u64),
    pub env: (u64, u64),
}

pub fn stat(w: &mut Window, t: &Task) {
    let _ = write!(w, "{} (", t.id);
    w.raw(t.name);
    let (tty, front) = t.tty.unwrap_or((0, -1));
    let _ = write!(w, ") {} {} {} {} {tty} {front} 0 0 0 0 0 ", t.state as char, t.parent, t.group, t.session);
    for ns in t.cpu {
        let _ = write!(w, "{} ", ticks(ns));
    }
    let m = &t.mem;
    let _ = write!(w, "20 0 {} 0 {} {} {} {} ", t.threads, t.started * HZ / 1000, m.size, m.resident / PAGE, u64::MAX);
    let _ = write!(w, "{} {} {} 0 0 ", m.code_at.0, m.code_at.1, m.stack_top);
    // The old signal fields hold 31 of them; `status` has all.
    let [mine, all, blocked, ignored, caught] = t.signals.map(|s| s & 0x7fff_ffff);
    let _ = write!(w, "{} {} {} {} 0 0 0 17 0 0 0 0 0 0 ", mine | all, blocked, ignored, caught);
    let _ = writeln!(w, "{} {} {} {} {} {} {} {}", m.data_at.0, m.data_at.1, m.brk, m.args.0, m.args.1, m.env.0, m.env.1, t.exit);
}

pub fn status(w: &mut Window, t: &Task) {
    w.raw(b"Name:\t");
    for b in t.name {
        match b {
            b'\n' => w.raw(b"\\n"),
            b'\\' => w.raw(b"\\\\"),
            b => w.raw(&[*b]),
        }
    }
    let state = match t.state {
        b'R' => "R (running)",
        b'T' => "T (stopped)",
        b'Z' => "Z (zombie)",
        _ => "S (sleeping)",
    };
    let _ = write!(w, "\nUmask:\t0022\nState:\t{state}\nTgid:\t{}\nNgid:\t0\nPid:\t{}\nPPid:\t{}\nTracerPid:\t{}\n", t.leader, t.id, t.parent, t.kept[0]);
    let _ = write!(w, "Uid:\t{UID}\t{UID}\t{UID}\t{UID}\nGid:\t{UID}\t{UID}\t{UID}\t{UID}\nFDSize:\t{}\nGroups:\t\n", t.files);
    let m = &t.mem;
    // As Linux: what has no memory (a zombie, jsh) has no such lines.
    if m.size > 0 {
        for (name, bytes) in [("Size", m.size), ("RSS", m.resident), ("Data", m.data), ("Stk", m.stack), ("Exe", m.code), ("Lib", m.libraries), ("Swap", 0)] {
            let _ = writeln!(w, "Vm{name}:\t{:>8} kB", bytes / 1024);
        }
    }
    let _ = writeln!(w, "Threads:\t{}", t.threads);
    for (name, set) in ["SigPnd", "ShdPnd", "SigBlk", "SigIgn", "SigCgt"].iter().zip(t.signals) {
        let _ = writeln!(w, "{name}:\t{set:016x}");
    }
    for name in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
        let _ = writeln!(w, "{name}:\t{:016x}", 0);
    }
    let _ = write!(w, "NoNewPrivs:\t{}\nSeccomp:\t{}\nSeccomp_filters:\t{}\n", t.kept[1], t.kept[2], t.kept[3]);
    w.raw(b"Cpus_allowed:\t");
    cpu_mask(w, t.cpus);
    w.raw(b"Cpus_allowed_list:\t");
    cpu_list(w, t.cpus);
    w.raw(b"Mems_allowed:\t1\nMems_allowed_list:\t0\n");
}

/// CPUs (a bit each) in hex, in words of 32 bits as Linux has them.
pub fn cpu_mask(w: &mut Window, cpus: u64) {
    let _ = match cpus >> 32 {
        0 => writeln!(w, "{cpus:x}"),
        high => writeln!(w, "{high:x},{:08x}", cpus as u32),
    };
}

/// CPUs as a list: `0-3,6`.
pub fn cpu_list(w: &mut Window, cpus: u64) {
    let (mut left, mut comma) = (cpus, "");
    while left != 0 {
        let from = left.trailing_zeros();
        let n = (left >> from).trailing_ones();
        let _ = write!(w, "{comma}{from}");
        if n > 1 {
            let _ = write!(w, "-{}", from + n - 1);
        }
        comma = ",";
        // All 64 of them: no shift by 64.
        left = left.checked_shr(from + n).map_or(0, |v| v << (from + n));
    }
    w.raw(b"\n");
}

/// In pages. What is shared of the resident ones is not told apart.
pub fn statm(w: &mut Window, m: &Memory) {
    let _ = writeln!(w, "{} {} 0 {} 0 {} 0", m.size / PAGE, m.resident / PAGE, m.code / PAGE, (m.data + m.stack) / PAGE);
}

/// One area of a program's memory.
#[derive(Clone, Copy, Debug, Default)]
pub struct Area<'a> {
    pub start: u64,
    pub end: u64,
    pub prot: u8,
    pub shared: bool,
    pub offset: u64,
    /// The file's device and number (0: no file).
    pub dev: u64,
    pub ino: u64,
    pub name: &'a str,
    /// The file was deleted.
    pub gone: bool,
}

/// Where the name starts in a line of `maps`.
const NAME_AT: usize = 73;

pub fn area(w: &mut Window, a: &Area) {
    use super::elf::{PROT_EXEC, PROT_READ, PROT_WRITE};
    let mut line = [b' '; 2 * NAME_AT];
    let mut l = Window::new(0, &mut line);
    let right = |p: u8, c: char| if a.prot & p != 0 { c } else { '-' };
    let _ = write!(
        l,
        "{:08x}-{:08x} {}{}{}{} {:08x} {:02x}:{:02x} {} ",
        a.start, a.end, right(PROT_READ, 'r'), right(PROT_WRITE, 'w'), right(PROT_EXEC, 'x'), if a.shared { 's' } else { 'p' },
        a.offset, a.dev >> 8, a.dev & 0xff, a.ino
    );
    let n = l.count();
    if a.name.is_empty() {
        w.raw(&line[..n]);
    } else {
        w.raw(&line[..n.max(NAME_AT)]);
        escaped(w, a.name, "\n");
        if a.gone {
            w.raw(b" (deleted)");
        }
    }
    w.raw(b"\n");
}

/// `s`, with the bytes in `these` written as `\040`: the files that part
/// names with spaces or lines.
fn escaped(w: &mut Window, s: &str, these: &str) {
    for b in s.as_bytes() {
        if these.as_bytes().contains(b) {
            let _ = write!(w, "\\{b:03o}");
        } else {
            w.raw(&[*b]);
        }
    }
}

/// What the pages of an area hold, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub resident: u64,
    /// Each page divided among the programs that hold it.
    pub share: u64,
    /// Held by several programs, or by one. jinxed does not look at which
    /// were written since: they all count as such ("dirty").
    pub shared: u64,
    pub private: u64,
    pub anon: u64,
}

impl Tally {
    /// One more page, that `holders` programs have.
    pub fn page(&mut self, holders: u64, anon: bool) {
        self.resident += PAGE;
        self.share += PAGE / holders.max(1);
        *if holders > 1 { &mut self.shared } else { &mut self.private } += PAGE;
        if anon {
            self.anon += PAGE;
        }
    }

    pub fn add(&mut self, o: &Tally) {
        self.resident += o.resident;
        self.share += o.share;
        self.shared += o.shared;
        self.private += o.private;
        self.anon += o.anon;
    }
}

/// How many areas or page tables (2 MiB each) `tally_some` looks at.
pub const STEP: u32 = 64;

/// Adds to `all` the pages there from `at` to `to` in `areas` (in order),
/// but only `STEP` page tables at a time, so that others get their turn
/// whatever a program maps: where to go on, None when all are counted.
/// `held` tells how many programs hold a page, and if it is the program's own.
pub fn tally_some(
    t: &PageTables, mem: &mut impl PhysMem, areas: &[Vma], mut at: u64, to: u64, all: &mut Tally, held: impl Fn(&Vma, u64) -> (u64, bool),
) -> Option<u64> {
    let mut left = STEP;
    for v in &areas[areas.partition_point(|v| v.end <= at)..] {
        at = at.max(v.start);
        let end = v.end.min(to);
        while at < end {
            if left == 0 {
                return Some(at);
            }
            left -= 1;
            let Some(first) = t.next_mapped(mem, at, end) else { break };
            let table_end = (first | (PAGE * 512 - 1)).saturating_add(1).min(end);
            at = first;
            while let Some(page) = t.next_mapped(mem, at, table_end) {
                let (holders, own) = held(v, page);
                all.page(holders, own && !matches!(v.kind, Kind::File { .. } | Kind::Image));
                at = page + PAGE;
            }
            at = table_end;
        }
        if v.end >= to {
            break;
        }
    }
    None
}

/// How long `tally` writes (with no number past 99 GB): `smaps` passes the
/// areas before the part asked for without looking at their pages.
pub const TALLY_LEN: u64 = TALLY.len() as u64 * 28;
const TALLY: [&str; 9] = ["Rss", "Pss", "Shared_Clean", "Shared_Dirty", "Private_Clean", "Private_Dirty", "Anonymous", "Swap", "SwapPss"];

pub fn tally(w: &mut Window, t: &Tally) {
    for (name, bytes) in TALLY.iter().zip([t.resident, t.share, 0, t.shared, 0, t.private, t.anon, 0, 0]) {
        let _ = writeln!(w, "{name}:{:>1$} kB", bytes / 1024, 23 - name.len());
    }
}

/// The line of `smaps_rollup` before its `tally`.
pub fn rollup(w: &mut Window, start: u64, end: u64) {
    area(w, &Area { start, end, name: "[rollup]", ..Area::default() });
}

pub fn limits(w: &mut Window, get: impl Fn(u64) -> (u64, u64)) {
    const LIMITS: [(&str, &str); 16] = [
        ("Max cpu time", "seconds"),
        ("Max file size", "bytes"),
        ("Max data size", "bytes"),
        ("Max stack size", "bytes"),
        ("Max core file size", "bytes"),
        ("Max resident set", "bytes"),
        ("Max processes", "processes"),
        ("Max open files", "files"),
        ("Max locked memory", "bytes"),
        ("Max address space", "bytes"),
        ("Max file locks", "locks"),
        ("Max pending signals", "signals"),
        ("Max msgqueue size", "bytes"),
        ("Max nice priority", ""),
        ("Max realtime priority", ""),
        ("Max realtime timeout", "us"),
    ];
    let _ = writeln!(w, "{:<25} {:<20} {:<20} {:<10}", "Limit", "Soft Limit", "Hard Limit", "Units");
    for (i, (name, unit)) in LIMITS.iter().enumerate() {
        let (soft, hard) = get(i as u64);
        let _ = write!(w, "{name:<25} ");
        for v in [soft, hard] {
            let _ = if v == u64::MAX { write!(w, "{:<20} ", "unlimited") } else { write!(w, "{v:<20} ") };
        }
        let _ = writeln!(w, "{unit:<10}");
    }
}

/// A place in what the program sees as `/`, and the file system there.
#[derive(Clone, Copy, Debug)]
pub struct Mount<'a> {
    pub at: &'a str,
    pub kind: &'a str,
    pub source: &'a str,
    pub dev: u64,
    pub writable: bool,
}

/// The mounts every program has besides its files.
pub const MADE_MOUNTS: [Mount; 4] = [
    Mount { at: "/proc", kind: "proc", source: "proc", dev: PROC_DEV, writable: true },
    Mount { at: "/sys", kind: "sysfs", source: "sysfs", dev: SYS_DEV, writable: false },
    Mount { at: "/dev", kind: "devtmpfs", source: "devtmpfs", dev: DEV_DEV, writable: false },
    Mount { at: "/dev/shm", kind: "tmpfs", source: "shm", dev: SHM_DEV, writable: true },
];

/// A line of `mounts`; or of `mountinfo`, as its `n`th (from 1) mount.
pub fn mount(w: &mut Window, m: &Mount, n: Option<u32>) {
    const PARTS: &str = " \t\n\\";
    let right = if m.writable { "rw" } else { "ro" };
    match n {
        Some(n) => {
            let _ = write!(w, "{n} {} {}:{} / ", if n == 1 { 0 } else { 1 }, m.dev >> 8, m.dev & 0xff);
            escaped(w, m.at, PARTS);
            let _ = write!(w, " {right},relatime - {} ", m.kind);
            escaped(w, m.source, PARTS);
            let _ = writeln!(w, " {right}");
        }
        None => {
            escaped(w, m.source, PARTS);
            w.raw(b" ");
            escaped(w, m.at, PARTS);
            let _ = writeln!(w, " {} {right},relatime 0 0", m.kind);
        }
    }
}

/// A CPU, as CPUID tells of it.
///
/// shortcut: the threads of one core are told as cores of their own, so that
/// nobody sleeps on one to spare the other; read the topology when tasks are
/// placed by it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cpu<'a> {
    /// Which one, of how many.
    pub number: u32,
    pub count: u32,
    pub vendor: [u8; 12],
    /// The highest leaf, and leaf 1's EAX.
    pub level: u32,
    pub signature: u32,
    /// The model's name.
    pub name: &'a str,
    pub khz: u64,
    /// Its last cache, in KiB, and a cache line in bytes.
    pub cache: u32,
    pub line: u32,
    /// Bits of physical and virtual addresses.
    pub bits: (u32, u32),
    /// Leaf 1's EDX and ECX, leaf 7's EBX, leaf 0x80000001's EDX and ECX.
    pub features: [u32; 6],
    /// The registers the kernel saves, as XCR0 has them (0: no `xsave`).
    pub saved: u64,
}

/// The names Linux gives the bits of `Cpu::features`; "" for those with
/// none, or that say nothing to a program.
const FEATURES: [[&str; 32]; 6] = [
    [
        "fpu", "vme", "de", "pse", "tsc", "msr", "pae", "mce", "cx8", "apic", "", "sep", "mtrr", "pge", "mca", "cmov", "pat", "pse36", "pn", "clflush",
        "", "dts", "acpi", "mmx", "fxsr", "sse", "sse2", "ss", "ht", "tm", "ia64", "pbe",
    ],
    [
        "pni", "pclmulqdq", "dtes64", "monitor", "ds_cpl", "vmx", "smx", "est", "tm2", "ssse3", "cid", "sdbg", "fma", "cx16", "xtpr", "pdcm", "", "pcid",
        "dca", "sse4_1", "sse4_2", "x2apic", "movbe", "popcnt", "tsc_deadline_timer", "aes", "xsave", "", "avx", "f16c", "rdrand", "hypervisor",
    ],
    [
        "", "tsc_adjust", "sgx", "bmi1", "hle", "avx2", "", "smep", "bmi2", "erms", "invpcid", "rtm", "cqm", "", "mpx", "rdt_a", "avx512f", "avx512dq",
        "rdseed", "adx", "smap", "avx512ifma", "", "clflushopt", "clwb", "intel_pt", "avx512pf", "avx512er", "avx512cd", "sha_ni", "avx512bw", "avx512vl",
    ],
    [
        "", "", "", "", "", "", "", "", "", "", "", "syscall", "", "", "", "", "", "", "", "mp", "nx", "", "mmxext", "", "", "fxsr_opt", "pdpe1gb",
        "rdtscp", "", "lm", "3dnowext", "3dnow",
    ],
    [
        "lahf_lm", "cmp_legacy", "svm", "extapic", "cr8_legacy", "abm", "sse4a", "misalignsse", "3dnowprefetch", "osvw", "ibs", "xop", "skinit", "wdt", "",
        "lwp", "fma4", "tce", "", "nodeid_msr", "", "tbm", "topoext", "perfctr_core", "perfctr_nb", "", "bpext", "ptsc", "perfctr_llc", "mwaitx", "", "",
    ],
    [
        "", "avx512vbmi", "umip", "", "", "waitpkg", "avx512_vbmi2", "", "gfni", "vaes", "vpclmulqdq", "avx512_vnni", "avx512_bitalg", "",
        "avx512_vpopcntdq", "", "la57", "", "", "", "", "", "rdpid", "", "", "cldemote", "", "movdiri", "movdir64b", "", "sgx_lc", "",
    ],
];

/// The registers (bits of XCR0) the kernel must save for a feature: without
/// that, a program that uses it gets an invalid opcode.
fn needs(name: &str) -> u64 {
    match name {
        "xsave" => 1,
        "avx" | "avx2" | "f16c" | "fma" | "fma4" | "xop" | "vaes" | "vpclmulqdq" => xstate::AVX,
        "mpx" => 3 << 3,
        n if n.starts_with("avx512") => xstate::AVX512,
        _ => 0,
    }
}

pub fn cpu(w: &mut Window, c: &Cpu) {
    let s = c.signature;
    let (family, model) = (s >> 8 & 0xf, s >> 4 & 0xf);
    // As CPUID's documents say: the extended family counts for family 15,
    // the extended model for 6 and 15 (and AMD's, all 15).
    let model = if family == 6 || family == 15 { model | (s >> 16 & 0xf) << 4 } else { model };
    let family = if family == 15 { family + (s >> 20 & 0xff) } else { family };
    let _ = write!(w, "processor\t: {}\nvendor_id\t: ", c.number);
    w.raw(&c.vendor);
    let _ = write!(w, "\ncpu family\t: {family}\nmodel\t\t: {model}\nmodel name\t: ");
    w.raw(if c.name.is_empty() { "unknown" } else { c.name }.as_bytes());
    let _ = write!(w, "\nstepping\t: {}\ncpu MHz\t\t: {}.{:03}\n", s & 0xf, c.khz / 1000, c.khz % 1000);
    if c.cache > 0 {
        let _ = writeln!(w, "cache size\t: {} KB", c.cache);
    }
    let _ = write!(w, "physical id\t: 0\nsiblings\t: {1}\ncore id\t\t: {0}\ncpu cores\t: {1}\napicid\t\t: {0}\ninitial apicid\t: {0}\nfpu\t\t: yes\nfpu_exception\t: yes\ncpuid level\t: {2}\nwp\t\t: yes\nflags\t\t:", c.number, c.count, c.level);
    for (names, bits) in FEATURES.iter().zip(c.features) {
        for (_, name) in names.iter().enumerate().filter(|(i, n)| bits >> i & 1 != 0 && !n.is_empty() && needs(n) & !c.saved == 0) {
            let _ = write!(w, " {name}");
        }
    }
    let mips = c.khz / 500;
    let _ = write!(w, "\nbugs\t\t:\nbogomips\t: {mips}.{:02}\n", c.khz % 500 / 5);
    let _ = writeln!(w, "clflush size\t: {0}\ncache_alignment\t: {0}\naddress sizes\t: {1} bits physical, {2} bits virtual\npower management:\n", c.line, c.bits.0, c.bits.1);
}

/// The PC's memory, in bytes: all, free, what programs hold, and what
/// memory with a name or shared between them does.
pub fn memory(w: &mut Window, total: u64, free: u64, programs: u64, shared: u64) {
    let lines = [
        ("MemTotal", total),
        ("MemFree", free),
        ("MemAvailable", free),
        ("Buffers", 0),
        // jinxed caches no files; Linux counts shared memory here.
        ("Cached", shared),
        ("SwapCached", 0),
        ("SwapTotal", 0),
        ("SwapFree", 0),
        ("AnonPages", programs),
        ("Shmem", shared),
    ];
    for (name, bytes) in lines {
        let _ = writeln!(w, "{name}:{:>1$} kB", bytes / 1024, 23 - name.len());
    }
}

/// What the whole PC did since it started.
#[derive(Clone, Copy, Debug, Default)]
pub struct Machine {
    /// The clock's interrupts, and the changes of task.
    pub interrupts: u64,
    pub switches: u64,
    /// When it started, in seconds since 1970.
    pub boot: u64,
    pub started: u32,
    pub running: u32,
}

/// `cpus`: the number of each CPU, and its time in ns: programs', jinxed's,
/// nobody's.
pub fn machine(w: &mut Window, m: &Machine, cpus: impl Iterator<Item = (usize, [u64; 3])> + Clone) {
    let line = |w: &mut Window, t: [u64; 3]| writeln!(w, " {} 0 {} {} 0 0 0 0 0 0", ticks(t[0]), ticks(t[1]), ticks(t[2]));
    let all = cpus.clone().fold([0; 3], |a, (_, t)| [a[0] + t[0], a[1] + t[1], a[2] + t[2]]);
    w.raw(b"cpu ");
    let _ = line(w, all);
    for (n, t) in cpus {
        let _ = write!(w, "cpu{n}");
        let _ = line(w, t);
    }
    let _ = writeln!(w, "intr {0} {0}\nctxt {1}\nbtime {2}\nprocesses {3}\nprocs_running {4}\nprocs_blocked 0", m.interrupts, m.switches, m.boot, m.started, m.running);
}

pub fn uptime(w: &mut Window, ms: u64, idle_ns: u64) {
    let _ = writeln!(w, "{}.{:02} {}.{:02}", ms / 1000, ms % 1000 / 10, idle_ns / 1_000_000_000, idle_ns % 1_000_000_000 / 10_000_000);
}

/// The load averages over 1, 5 and 15 minutes: how many tasks wanted the
/// CPU, in 1/2048, each look weighing less as time goes.
#[derive(Clone, Copy, Debug)]
pub struct Load(pub [u64; 3]);

impl Load {
    const ONE: u64 = 2048;
    /// A look every so many ms.
    pub const EVERY_MS: u64 = 5000;
    /// 2048 / e^(5 s / 1, 5, 15 min).
    const KEEP: [u64; 3] = [1884, 2014, 2037];

    pub fn look(&mut self, running: u64) {
        for (load, keep) in self.0.iter_mut().zip(Self::KEEP) {
            let now = running * Self::ONE;
            // Rounded up while it grows, or it never gets to a whole number.
            let up = if now >= *load { Self::ONE - 1 } else { 0 };
            *load = (*load * keep + now * (Self::ONE - keep) + up) / Self::ONE;
        }
    }

    pub fn show(&self, w: &mut Window, running: u32, tasks: u32, last: u32) {
        for load in self.0 {
            let v = load + Self::ONE / 200;
            let _ = write!(w, "{}.{:02} ", v / Self::ONE, v % Self::ONE * 100 / Self::ONE);
        }
        let _ = writeln!(w, "{running}/{tasks} {last}");
    }
}

/// Bytes and packets an interface received, and sent.
pub type Traffic = [u64; 4];

pub fn net_dev_head(w: &mut Window) {
    w.raw(b"Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n");
}

pub fn net_dev(w: &mut Window, name: &str, t: &Traffic) {
    let _ = writeln!(w, "{name:>6}: {:>7} {:>7}    0    0    0     0          0         0 {:>8} {:>7}    0    0    0     0       0          0", t[0], t[1], t[2], t[3]);
}

type Ip = [u8; 4];

/// The routes with a card: everything by the gateway, and the subnet.
pub fn net_route(w: &mut Window, net: Option<(Ip, Ip, Ip)>) {
    let _ = writeln!(w, "{:<127}", "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT");
    let Some((ip, mask, gateway)) = net else { return };
    const UP: u32 = 1;
    const GATEWAY: u32 = 2;
    let subnet = u32::from_le_bytes(ip) & u32::from_le_bytes(mask);
    let mut route = |to: u32, by: u32, flags: u32, mask: u32| {
        let _ = writeln!(w, "{CARD}\t{to:08X}\t{by:08X}\t{flags:04X}\t0\t0\t0\t{mask:08X}\t0\t0\t0");
    };
    route(0, u32::from_le_bytes(gateway), UP | GATEWAY, 0);
    route(subnet, 0, UP, u32::from_le_bytes(mask));
}

pub fn net_arp_head(w: &mut Window) {
    w.raw(b"IP address       HW type     Flags       HW address            Mask     Device\n");
}

pub fn net_arp(w: &mut Window, ip: Ip, mac: &[u8; 6]) {
    let mut text = [0u8; 15];
    let mut t = Window::new(0, &mut text);
    let _ = write!(t, "{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let n = t.count();
    let _ = writeln!(w, "{:<16} 0x1         0x2         {}     *        {CARD}", core::str::from_utf8(&text[..n]).unwrap_or(""), Mac(mac));
}

/// An address of a card, as 52:54:00:12:34:56.
pub struct Mac<'a>(pub &'a [u8; 6]);

impl fmt::Display for Mac<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            write!(f, "{}{b:02x}", if i > 0 { ":" } else { "" })?;
        }
        Ok(())
    }
}

/// States of sockets, as `/proc/net/tcp` and `udp` number them.
pub const ESTABLISHED: u8 = 1;
pub const SYN_SENT: u8 = 2;
pub const CLOSED: u8 = 7;
pub const CLOSE_WAIT: u8 = 8;
pub const LISTEN: u8 = 10;

/// An internet socket; one made for IPv6 (`v6`) may have an IPv4 peer.
#[derive(Clone, Copy, Debug)]
pub struct Inet {
    pub tcp: bool,
    pub v6: bool,
    pub local: (Addr, u16),
    pub remote: (Addr, u16),
    pub state: u8,
    /// Bytes it has to read.
    pub waiting: usize,
    pub ino: u64,
}

pub fn net_inet_head(w: &mut Window, tcp: bool, v6: bool) {
    let last = if tcp { "inode" } else { "inode ref pointer drops" };
    let pad = if v6 { "                        " } else { "" };
    let _ = writeln!(w, "  sl  local_address{pad} rem_address{pad}   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout {last}");
}

pub fn net_inet(w: &mut Window, n: usize, s: &Inet) {
    let _ = write!(w, "{n:>4}: ");
    for (a, port) in [s.local, s.remote] {
        // Each four bytes as a number of this PC's; for IPv4, the last ones.
        for four in a.0.chunks_exact(4).skip(if s.v6 { 0 } else { 3 }) {
            let _ = write!(w, "{:08X}", u32::from_le_bytes([four[0], four[1], four[2], four[3]]));
        }
        let _ = write!(w, ":{port:04X} ");
    }
    let _ = write!(w, "{:02X} ", s.state);
    let _ = write!(w, "00000000:{:08X} 00:00000000 00000000 {UID:>5}        0 {}", s.waiting, s.ino);
    let _ = writeln!(w, "{}", if s.tcp { " 1 0000000000000000 100 0 0 10 0" } else { " 2 0000000000000000 0" });
}

pub fn net_unix_head(w: &mut Window) {
    w.raw(b"Num       RefCount Protocol Flags    Type St Inode Path\n");
}

/// A Unix socket: its name may start with a 0 (shown as `@`).
pub fn net_unix(w: &mut Window, listening: bool, connected: bool, ty: u8, ino: u64, name: &[u8]) {
    let (flags, state) = (if listening { 0x10000 } else { 0 }, if connected { 3 } else { 1 });
    let _ = write!(w, "0000000000000000: 00000002 00000000 {flags:08X} {ty:04X} {state:02X} {ino:>5}");
    if !name.is_empty() {
        w.raw(b" ");
        for b in name {
            w.raw(&[if *b == 0 { b'@' } else { *b }]);
        }
    }
    w.raw(b"\n");
}

/// 16 random bytes as a version 4 UUID.
pub fn uuid(w: &mut Window, r: &[u8; 16]) {
    for (i, b) in r.iter().enumerate() {
        let b = match i {
            6 => b & 0x0f | 0x40,
            8 => b & 0x3f | 0x80,
            _ => *b,
        };
        let _ = write!(w, "{}{b:02x}", if matches!(i, 4 | 6 | 8 | 10) { "-" } else { "" });
    }
    w.raw(b"\n");
}

/// What a program wrote to `oom_score_adj`: a number from -1000 to 1000.
pub fn score(b: &[u8]) -> Option<i16> {
    core::str::from_utf8(b).ok()?.trim().parse().ok().filter(|n| (-1000..=1000).contains(n))
}
