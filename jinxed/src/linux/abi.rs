//! What Linux programs and jinxed say to each other: system call numbers,
//! error numbers, the structures they pass, and Linux paths.

use super::procfs;
use super::view::{self, View};
use crate::fs::{self, Path};

/// System call numbers (x86_64).
pub mod nr {
    pub const READ: u64 = 0;
    pub const WRITE: u64 = 1;
    pub const OPEN: u64 = 2;
    pub const CLOSE: u64 = 3;
    pub const STAT: u64 = 4;
    pub const FSTAT: u64 = 5;
    pub const LSTAT: u64 = 6;
    pub const POLL: u64 = 7;
    pub const SELECT: u64 = 23;
    pub const PSELECT6: u64 = 270;
    pub const LSEEK: u64 = 8;
    pub const MMAP: u64 = 9;
    pub const MPROTECT: u64 = 10;
    pub const MUNMAP: u64 = 11;
    pub const BRK: u64 = 12;
    pub const RT_SIGACTION: u64 = 13;
    pub const RT_SIGPROCMASK: u64 = 14;
    pub const RT_SIGRETURN: u64 = 15;
    pub const IOCTL: u64 = 16;
    pub const PREAD64: u64 = 17;
    pub const PWRITE64: u64 = 18;
    pub const READV: u64 = 19;
    pub const WRITEV: u64 = 20;
    pub const ACCESS: u64 = 21;
    pub const PIPE: u64 = 22;
    pub const SCHED_YIELD: u64 = 24;
    pub const MREMAP: u64 = 25;
    pub const MADVISE: u64 = 28;
    pub const DUP: u64 = 32;
    pub const CLONE: u64 = 56;
    pub const FORK: u64 = 57;
    pub const VFORK: u64 = 58;
    pub const EXECVE: u64 = 59;
    pub const WAIT4: u64 = 61;
    pub const WAITID: u64 = 247;
    pub const DUP2: u64 = 33;
    pub const PAUSE: u64 = 34;
    pub const GETITIMER: u64 = 36;
    pub const ALARM: u64 = 37;
    pub const SETITIMER: u64 = 38;
    pub const NANOSLEEP: u64 = 35;
    pub const GETPID: u64 = 39;
    pub const EXIT: u64 = 60;
    pub const KILL: u64 = 62;
    pub const UNAME: u64 = 63;
    pub const FCNTL: u64 = 72;
    pub const FSYNC: u64 = 74;
    pub const FDATASYNC: u64 = 75;
    pub const TRUNCATE: u64 = 76;
    pub const FTRUNCATE: u64 = 77;
    pub const GETCWD: u64 = 79;
    pub const CHDIR: u64 = 80;
    pub const FCHDIR: u64 = 81;
    pub const RENAME: u64 = 82;
    pub const MKDIR: u64 = 83;
    pub const RMDIR: u64 = 84;
    pub const UNLINK: u64 = 87;
    pub const READLINK: u64 = 89;
    pub const CHMOD: u64 = 90;
    pub const FCHMOD: u64 = 91;
    pub const UMASK: u64 = 95;
    pub const GETTIMEOFDAY: u64 = 96;
    pub const GETRLIMIT: u64 = 97;
    pub const SYSINFO: u64 = 99;
    pub const GETUID: u64 = 102;
    pub const GETGID: u64 = 104;
    pub const GETEUID: u64 = 107;
    pub const GETEGID: u64 = 108;
    pub const SETPGID: u64 = 109;
    pub const GETPPID: u64 = 110;
    pub const GETPGRP: u64 = 111;
    pub const SETSID: u64 = 112;
    pub const GETPGID: u64 = 121;
    pub const GETSID: u64 = 124;
    pub const SIGALTSTACK: u64 = 131;
    pub const ARCH_PRCTL: u64 = 158;
    pub const GETTID: u64 = 186;
    pub const TIME: u64 = 201;
    pub const FUTEX: u64 = 202;
    pub const SCHED_GETAFFINITY: u64 = 204;
    pub const GETDENTS64: u64 = 217;
    pub const SET_TID_ADDRESS: u64 = 218;
    pub const CLOCK_GETTIME: u64 = 228;
    pub const CLOCK_GETRES: u64 = 229;
    pub const CLOCK_NANOSLEEP: u64 = 230;
    pub const EXIT_GROUP: u64 = 231;
    pub const TKILL: u64 = 200;
    pub const TGKILL: u64 = 234;
    pub const OPENAT: u64 = 257;
    pub const MKDIRAT: u64 = 258;
    pub const NEWFSTATAT: u64 = 262;
    pub const UNLINKAT: u64 = 263;
    pub const RENAMEAT: u64 = 264;
    pub const READLINKAT: u64 = 267;
    pub const FCHMODAT: u64 = 268;
    pub const FACCESSAT: u64 = 269;
    pub const PPOLL: u64 = 271;
    pub const SET_ROBUST_LIST: u64 = 273;
    pub const DUP3: u64 = 292;
    pub const PIPE2: u64 = 293;
    pub const PRLIMIT64: u64 = 302;
    pub const RENAMEAT2: u64 = 316;
    pub const GETRANDOM: u64 = 318;
    pub const STATX: u64 = 332;
    pub const RSEQ: u64 = 334;
    pub const CLOSE_RANGE: u64 = 436;
    pub const FACCESSAT2: u64 = 439;
    pub const SOCKET: u64 = 41;
    pub const CONNECT: u64 = 42;
    pub const ACCEPT: u64 = 43;
    pub const SENDTO: u64 = 44;
    pub const RECVFROM: u64 = 45;
    pub const SENDMSG: u64 = 46;
    pub const RECVMSG: u64 = 47;
    pub const SHUTDOWN: u64 = 48;
    pub const BIND: u64 = 49;
    pub const LISTEN: u64 = 50;
    pub const GETSOCKNAME: u64 = 51;
    pub const GETPEERNAME: u64 = 52;
    pub const SOCKETPAIR: u64 = 53;
    pub const SETSOCKOPT: u64 = 54;
    pub const GETSOCKOPT: u64 = 55;
    pub const EPOLL_CREATE: u64 = 213;
    pub const EPOLL_WAIT: u64 = 232;
    pub const EPOLL_CTL: u64 = 233;
    pub const EPOLL_PWAIT: u64 = 281;
    pub const TIMERFD_CREATE: u64 = 283;
    pub const EVENTFD: u64 = 284;
    pub const FALLOCATE: u64 = 285;
    pub const TIMERFD_SETTIME: u64 = 286;
    pub const TIMERFD_GETTIME: u64 = 287;
    pub const ACCEPT4: u64 = 288;
    pub const SIGNALFD: u64 = 282;
    pub const SIGNALFD4: u64 = 289;
    pub const EVENTFD2: u64 = 290;
    pub const EPOLL_CREATE1: u64 = 291;
    pub const MEMFD_CREATE: u64 = 319;
    pub const EPOLL_PWAIT2: u64 = 441;
    pub const MSYNC: u64 = 26;
    pub const MINCORE: u64 = 27;
    pub const FLOCK: u64 = 73;
    pub const LINK: u64 = 86;
    pub const SYMLINK: u64 = 88;
    pub const CHOWN: u64 = 92;
    pub const FCHOWN: u64 = 93;
    pub const LCHOWN: u64 = 94;
    pub const GETRUSAGE: u64 = 98;
    pub const TIMES: u64 = 100;
    /// setxattr .. fremovexattr: jfs keeps no extended attributes.
    pub const XATTR_FIRST: u64 = 188;
    pub const XATTR_LAST: u64 = 199;
    pub const SETUID: u64 = 105;
    pub const SETFSUID: u64 = 122;
    pub const SETFSGID: u64 = 123;
    pub const SETGID: u64 = 106;
    pub const GETGROUPS: u64 = 115;
    pub const SETRESUID: u64 = 117;
    pub const GETRESUID: u64 = 118;
    pub const SETRESGID: u64 = 119;
    pub const GETRESGID: u64 = 120;
    pub const CAPGET: u64 = 125;
    pub const RT_SIGPENDING: u64 = 127;
    pub const RT_SIGTIMEDWAIT: u64 = 128;
    pub const RT_SIGSUSPEND: u64 = 130;
    pub const CLONE3: u64 = 435;
    pub const STATFS: u64 = 137;
    pub const FSTATFS: u64 = 138;
    pub const GETPRIORITY: u64 = 140;
    pub const SETPRIORITY: u64 = 141;
    pub const SCHED_SETPARAM: u64 = 142;
    pub const SCHED_GETPARAM: u64 = 143;
    pub const SCHED_SETSCHEDULER: u64 = 144;
    pub const SCHED_GETSCHEDULER: u64 = 145;
    pub const SCHED_GET_PRIORITY_MAX: u64 = 146;
    pub const SCHED_GET_PRIORITY_MIN: u64 = 147;
    pub const MLOCK: u64 = 149;
    pub const MUNLOCK: u64 = 150;
    pub const PRCTL: u64 = 157;
    pub const SYNC: u64 = 162;
    pub const SCHED_SETAFFINITY: u64 = 203;
    pub const FADVISE64: u64 = 221;
    pub const INOTIFY_INIT: u64 = 253;
    pub const INOTIFY_ADD_WATCH: u64 = 254;
    pub const INOTIFY_RM_WATCH: u64 = 255;
    pub const FCHOWNAT: u64 = 260;
    pub const LINKAT: u64 = 265;
    pub const SYMLINKAT: u64 = 266;
    pub const UTIMENSAT: u64 = 280;
    pub const INOTIFY_INIT1: u64 = 294;
    pub const PREADV: u64 = 295;
    pub const PWRITEV: u64 = 296;
    pub const SYNCFS: u64 = 306;
    pub const SECCOMP: u64 = 317;
    pub const MEMBARRIER: u64 = 324;
    pub const IOPRIO_SET: u64 = 251;
    pub const IOPRIO_GET: u64 = 252;
    pub const PREADV2: u64 = 327;
    pub const PWRITEV2: u64 = 328;
    pub const SPLICE: u64 = 275;
    pub const TEE: u64 = 276;
    pub const SYNC_FILE_RANGE: u64 = 277;
    pub const VMSPLICE: u64 = 278;
    pub const COPY_FILE_RANGE: u64 = 326;
    pub const SENDFILE: u64 = 40;
    pub const OPENAT2: u64 = 437;
    pub const PIDFD_OPEN: u64 = 434;
    pub const PIDFD_SEND_SIGNAL: u64 = 424;
    pub const PIDFD_GETFD: u64 = 438;
    pub const CREAT: u64 = 85;
    pub const SETRLIMIT: u64 = 160;
    pub const GETCPU: u64 = 309;
    pub const SCHED_SETATTR: u64 = 314;
    pub const SCHED_GETATTR: u64 = 315;
    pub const SCHED_RR_GET_INTERVAL: u64 = 148;
    pub const UTIME: u64 = 132;
    pub const UTIMES: u64 = 235;
    pub const FUTIMESAT: u64 = 261;
    pub const PERSONALITY: u64 = 135;
    pub const MLOCKALL: u64 = 151;
    pub const MUNLOCKALL: u64 = 152;
    pub const MLOCK2: u64 = 325;
    pub const SETREUID: u64 = 113;
    pub const SETREGID: u64 = 114;
    pub const SETGROUPS: u64 = 116;
    pub const CAPSET: u64 = 126;
    pub const GET_ROBUST_LIST: u64 = 274;
    pub const MKNOD: u64 = 133;
    pub const MKNODAT: u64 = 259;
    pub const READAHEAD: u64 = 187;
    pub const RT_SIGQUEUEINFO: u64 = 129;
    pub const RT_TGSIGQUEUEINFO: u64 = 297;
    pub const SENDMMSG: u64 = 307;
    pub const RECVMMSG: u64 = 299;
    pub const EXECVEAT: u64 = 322;
    pub const ADJTIMEX: u64 = 159;
    pub const CLOCK_ADJTIME: u64 = 305;
    pub const FCHMODAT2: u64 = 452;
    pub const TIMER_CREATE: u64 = 222;
    pub const TIMER_SETTIME: u64 = 223;
    pub const TIMER_GETTIME: u64 = 224;
    pub const TIMER_GETOVERRUN: u64 = 225;
    pub const TIMER_DELETE: u64 = 226;
    pub const CLOCK_SETTIME: u64 = 227;
    pub const PTRACE: u64 = 101;
    pub const UNSHARE: u64 = 272;
    pub const SHMGET: u64 = 29;
    pub const SHMAT: u64 = 30;
    pub const SHMCTL: u64 = 31;
    pub const SEMGET: u64 = 64;
    pub const SEMOP: u64 = 65;
    pub const SEMCTL: u64 = 66;
    pub const SHMDT: u64 = 67;
    pub const MSGGET: u64 = 68;
    pub const MSGSND: u64 = 69;
    pub const MSGRCV: u64 = 70;
    pub const MSGCTL: u64 = 71;
    pub const SEMTIMEDOP: u64 = 220;
    pub const MQ_OPEN: u64 = 240;
    pub const MQ_UNLINK: u64 = 241;
    pub const MQ_TIMEDSEND: u64 = 242;
    pub const MQ_TIMEDRECEIVE: u64 = 243;
    pub const MQ_NOTIFY: u64 = 244;
    pub const MQ_GETSETATTR: u64 = 245;
    pub const PROCESS_VM_READV: u64 = 310;
    pub const PROCESS_VM_WRITEV: u64 = 311;
    pub const KCMP: u64 = 312;
}

pub const EPERM: i64 = 1;
pub const ENXIO: i64 = 6;
pub const ENOENT: i64 = 2;
pub const ESRCH: i64 = 3;
pub const EINTR: i64 = 4;
pub const EIO: i64 = 5;
pub const E2BIG: i64 = 7;
pub const ENOEXEC: i64 = 8;
pub const EBADF: i64 = 9;
pub const ECHILD: i64 = 10;
pub const EAGAIN: i64 = 11;
pub const ENOMEM: i64 = 12;
pub const EACCES: i64 = 13;
pub const ELOOP: i64 = 40;
pub const EFAULT: i64 = 14;
pub const EEXIST: i64 = 17;
pub const ENODEV: i64 = 19;
pub const EXDEV: i64 = 18;
pub const ENOTDIR: i64 = 20;
pub const EISDIR: i64 = 21;
pub const EINVAL: i64 = 22;
pub const ENFILE: i64 = 23;
pub const EMFILE: i64 = 24;
pub const ENOTTY: i64 = 25;
pub const EBUSY: i64 = 16;
pub const EFBIG: i64 = 27;
pub const ENOSPC: i64 = 28;
pub const ESPIPE: i64 = 29;
pub const EPIPE: i64 = 32;
pub const ERANGE: i64 = 34;
pub const ENOMSG: i64 = 42;
pub const EIDRM: i64 = 43;
pub const EDEADLK: i64 = 35;
pub const ENAMETOOLONG: i64 = 36;
pub const ENOLCK: i64 = 37;
pub const ENOSYS: i64 = 38;
pub const ENOTEMPTY: i64 = 39;
pub const EOVERFLOW: i64 = 75;
pub const EBADFD: i64 = 77;
pub const ENOTSOCK: i64 = 88;
pub const EDESTADDRREQ: i64 = 89;
pub const EPROTOTYPE: i64 = 91;
pub const ENOPROTOOPT: i64 = 92;
pub const EPROTONOSUPPORT: i64 = 93;
pub const EOPNOTSUPP: i64 = 95;
pub const EAFNOSUPPORT: i64 = 97;
pub const EADDRINUSE: i64 = 98;
pub const EMSGSIZE: i64 = 90;
pub const EISCONN: i64 = 106;
pub const ENOBUFS: i64 = 105;
pub const ENOTCONN: i64 = 107;
pub const ETOOMANYREFS: i64 = 109;
pub const ETIMEDOUT: i64 = 110;
pub const ECONNREFUSED: i64 = 111;

pub const O_ACCMODE: u32 = 3;
pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0o100;
pub const O_EXCL: u32 = 0o200;
/// `renameat2`: fail if the new name exists (`mv -n`, `mv -i`).
pub const RENAME_NOREPLACE: u32 = 1;
/// The two names change places.
pub const RENAME_EXCHANGE: u32 = 2;
pub const O_NONBLOCK: u32 = 0o4000;
pub const O_NOFOLLOW: u32 = 0o400000;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;
pub const O_DIRECTORY: u32 = 0o200000;
pub const O_CLOEXEC: u32 = 0o2000000;
pub const O_PATH: u32 = 0o10000000;

pub const AT_FDCWD: i64 = -100;
pub const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
pub const AT_REMOVEDIR: u64 = 0x200;
pub const AT_EMPTY_PATH: u64 = 0x1000;

/// What a Linux path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Arcane(Path),
    Null,
    Zero,
    Random,
    Full,
    /// The terminal the program belongs to.
    Tty,
    /// jyu itself.
    Console,
    /// `/dev/ptmx`: opening it makes a pseudo-terminal.
    Ptmx,
    /// `/dev/pts/N`.
    Pts(u8),
    Snd(Snd),
    /// The host's GPU.
    Gpu,
    /// The camera.
    Camera,
    /// Gamepad N.
    Pad(u8),
    /// A path in /proc, /sys or /dev, which jinxed makes up (`procfs`).
    Made(Path),
    /// What a link in a `/proc/PID/fd` leads to: an open file.
    Fd(super::fds::Fd),
}

/// The files of `/dev/snd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snd {
    Control,
    Play,
    Record,
}

/// The folder gamepads are in (`/dev/input`), as `event0` and up.
pub const PADS: &str = "/arcane/linux/dev/input";

/// Where the Linux tree is: a Linux path outside /arcane names a thing in
/// here (`/usr/lib/x.so` is `/arcane/linux/usr/lib/x.so`).
pub const LINUX_ROOT: &str = "/arcane/linux";

/// A path a program gave, as text.
pub fn text(p: &[u8]) -> Result<&str, i64> {
    match p.len() {
        0 => Err(-ENOENT),
        1..=fs::MAX_PATH => core::str::from_utf8(p).map_err(|_| -ENOENT),
        _ => Err(-ENAMETOOLONG),
    }
}

/// What a Linux path names, if it is a device or another thing jinxed makes.
pub fn device(p: &str) -> Option<Target> {
    if !procfs::is_made(p) {
        return None;
    }
    match p {
        "/dev/null" => Some(Target::Null),
        "/dev/zero" => Some(Target::Zero),
        "/dev/urandom" | "/dev/random" => Some(Target::Random),
        "/dev/full" => Some(Target::Full),
        "/dev/tty" => Some(Target::Tty),
        "/dev/console" => Some(Target::Console),
        "/dev/ptmx" | "/dev/pts/ptmx" => Some(Target::Ptmx),
        "/dev/dri/renderD128" => Some(Target::Gpu),
        "/dev/video0" => Some(Target::Camera),
        "/dev/snd/controlC0" => Some(Target::Snd(Snd::Control)),
        "/dev/snd/pcmC0D0p" => Some(Target::Snd(Snd::Play)),
        "/dev/snd/pcmC0D0c" => Some(Target::Snd(Snd::Record)),
        _ => {
            if let Some([n @ b'0'..=b'9']) = p.strip_prefix("/dev/input/event").map(str::as_bytes) {
                return Some(Target::Pad(n - b'0'));
            }
            // One name each: `7`, not `07` or `+7`.
            let digits = |n: &&str| n.bytes().all(|b| b.is_ascii_digit()) && (n.len() == 1 || !n.starts_with('0'));
            match p.strip_prefix("/dev/pts/").filter(digits).and_then(|n| n.parse().ok()) {
                Some(n) => Some(Target::Pts(n)),
                None => Path::from_str(p).map(Target::Made),
            }
        }
    }
}

/// What a path kept by jinxed (an open file's, a program's folder) names.
pub fn kept(p: Path) -> Target {
    if procfs::is_made(p.as_str()) { Target::Made(p) } else { Target::Arcane(p) }
}

/// How `openat2` may find a path (`RESOLVE_*`).
pub const NO_MAGICLINKS: u64 = 2;
pub const NO_SYMLINKS: u64 = 4;
pub const BENEATH: u64 = 8;

/// Does the path `p`, from folder `at`, leave folder `top` on its way?
pub fn leaves(top: &str, at: &str, p: &[u8]) -> bool {
    if p.first() == Some(&b'/') || !fs::is_within(at, top) {
        return true;
    }
    let mut depth = at[top.len()..].split('/').filter(|n| !n.is_empty()).count() as i32;
    p.split(|b| *b == b'/').any(|name| {
        match name {
            b"" | b"." => {}
            b".." => depth -= 1,
            _ => depth += 1,
        }
        depth < 0
    })
}

/// Where the slash is before the first `..` that comes after a name.
pub fn up(p: &[u8]) -> Option<usize> {
    let (mut at, mut named) = (0, false);
    for name in p.split(|b| *b == b'/') {
        match name {
            b"" | b"." => {}
            b".." if named => return Some(at - 1),
            b".." => {}
            _ => named = true,
        }
        at += name.len() + 1;
    }
    None
}

/// Turns a Linux path into what it names: arcane's own tree (`/arcane/home/a`),
/// the Linux tree (`/etc/fonts` is `/arcane/linux/etc/fonts`), or a device.
pub fn path(cwd: &Path, p: &[u8]) -> Result<Target, i64> {
    // From a folder of the Linux tree as the program sees it: `..` of its
    // `/` is `/` (`df` climbs until nothing changes), and `null` in /dev is
    // the device.
    let cwd = &Path::from_str(shown(cwd.as_str())).unwrap_or(*cwd);
    let mut full = fs::resolve(cwd, text(p)?).map_err(|_| -ENAMETOOLONG)?;
    if let Some(t) = device(shown(full.as_str())) {
        return Ok(t);
    }
    let own = full.as_str().strip_prefix("/arcane").is_some_and(|r| r.is_empty() || r.starts_with('/'));
    if !own {
        let mut b = [0u8; fs::MAX_PATH + LINUX_ROOT.len()];
        let rest = if full.as_str() == "/" { "" } else { full.as_str() };
        let n = LINUX_ROOT.len() + rest.len();
        b[..LINUX_ROOT.len()].copy_from_slice(LINUX_ROOT.as_bytes());
        b[LINUX_ROOT.len()..n].copy_from_slice(rest.as_bytes());
        let t = core::str::from_utf8(&b[..n]).map_err(|_| -ENOENT)?;
        full = fs::resolve(cwd, t).map_err(|_| -ENAMETOOLONG)?;
    }
    // musl's C library is its loader too.
    if matches!(full.as_str(), "/arcane/linux/lib/libc.musl-x86_64.so.1" | "/arcane/linux/usr/lib/libc.musl-x86_64.so.1") {
        full = fs::resolve(cwd, "/arcane/linux/lib/ld-musl-x86_64.so.1").map_err(|_| -ENAMETOOLONG)?;
    }
    Ok(Target::Arcane(full))
}

/// Most links one path may go through (Linux's limit).
pub const MAX_LINKS: usize = 40;

/// `path`, following the symbolic links on the way. `link(p, buf)` puts
/// what the arcane path `p` names in `buf` and returns its length, if `p` is
/// a link. `last`: follow a link that is the last name too (not for
/// `lstat`, `readlink`, `unlink`, `rename`, `O_NOFOLLOW`...). A link names
/// a Linux path: absolute in the Linux tree, or relative to its folder.
pub fn follow(view: Option<&View>, cwd: &Path, p: &[u8], last: bool, link: &mut dyn FnMut(&str, &mut [u8]) -> Option<usize>) -> Result<Target, i64> {
    let mut t = view::path(view, cwd, p)?;
    let mut hops = 0;
    'path: loop {
        let (full, made) = match t {
            Target::Arcane(p) => (p, false),
            Target::Made(p) => (p, true),
            _ => return Ok(t),
        };
        let s = full.as_str();
        let mut end = view.filter(|_| !made).map_or(0, |v| v.outside(s));
        while end < s.len() {
            end = s[end + 1..].find('/').map_or(s.len(), |k| end + 1 + k);
            // An open file is not its path: it may have none.
            if end == s.len() && (!last || made && procfs::is_fd(s)) {
                break;
            }
            let mut to = [0u8; fs::MAX_PATH];
            let Some(n) = link(&s[..end], &mut to) else { continue };
            hops += 1;
            if hops > MAX_LINKS {
                return Err(-ELOOP);
            }
            if n == 0 {
                return Err(-ENOENT);
            }
            // As the program would write it: a relative link starts from
            // its folder (seen from the Linux tree, so `..` stays in it),
            // then the rest of the path.
            let folder = view::shown(view, jfs::parent(&s[..end]));
            let folder = if to[0] == b'/' { "" } else { folder.as_str() };
            let rest = &s[end..];
            let mut next = [0u8; fs::MAX_PATH];
            let mut len = 0;
            for part in [folder.as_bytes(), if folder.is_empty() { b"" } else { b"/" }, &to[..n], rest.as_bytes()] {
                next.get_mut(len..len + part.len()).ok_or(-ENAMETOOLONG)?.copy_from_slice(part);
                len += part.len();
            }
            t = view::path(view, cwd, &next[..len])?;
            continue 'path;
        }
        return Ok(t);
    }
}

/// The compositor's socket (jinxed's, not on disk), and the folder it is in.
pub const WAYLAND_SOCKET: &str = "/arcane/run/wayland-0";
pub const RUNTIME_DIR: &str = "/arcane/run";
/// The message bus of the programs not kept apart.
pub const SESSION_BUS: &str = "/arcane/run/bus";

/// May a Linux program change `p` (an arcane path)? In the Linux tree only
/// its own places: /tmp, /var, /run, /home, /root; the programs and
/// libraries stay as they came. Nor the compositor's socket, the bus or their folder:
/// a link there would send every Wayland program to another. Nor the files
/// kept for who still has them open.
pub fn linux_may_write(p: &str) -> bool {
    if p == WAYLAND_SOCKET || p == SESSION_BUS || p == RUNTIME_DIR || super::opens::is_gone(p) {
        return false;
    }
    match p.strip_prefix(LINUX_ROOT) {
        Some("") => false,
        Some(r) if r.starts_with('/') => {
            let top = r[1..].split('/').next().unwrap_or("");
            matches!(top, "tmp" | "var" | "run" | "home" | "root") && r.len() > top.len() + 1
        }
        _ => true,
    }
}

/// What a Linux program is shown of an arcane path: the Linux tree is its `/`.
pub fn shown(p: &str) -> &str {
    match p.strip_prefix(LINUX_ROOT) {
        Some("") => "/",
        Some(r) if r.starts_with('/') => r,
        _ => p,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    /// A device (jyu, /dev/null...).
    Char,
    /// A pipe.
    Fifo,
    /// A socket.
    Socket,
    /// A symbolic link (`lstat`).
    Link,
}

/// What `stat` tells about a thing.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    pub kind: Kind,
    pub size: u64,
    pub ino: u64,
    /// May the program write it?
    pub writable: bool,
    /// A device's number. For a file or a folder jinxed makes (`procfs`), not
    /// 0 either: the number of the tree it is in (`st_dev`).
    pub rdev: u64,
    /// Seconds since 1970.
    pub mtime: u64,
}

impl Meta {
    /// `st_dev`: arcane's files are all in 1.
    fn tree(&self) -> u64 {
        if self.rdev != 0 && self.kind != Kind::Char { self.rdev } else { 1 }
    }

    fn rdev(&self) -> u64 {
        if self.kind == Kind::Char { self.rdev } else { 0 }
    }

    pub fn mode(&self) -> u32 {
        let w = if self.writable { 0o200 } else { 0 };
        // arcane has one account: what it may change is its own alone (Wine's
        // server wants its folder closed to others); the rest is read-only
        // for all.
        let own = match (self.writable, self.tree() != 1 && self.kind == Kind::File) {
            (false, false) => 0o555,
            (true, false) => 0o700,
            (writable, true) => if writable { 0o644 } else { 0o444 },
        };
        match self.kind {
            Kind::File => 0o100000 | own,
            Kind::Dir => 0o040000 | own,
            Kind::Char => 0o020444 | w | 0o022,
            Kind::Fifo => 0o010600,
            Kind::Socket => 0o140777,
            Kind::Link => 0o120777,
        }
    }
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

pub const UID: u32 = 1000;

/// `struct stat`.
pub fn stat(m: &Meta) -> [u8; 144] {
    let mut b = [0u8; 144];
    put64(&mut b, 0, m.tree());
    put64(&mut b, 8, m.ino);
    put64(&mut b, 16, if m.kind == Kind::Dir { 2 } else { 1 });
    put32(&mut b, 24, m.mode());
    put32(&mut b, 28, UID);
    put32(&mut b, 32, UID);
    put64(&mut b, 40, m.rdev());
    put64(&mut b, 48, m.size);
    put64(&mut b, 56, 4096);
    put64(&mut b, 64, m.size.div_ceil(512));
    for at in [72, 88, 104] {
        put64(&mut b, at, m.mtime);
    }
    b
}

/// `struct statx`, with the basic fields.
pub fn statx(m: &Meta) -> [u8; 256] {
    let mut b = [0u8; 256];
    put32(&mut b, 0, 0x7ff); // STATX_BASIC_STATS
    put32(&mut b, 4, 4096);
    put32(&mut b, 16, if m.kind == Kind::Dir { 2 } else { 1 });
    put32(&mut b, 20, UID);
    put32(&mut b, 24, UID);
    b[28..30].copy_from_slice(&(m.mode() as u16).to_le_bytes());
    put64(&mut b, 32, m.ino);
    put64(&mut b, 40, m.size);
    put64(&mut b, 48, m.size.div_ceil(512));
    for at in [64, 80, 96, 112] {
        put64(&mut b, at, m.mtime);
    }
    put32(&mut b, 128, (m.rdev() >> 8) as u32);
    put32(&mut b, 132, (m.rdev() & 0xff) as u32);
    put32(&mut b, 140, m.tree() as u32);
    b
}

/// Adds one `struct linux_dirent64` to `buf`; `None` if it does not fit.
pub fn dirent64(buf: &mut [u8], ino: u64, off: u64, kind: Kind, name: &[u8]) -> Option<usize> {
    let len = (19 + name.len() + 1).next_multiple_of(8);
    if len > buf.len() {
        return None;
    }
    buf[..len].fill(0);
    put64(buf, 0, ino);
    put64(buf, 8, off);
    buf[16..18].copy_from_slice(&(len as u16).to_le_bytes());
    buf[18] = match kind {
        Kind::File => 8,
        Kind::Dir => 4,
        Kind::Char => 2,
        Kind::Fifo => 1,
        Kind::Socket => 12,
        Kind::Link => 10,
    };
    buf[19..19 + name.len()].copy_from_slice(name);
    Some(len)
}

macro_rules! release {
    () => {
        "6.1.0-arcane"
    };
}
macro_rules! version {
    () => {
        "#1 arcane M17"
    };
}
/// What `/proc` says of `uname`'s words, each a line.
pub const RELEASE_LINE: &str = concat!(release!(), "\n");
pub const VERSION_NAME_LINE: &str = concat!(version!(), "\n");
pub const VERSION_LINE: &str = concat!("Linux version ", release!(), " (arcane@arcane) (rustc) ", version!(), "\n");

/// `struct utsname`.
pub fn uname() -> [u8; 390] {
    let mut b = [0u8; 390];
    let fields: [&[u8]; 6] = [b"Linux", b"arcane", release!().as_bytes(), version!().as_bytes(), b"x86_64", b"(none)"];
    for (i, f) in fields.iter().enumerate() {
        b[i * 65..i * 65 + f.len()].copy_from_slice(f);
    }
    b
}

/// `struct winsize`.
pub fn winsize(rows: u16, cols: u16) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[0..2].copy_from_slice(&rows.to_le_bytes());
    b[2..4].copy_from_slice(&cols.to_le_bytes());
    b
}

/// `struct timespec`.
pub fn timespec(ns: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    put64(&mut b, 0, ns / 1_000_000_000);
    put64(&mut b, 8, ns % 1_000_000_000);
    b
}

/// Reads a `struct timespec` as nanoseconds; `None` if it is not valid.
pub fn read_timespec(b: &[u8; 16]) -> Option<u64> {
    let s = i64::from_le_bytes(b[0..8].try_into().unwrap());
    let ns = i64::from_le_bytes(b[8..16].try_into().unwrap());
    if s < 0 || !(0..1_000_000_000).contains(&ns) {
        return None;
    }
    (s as u64).checked_mul(1_000_000_000)?.checked_add(ns as u64)
}

/// `struct sysinfo`.
pub fn sysinfo(uptime_s: u64, total: u64, free: u64, procs: u16) -> [u8; 112] {
    let mut b = [0u8; 112];
    put64(&mut b, 0, uptime_s);
    put64(&mut b, 32, total);
    put64(&mut b, 40, free);
    b[80..82].copy_from_slice(&procs.to_le_bytes());
    put32(&mut b, 104, 1);
    b
}
