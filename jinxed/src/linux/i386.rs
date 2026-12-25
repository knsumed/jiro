//! i386 (32-bit) Linux programs: their system call numbers, the structures
//! whose layout differs from x86_64's, the segment their thread data lives
//! in (`set_thread_area`), and their signal frames. jinxed runs them in
//! compatibility mode; they call it with `int 0x80` (number in eax,
//! arguments in ebx, ecx, edx, esi, edi, ebp).
//!
//! Most calls take the same arguments as on x86_64 under another number:
//! `call` gives that number. The others jinxed translates itself (`Own`).

use crate::xstate;

use super::signal::{Action, AltStack, Context, Fault, Place, EFLAGS, RAX, RBP, RBX, RCX, RDI, RDX, RIP, RSI, RSP, SS_DISABLE, UNBLOCKABLE};

/// What an i386 call is to jinxed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// The x86_64 call with this number, the same arguments.
    Same(u64),
    /// Translated by jinxed (its structures or arguments differ).
    Own,
}

// i386 numbers jinxed translates itself.
pub const EXIT: u32 = 1;
pub const WAITPID: u32 = 7;
pub const TIME: u32 = 13;
pub const LSEEK: u32 = 19;
pub const OLD_MMAP: u32 = 90;
pub const SOCKETCALL: u32 = 102;
pub const SETITIMER: u32 = 104;
pub const GETITIMER: u32 = 105;
pub const WAIT4: u32 = 114;
pub const SIGRETURN: u32 = 119;
pub const CLONE: u32 = 120;
pub const LLSEEK: u32 = 140;
pub const NEWSELECT: u32 = 142;
pub const READV: u32 = 145;
pub const WRITEV: u32 = 146;
pub const NANOSLEEP: u32 = 162;
pub const RT_SIGRETURN: u32 = 173;
pub const RT_SIGACTION: u32 = 174;
pub const RT_SIGTIMEDWAIT: u32 = 177;
pub const PREAD64: u32 = 180;
pub const PWRITE64: u32 = 181;
pub const SIGALTSTACK: u32 = 186;
pub const UGETRLIMIT: u32 = 191;
pub const MMAP2: u32 = 192;
pub const TRUNCATE64: u32 = 193;
pub const FTRUNCATE64: u32 = 194;
pub const STAT64: u32 = 195;
pub const LSTAT64: u32 = 196;
pub const FSTAT64: u32 = 197;
pub const FUTEX: u32 = 240;
pub const SET_THREAD_AREA: u32 = 243;
pub const GET_THREAD_AREA: u32 = 244;
pub const FADVISE64: u32 = 250;
pub const CLOCK_GETTIME: u32 = 265;
pub const CLOCK_GETRES: u32 = 266;
pub const CLOCK_NANOSLEEP: u32 = 267;
pub const FSTATAT64: u32 = 300;
pub const PPOLL: u32 = 309;
pub const SENDMSG: u32 = 370;
pub const RECVMSG: u32 = 372;
pub const ARCH_PRCTL: u32 = 384;
pub const CLONE3: u32 = 435;
pub const EXECVE: u32 = 11;
pub const GETTIMEOFDAY: u32 = 78;
pub const IOCTL: u32 = 54;

/// The i386 call `n`: `None` if jinxed does not know it.
pub fn call(n: u32) -> Option<Call> {
    use Call::{Own, Same};
    Some(match n {
        EXIT | WAITPID | TIME | LSEEK | OLD_MMAP | SOCKETCALL | SETITIMER | GETITIMER | WAIT4 | SIGRETURN | CLONE | LLSEEK | NEWSELECT | READV | WRITEV
        | NANOSLEEP | RT_SIGRETURN | RT_SIGACTION | RT_SIGTIMEDWAIT | PREAD64 | PWRITE64 | SIGALTSTACK | UGETRLIMIT | MMAP2 | TRUNCATE64
        | FTRUNCATE64 | STAT64 | LSTAT64 | FSTAT64 | FUTEX | SET_THREAD_AREA | GET_THREAD_AREA | FADVISE64 | CLOCK_GETTIME | CLOCK_GETRES
        | CLOCK_NANOSLEEP | FSTATAT64 | PPOLL | SENDMSG | RECVMSG | ARCH_PRCTL | CLONE3 | EXECVE | GETTIMEOFDAY | IOCTL => Own,
        2 => Same(57),    // fork
        3 => Same(0),     // read
        4 => Same(1),     // write
        5 => Same(2),     // open
        6 => Same(3),     // close
        8 => Same(85),    // creat
        9 => Same(86),    // link
        10 => Same(87),   // unlink
        12 => Same(80),   // chdir
        14 => Same(133),  // mknod
        15 => Same(90),   // chmod
        20 => Same(39),   // getpid
        29 => Same(34),   // pause
        33 => Same(21),   // access
        36 => Same(162),  // sync
        37 => Same(62),   // kill
        38 => Same(82),   // rename
        39 => Same(83),   // mkdir
        40 => Same(84),   // rmdir
        41 => Same(32),   // dup
        42 => Same(22),   // pipe
        45 => Same(12),   // brk
        55 => Same(72),   // fcntl
        57 => Same(109),  // setpgid
        60 => Same(95),   // umask
        63 => Same(33),   // dup2
        64 => Same(110),  // getppid
        65 => Same(111),  // getpgrp
        66 => Same(112),  // setsid
        83 => Same(88),   // symlink
        92 => Same(76),   // truncate
        93 => Same(77),   // ftruncate
        85 => Same(89),   // readlink
        91 => Same(11),   // munmap
        94 => Same(91),   // fchmod
        96 => Same(140),  // getpriority
        97 => Same(141),  // setpriority
        118 => Same(74),  // fsync
        122 => Same(63),  // uname
        125 => Same(10),  // mprotect
        132 => Same(121), // getpgid
        133 => Same(81),  // fchdir
        136 => Same(135), // personality
        143 => Same(73),  // flock
        144 => Same(26),  // msync
        147 => Same(124), // getsid
        148 => Same(75),  // fdatasync
        150 => Same(149), // mlock
        151 => Same(150), // munlock
        152 => Same(151), // mlockall
        153 => Same(152), // munlockall
        154 => Same(142), // sched_setparam
        155 => Same(143), // sched_getparam
        156 => Same(144), // sched_setscheduler
        157 => Same(145), // sched_getscheduler
        158 => Same(24),  // sched_yield
        159 => Same(146), // sched_get_priority_max
        160 => Same(147), // sched_get_priority_min
        163 => Same(25),  // mremap
        168 => Same(7),   // poll
        172 => Same(157), // prctl
        175 => Same(14),  // rt_sigprocmask
        176 => Same(127), // rt_sigpending
        179 => Same(130), // rt_sigsuspend
        183 => Same(79),  // getcwd
        184 => Same(125), // capget
        185 => Same(126), // capset
        190 => Same(58),  // vfork
        198 => Same(94),  // lchown32
        199 => Same(102), // getuid32
        200 => Same(104), // getgid32
        201 => Same(107), // geteuid32
        202 => Same(108), // getegid32
        203 => Same(113), // setreuid32
        204 => Same(114), // setregid32
        205 => Same(115), // getgroups32
        206 => Same(116), // setgroups32
        207 => Same(93),  // fchown32
        208 => Same(117), // setresuid32
        209 => Same(118), // getresuid32
        210 => Same(119), // setresgid32
        211 => Same(120), // getresgid32
        212 => Same(92),  // chown32
        213 => Same(105), // setuid32
        214 => Same(106), // setgid32
        215 => Same(122), // setfsuid32
        216 => Same(123), // setfsgid32
        219 => Same(28),  // madvise
        218 => Same(27),  // mincore
        220 => Same(217), // getdents64
        221 => Same(72),  // fcntl64
        224 => Same(186), // gettid
        238 => Same(200), // tkill
        239 => Same(40),  // sendfile64
        241 => Same(203), // sched_setaffinity
        242 => Same(204), // sched_getaffinity
        252 => Same(231), // exit_group
        254 => Same(213), // epoll_create
        255 => Same(233), // epoll_ctl (the same packed epoll_event)
        256 => Same(232), // epoll_wait
        258 => Same(218), // set_tid_address
        270 => Same(234), // tgkill
        289 => Same(251), // ioprio_set
        290 => Same(252), // ioprio_get
        291 => Same(253), // inotify_init
        292 => Same(254), // inotify_add_watch
        293 => Same(255), // inotify_rm_watch
        295 => Same(257), // openat
        296 => Same(258), // mkdirat
        297 => Same(259), // mknodat
        298 => Same(260), // fchownat
        301 => Same(263), // unlinkat
        302 => Same(264), // renameat
        303 => Same(265), // linkat
        304 => Same(266), // symlinkat
        305 => Same(267), // readlinkat
        306 => Same(268), // fchmodat
        307 => Same(269), // faccessat
        311 => Same(273), // set_robust_list
        313 => Same(275), // splice
        315 => Same(276), // tee
        318 => Same(309), // getcpu
        319 => Same(281), // epoll_pwait
        321 => Same(282), // signalfd
        322 => Same(283), // timerfd_create
        323 => Same(284), // eventfd
        327 => Same(289), // signalfd4
        328 => Same(290), // eventfd2
        329 => Same(291), // epoll_create1
        330 => Same(292), // dup3
        331 => Same(293), // pipe2
        332 => Same(294), // inotify_init1
        340 => Same(302), // prlimit64 (64-bit limits)
        344 => Same(306), // syncfs
        351 => Same(314), // sched_setattr
        352 => Same(315), // sched_getattr
        353 => Same(316), // renameat2
        355 => Same(318), // getrandom
        356 => Same(319), // memfd_create
        358 => Same(322), // execveat
        359 => Same(41),  // socket
        360 => Same(53),  // socketpair
        361 => Same(49),  // bind
        362 => Same(42),  // connect
        363 => Same(50),  // listen
        364 => Same(288), // accept4
        365 => Same(55),  // getsockopt
        366 => Same(54),  // setsockopt
        367 => Same(51),  // getsockname
        368 => Same(52),  // getpeername
        369 => Same(44),  // sendto
        371 => Same(45),  // recvfrom
        373 => Same(48),  // shutdown
        375 => Same(324), // membarrier
        376 => Same(325), // mlock2
        377 => Same(326), // copy_file_range
        383 => Same(332), // statx (one layout)
        386 => Same(334), // rseq
        // The calls with 64-bit times have x86_64's structures.
        403 => Same(228), // clock_gettime64
        406 => Same(229), // clock_getres_time64
        407 => Same(230), // clock_nanosleep_time64
        410 => Same(287), // timerfd_gettime64
        411 => Same(286), // timerfd_settime64
        412 => Same(280), // utimensat_time64
        414 => Same(271), // ppoll_time64
        421 => Same(128), // rt_sigtimedwait_time64
        422 => Same(202), // futex_time64
        423 => Same(148), // sched_rr_get_interval_time64
        434 => Same(434), // pidfd_open
        436 => Same(436), // close_range
        437 => Same(437), // openat2
        438 => Same(438), // pidfd_getfd
        439 => Same(439), // faccessat2
        441 => Same(441), // epoll_pwait2
        452 => Same(452), // fchmodat2
        _ => return None,
    })
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// An x86_64 `struct stat` (144 bytes) as i386's `struct stat64` (96).
pub fn stat64(x: &[u8]) -> [u8; 96] {
    let mut o = [0u8; 96];
    let ino = u64_at(x, 8);
    put64(&mut o, 0, u64_at(x, 0)); // dev
    put32(&mut o, 12, ino as u32); // __st_ino
    put32(&mut o, 16, u32_at(x, 24)); // mode
    put32(&mut o, 20, u64_at(x, 16) as u32); // nlink
    put32(&mut o, 24, u32_at(x, 28)); // uid
    put32(&mut o, 28, u32_at(x, 32)); // gid
    put64(&mut o, 32, u64_at(x, 40)); // rdev
    put64(&mut o, 44, u64_at(x, 48)); // size
    put32(&mut o, 52, u64_at(x, 56) as u32); // blksize
    put64(&mut o, 56, u64_at(x, 64)); // blocks
    for k in 0..3 {
        put32(&mut o, 64 + k * 8, u64_at(x, 72 + k * 16) as u32); // time
        put32(&mut o, 68 + k * 8, u64_at(x, 80 + k * 16) as u32); // ns
    }
    put64(&mut o, 88, ino);
    o
}

/// A 32-bit `timespec` (or `timeval`): seconds, then ns (or µs), signed.
pub fn read_pair32(b: &[u8]) -> (i64, i64) {
    (u32_at(b, 0) as i32 as i64, u32_at(b, 4) as i32 as i64)
}

/// The same as x86_64's 16-byte structure.
pub fn widen_pair(b: &[u8]) -> [u8; 16] {
    let (s, n) = read_pair32(b);
    let mut o = [0u8; 16];
    put64(&mut o, 0, s as u64);
    put64(&mut o, 8, n as u64);
    o
}

/// x86_64's 16-byte `timespec`/`timeval` as 32 bits (seconds past 2038
/// wrap, as they do on i386).
pub fn narrow_pair(b: &[u8]) -> [u8; 8] {
    let mut o = [0u8; 8];
    put32(&mut o, 0, u64_at(b, 0) as u32);
    put32(&mut o, 4, u64_at(b, 8) as u32);
    o
}

/// i386's `struct sigaction` (handler, flags, restorer, mask: 20 bytes).
pub const ACTION_SIZE: usize = 20;

pub fn action_from(b: &[u8]) -> Action {
    Action { handler: u32_at(b, 0) as u64, flags: u32_at(b, 4) as u64, restorer: u32_at(b, 8) as u64, mask: u64_at(b, 12) & !UNBLOCKABLE }
}

pub fn action_bytes(a: &Action) -> [u8; ACTION_SIZE] {
    let mut o = [0u8; ACTION_SIZE];
    put32(&mut o, 0, a.handler as u32);
    put32(&mut o, 4, a.flags as u32);
    put32(&mut o, 8, a.restorer as u32);
    put64(&mut o, 12, a.mask);
    o
}

/// i386's `stack_t` (sp, flags, size: 12 bytes) as x86_64's (24), and back.
pub fn stack_widen(b: &[u8]) -> [u8; 24] {
    let mut o = [0u8; 24];
    put64(&mut o, 0, u32_at(b, 0) as u64);
    put32(&mut o, 8, u32_at(b, 4));
    put64(&mut o, 16, u32_at(b, 8) as u64);
    o
}

pub fn stack_narrow(b: &[u8]) -> [u8; 12] {
    let mut o = [0u8; 12];
    put32(&mut o, 0, u64_at(b, 0) as u32);
    put32(&mut o, 4, u32_at(b, 8));
    put32(&mut o, 8, u64_at(b, 16) as u32);
    o
}

/// An array of i386 `iovec`s (pointer, length: 8 bytes each) as x86_64's
/// (16 each): `out` gets `b.len() * 2` bytes.
pub fn iovecs(b: &[u8], out: &mut [u8]) {
    for (i, v) in b.chunks_exact(8).enumerate() {
        put64(out, i * 16, u32_at(v, 0) as u64);
        put64(out, i * 16 + 8, u32_at(v, 4) as u64);
    }
}

/// `struct rlimit` with 32-bit values (RLIM_INFINITY above 4 GiB).
pub fn rlimit32(x: &[u8]) -> [u8; 8] {
    let mut o = [0u8; 8];
    for k in 0..2 {
        put32(&mut o, k * 4, u64_at(x, k * 8).min(u32::MAX as u64) as u32);
    }
    o
}

/// The GDT entry jinxed gives a thread's data (`set_thread_area`): where
/// i386 programs keep their thread data, read through GS.
pub const TLS_ENTRY: u32 = 8;
/// The selector a program loads in GS for it (ring 3).
pub const TLS_SELECTOR: u16 = (TLS_ENTRY as u16) << 3 | 3;

/// What `set_thread_area` reads (`struct user_desc`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserDesc {
    pub entry: u32,
    pub base: u32,
    pub limit: u32,
    pub flags: u32,
}

const SEG_32BIT: u32 = 1;
const CONTENTS: u32 = 3 << 1;
const READ_EXEC_ONLY: u32 = 1 << 3;
const LIMIT_IN_PAGES: u32 = 1 << 4;
const SEG_NOT_PRESENT: u32 = 1 << 5;
const USEABLE: u32 = 1 << 6;
const LM: u32 = 1 << 7;

impl UserDesc {
    pub const SIZE: usize = 16;

    pub fn from_bytes(b: &[u8]) -> UserDesc {
        UserDesc { entry: u32_at(b, 0), base: u32_at(b, 4), limit: u32_at(b, 8), flags: u32_at(b, 12) }
    }

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut o = [0u8; 16];
        for (k, v) in [self.entry, self.base, self.limit, self.flags].into_iter().enumerate() {
            put32(&mut o, k * 4, v);
        }
        o
    }

    /// An empty entry (Linux: "not present" and read-exec-only, or all
    /// zero): it clears the thread's data segment.
    pub fn is_empty(&self) -> bool {
        self.flags & SEG_NOT_PRESENT != 0 && self.flags & READ_EXEC_ONLY != 0 || (self.base == 0 && self.limit == 0 && self.flags & !(SEG_NOT_PRESENT | READ_EXEC_ONLY) == 0)
    }

    /// What `get_thread_area` gives for entry `entry` holding `d` (a
    /// descriptor `descriptor` made, or 0).
    pub fn of_descriptor(entry: u32, d: u64) -> UserDesc {
        if d == 0 {
            return UserDesc { entry, base: 0, limit: 0, flags: SEG_NOT_PRESENT | READ_EXEC_ONLY };
        }
        let base = ((d >> 16) & 0xFF_FFFF | (d >> 56) << 24) as u32;
        let limit = ((d & 0xFFFF) | ((d >> 48) & 0xF) << 16) as u32;
        let (access, f) = ((d >> 40) as u32 & 0xFF, (d >> 52) as u32 & 0xF);
        let mut flags = 0;
        flags |= if f & 0x4 != 0 { SEG_32BIT } else { 0 };
        flags |= if access & 0x4 != 0 { 1 << 1 } else { 0 };
        flags |= if access & 0x2 == 0 { READ_EXEC_ONLY } else { 0 };
        flags |= if f & 0x8 != 0 { LIMIT_IN_PAGES } else { 0 };
        flags |= if f & 0x1 != 0 { USEABLE } else { 0 };
        UserDesc { entry, base, limit, flags }
    }

    /// The GDT descriptor: a ring 3 data segment (never code, never a
    /// 64-bit one). `None` if it asks for something else.
    pub fn descriptor(&self) -> Option<u64> {
        if self.is_empty() {
            return Some(0);
        }
        // Data only (contents 0: grows up, 1: grows down); no long mode;
        // 32-bit (a 16-bit stack segment would let iretq leave jinxed's
        // stack pointer in the high half of esp, as Linux refuses too).
        if self.flags & CONTENTS > 1 << 1 || self.flags & LM != 0 || self.flags & SEG_NOT_PRESENT != 0 || self.flags & SEG_32BIT == 0 {
            return None;
        }
        let (base, limit) = (self.base as u64, self.limit as u64 & 0xF_FFFF);
        // Present, ring 3, code/data, data (+expand-down, +writable), accessed.
        let kind = 0x1 | (if self.flags & READ_EXEC_ONLY == 0 { 0x2 } else { 0 }) | (if self.flags & CONTENTS != 0 { 0x4 } else { 0 });
        let access = 0x80 | 0x60 | 0x10 | kind;
        let flags = (if self.flags & LIMIT_IN_PAGES != 0 { 0x8 } else { 0 }) | (if self.flags & SEG_32BIT != 0 { 0x4 } else { 0 }) | (if self.flags & USEABLE != 0 { 0x1 } else { 0 });
        Some((limit & 0xFFFF) | (base & 0xFF_FFFF) << 16 | (access as u64) << 40 | (limit >> 16) << 48 | (flags as u64) << 52 | (base >> 24) << 56)
    }
}

// Signal frames of i386 programs (`struct rt_sigframe_ia32` and, without
// SA_SIGINFO, `struct sigframe_ia32`), as Linux writes them.

/// `struct sigcontext_32` fields (byte offsets).
/// gs, fs, es, ds come first, four bytes each.
const SC_GS: usize = 0;
const SC_REGS: usize = 16; // edi esi ebp esp ebx edx ecx eax
const SC_TRAPNO: usize = 48;
const SC_ERR: usize = 52;
const SC_EIP: usize = 56;
const SC_CS: usize = 60;
const SC_EFLAGS: usize = 64;
const SC_ESP_AT_SIGNAL: usize = 68;
const SC_SS: usize = 72;
const SC_FPSTATE: usize = 76;
const SC_OLDMASK: usize = 80;
const SC_CR2: usize = 84;
const SC_SIZE: usize = 88;
/// The order of the eight registers in a sigcontext.
const SC_ORDER: [usize; 8] = [RDI, RSI, RBP, RSP, RBX, RDX, RCX, RAX];

/// rt frame: pretcode, sig, pinfo, puc, siginfo, ucontext, retcode.
const RT_INFO: usize = 16;
const RT_UC: usize = 144;
const UC_STACK: usize = 8;
const UC_MCONTEXT: usize = 20;
const UC_SIGMASK: usize = 108;
const RT_RETCODE: usize = RT_UC + 116;
const RT_SIZE: usize = RT_RETCODE + 8;
/// Plain frame: pretcode, sig, sigcontext, an unused FPU area, the high
/// half of the mask, retcode.
const PLAIN_SC: usize = 8;
const PLAIN_EXTRAMASK: usize = PLAIN_SC + SC_SIZE + 624;
const PLAIN_RETCODE: usize = PLAIN_EXTRAMASK + 4;
const PLAIN_SIZE: usize = PLAIN_RETCODE + 8;
/// The FPU state: `struct _fpstate_32`'s own bytes, then what `xstate::write`
/// writes, 64-aligned.
pub const FP32_FXSAVE: u64 = 112;
/// The most a frame takes without the latter.
pub const FRAME_MAX: u64 = PLAIN_SIZE as u64 + FP32_FXSAVE;

/// Where a frame goes for a thread at `esp` (or on its alternate stack
/// `alt`): with SA_SIGINFO (`rt`) or not, and `fp_size` bytes of FPU state after
/// byte 112 (`xstate::frame_size`). `None` if that wraps, or is more than `alt`
/// has.
pub fn place(esp: u64, alt: Option<&AltStack>, rt: bool, fp_size: u64) -> Option<Place> {
    let top = match alt {
        Some(a) => a.sp.checked_add(a.size)?,
        None => esp,
    };
    let end = (top.checked_sub(fp_size)? & !63) + fp_size;
    let fp = (end - fp_size).checked_sub(FP32_FXSAVE)?;
    let size = if rt { RT_SIZE } else { PLAIN_SIZE } as u64;
    // As after a call: esp + 4 is a multiple of 16 when the handler starts.
    let frame = ((fp.checked_sub(size)? + 4) & !15).checked_sub(4)?;
    (end <= 1 << 32 && alt.is_none_or(|a| frame >= a.sp)).then_some(Place { frame, fp, len: end - frame })
}

/// The registers, segments and fault details as a sigcontext.
fn write_sc(o: &mut [u8], ctx: &Context, f: &Fault, segs: [u16; 4], fp: u64, mask: u64) {
    for (k, s) in segs.iter().enumerate() {
        put32(o, SC_GS + k * 4, *s as u32);
    }
    for (k, r) in SC_ORDER.iter().enumerate() {
        put32(o, SC_REGS + k * 4, ctx.gregs[*r] as u32);
    }
    put32(o, SC_TRAPNO, f.trapno as u32);
    put32(o, SC_ERR, f.error as u32);
    put32(o, SC_EIP, ctx.gregs[RIP] as u32);
    put32(o, SC_CS, ctx.cs as u32);
    put32(o, SC_EFLAGS, ctx.gregs[EFLAGS] as u32);
    put32(o, SC_ESP_AT_SIGNAL, ctx.gregs[RSP] as u32);
    put32(o, SC_SS, ctx.ss as u32);
    put32(o, SC_FPSTATE, fp as u32);
    put32(o, SC_OLDMASK, mask as u32);
    put32(o, SC_CR2, f.cr2 as u32);
}

/// Writes the frame (the `p.len` bytes from `p.frame`) into `out`. `segs`:
/// gs, fs, es, ds as the thread has them.
#[allow(clippy::too_many_arguments)]
pub fn write_frame(out: &mut [u8], p: &Place, rt: bool, ctx: &Context, f: &Fault, action: &Action, mask: u64, alt: &AltStack, fx: &[u8], features: u64, segs: [u16; 4]) {
    out.fill(0);
    put32(out, 0, action.restorer as u32);
    put32(out, 4, f.sig);
    let fp = (p.fp - p.frame) as usize;
    if rt {
        put32(out, 8, (p.frame + RT_INFO as u64) as u32);
        put32(out, 12, (p.frame + RT_UC as u64) as u32);
        // compat siginfo: signo, errno, code, then the union at 12.
        put32(out, RT_INFO, f.sig);
        put32(out, RT_INFO + 4, f.errno as u32);
        put32(out, RT_INFO + 8, f.code as u32);
        put64(out, RT_INFO + 12, f.addr);
        put32(out, RT_INFO + 20, f.status as u32);
        let st = alt.to_bytes(ctx.gregs[RSP]);
        out[RT_UC + UC_STACK..RT_UC + UC_STACK + 12].copy_from_slice(&stack_narrow(&st));
        write_sc(&mut out[RT_UC + UC_MCONTEXT..], ctx, f, segs, p.fp, mask);
        put64(out, RT_UC + UC_SIGMASK, mask);
        // movl $173, %eax; int $0x80 (the restorer is what runs).
        out[RT_RETCODE..RT_RETCODE + 7].copy_from_slice(&[0xb8, 173, 0, 0, 0, 0xcd, 0x80]);
    } else {
        write_sc(&mut out[PLAIN_SC..], ctx, f, segs, p.fp, mask);
        put32(out, PLAIN_EXTRAMASK, (mask >> 32) as u32);
        // popl %eax; movl $119, %eax; int $0x80
        out[PLAIN_RETCODE..PLAIN_RETCODE + 8].copy_from_slice(&[0x58, 0xb8, 119, 0, 0, 0, 0xcd, 0x80]);
    }
    // `struct _fpstate_32`: control and status words, the FXSR magic (0),
    // then what the CPU saved.
    out[fp..fp + 2].copy_from_slice(&fx[0..2]);
    out[fp + 4..fp + 6].copy_from_slice(&fx[2..4]);
    xstate::write(&mut out[fp + FP32_FXSAVE as usize..], fx, features, FP32_FXSAVE as usize);
}

/// The registers the handler starts with (`None` if it is above 4 GiB).
pub fn enter(ctx: &Context, p: &Place, sig: u32, action: &Action, rt: bool) -> Option<Context> {
    if action.handler > u32::MAX as u64 || action.handler == 0 {
        return None;
    }
    let mut c = *ctx;
    c.gregs[RIP] = action.handler;
    c.gregs[RSP] = p.frame;
    c.gregs[RAX] = sig as u64;
    (c.gregs[RDX], c.gregs[RCX]) = if rt { (p.frame + RT_INFO as u64, p.frame + RT_UC as u64) } else { (0, 0) };
    // Off: trap (TF), direction (DF) and resume (RF), as Linux.
    c.gregs[EFLAGS] &= !(0x100 | 0x400 | 0x1_0000);
    Some(c)
}

/// Bytes `restore` reads: from the frame's start (the thread's esp less 4
/// for `rt_sigreturn`, less 8 for `sigreturn`).
pub fn frame_size(rt: bool) -> u64 {
    (if rt { RT_SIZE } else { PLAIN_SIZE }) as u64
}

/// The flags a program may set through sigreturn (as x86_64).
const USER_FLAGS: u64 = 0x5_0DD5;
const IF: u64 = 0x200;

/// What sigreturn takes back from `frame`: the registers (segments, system
/// flags and r8-r15 kept from `now`), the mask, where the FPU state is.
pub fn restore(frame: &[u8], now: &Context, rt: bool) -> (Context, u64, u64) {
    let sc = if rt { RT_UC + UC_MCONTEXT } else { PLAIN_SC };
    let sc = &frame[sc..sc + SC_SIZE];
    let mut c = *now;
    for (k, r) in SC_ORDER.iter().enumerate() {
        c.gregs[*r] = u32_at(sc, SC_REGS + k * 4) as u64;
    }
    c.gregs[RIP] = u32_at(sc, SC_EIP) as u64;
    c.gregs[EFLAGS] = (u32_at(sc, SC_EFLAGS) as u64 & USER_FLAGS) | (now.gregs[EFLAGS] & !USER_FLAGS) | IF;
    let mask = if rt { u64_at(frame, RT_UC + UC_SIGMASK) } else { u32_at(sc, SC_OLDMASK) as u64 | (u32_at(frame, PLAIN_EXTRAMASK) as u64) << 32 };
    (c, mask & !UNBLOCKABLE, u32_at(sc, SC_FPSTATE) as u64)
}

/// The alternate stack an i386 program asked for is all below 4 GiB.
pub fn alt_fits(a: &AltStack) -> bool {
    a.flags & SS_DISABLE != 0 || a.sp.checked_add(a.size).is_some_and(|e| e <= 1 << 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::signal::{bit, SA_RESTORER, SA_SIGINFO};

    #[test]
    fn calls_map_to_x86_64_or_are_translated() {
        assert_eq!(call(4), Some(Call::Same(1)), "write");
        assert_eq!(call(295), Some(Call::Same(257)), "openat");
        assert_eq!(call(383), Some(Call::Same(332)), "statx");
        assert_eq!(call(403), Some(Call::Same(228)), "clock_gettime64");
        assert_eq!(call(252), Some(Call::Same(231)), "exit_group");
        assert_eq!(call(195), Some(Call::Own), "stat64");
        assert_eq!(call(243), Some(Call::Own), "set_thread_area");
        assert_eq!(call(120), Some(Call::Own), "clone: tls is a user_desc");
        assert_eq!(call(11), Some(Call::Own), "execve: 4-byte pointers");
        assert_eq!(call(0), None, "restart_syscall");
        assert_eq!(call(9999), None);
    }

    #[test]
    fn stat64_keeps_what_programs_read() {
        let mut x = [0u8; 144];
        put64(&mut x, 0, 0x801);
        put64(&mut x, 8, 0x1_2345_6789);
        put64(&mut x, 16, 2);
        put32(&mut x, 24, 0o100644);
        put32(&mut x, 28, 1000);
        put32(&mut x, 32, 1001);
        put64(&mut x, 48, 5_000_000_000);
        put64(&mut x, 56, 4096);
        put64(&mut x, 64, 9_765_632);
        put64(&mut x, 88, 1_700_000_000);
        put64(&mut x, 96, 123);
        let o = stat64(&x);
        assert_eq!(u64_at(&o, 0), 0x801);
        assert_eq!(u32_at(&o, 12), 0x2345_6789);
        assert_eq!(u32_at(&o, 16), 0o100644);
        assert_eq!(u32_at(&o, 20), 2);
        assert_eq!((u32_at(&o, 24), u32_at(&o, 28)), (1000, 1001));
        assert_eq!(u64_at(&o, 44), 5_000_000_000, "64-bit size");
        assert_eq!(u32_at(&o, 52), 4096);
        assert_eq!(u64_at(&o, 56), 9_765_632);
        assert_eq!((u32_at(&o, 72), u32_at(&o, 76)), (1_700_000_000, 123), "mtime");
        assert_eq!(u64_at(&o, 88), 0x1_2345_6789, "the whole inode at the end");
    }

    #[test]
    fn times_widen_signed_and_narrow() {
        let mut b = [0u8; 8];
        put32(&mut b, 0, (-5i32) as u32);
        put32(&mut b, 4, 999_999_999);
        let w = widen_pair(&b);
        assert_eq!(u64_at(&w, 0) as i64, -5);
        assert_eq!(u64_at(&w, 8), 999_999_999);
        assert_eq!(narrow_pair(&w), b);
    }

    #[test]
    fn actions_and_stacks_read_as_i386_writes_them() {
        let a = Action { handler: 0x5655_1000, flags: SA_SIGINFO | SA_RESTORER, restorer: 0xf7f0_0010, mask: bit(10) | bit(9) };
        let b = action_bytes(&a);
        let back = action_from(&b);
        assert_eq!(back.handler, a.handler);
        assert_eq!(back.mask, bit(10), "SIGKILL never masked");
        let mut s = [0u8; 12];
        put32(&mut s, 0, 0x6000_0000);
        put32(&mut s, 4, 0);
        put32(&mut s, 8, 0x4000);
        let w = stack_widen(&s);
        assert_eq!((u64_at(&w, 0), u64_at(&w, 16)), (0x6000_0000, 0x4000));
        assert_eq!(stack_narrow(&w), s);
        let mut iov = [0u8; 16];
        put32(&mut iov, 0, 0x5000_0000);
        put32(&mut iov, 4, 12);
        put32(&mut iov, 8, 0xffff_0000);
        put32(&mut iov, 12, 3);
        let mut out = [0u8; 32];
        iovecs(&iov, &mut out);
        assert_eq!((u64_at(&out, 0), u64_at(&out, 8), u64_at(&out, 16), u64_at(&out, 24)), (0x5000_0000, 12, 0xffff_0000, 3));
        let mut r = [0u8; 16];
        put64(&mut r, 0, 8 << 20);
        put64(&mut r, 8, u64::MAX);
        let r32 = rlimit32(&r);
        assert_eq!((u32_at(&r32, 0), u32_at(&r32, 4)), (8 << 20, u32::MAX));
    }

    #[test]
    fn thread_areas_become_ring3_data_segments_only() {
        // What glibc asks: 32-bit, limit in pages, useable.
        let glibc = UserDesc { entry: u32::MAX, base: 0x5655_8380, limit: 0xfffff, flags: SEG_32BIT | LIMIT_IN_PAGES | USEABLE };
        let d = glibc.descriptor().unwrap();
        assert_eq!(d & 0xFFFF, 0xFFFF);
        assert_eq!((d >> 16) & 0xFF_FFFF | ((d >> 56) & 0xFF) << 24, 0x5655_8380, "base");
        assert_eq!((d >> 40) & 0xFF, 0xF3, "present, ring 3, data, writable, accessed");
        assert_eq!((d >> 52) & 0xF, 0xD, "4 KiB pages, 32-bit, available");
        assert_eq!(UserDesc::from_bytes(&glibc.to_bytes()), glibc);
        // Code, or a 64-bit segment: refused.
        assert_eq!(UserDesc { flags: SEG_32BIT | (2 << 1), ..glibc }.descriptor(), None);
        assert_eq!(UserDesc { flags: SEG_32BIT | LM, ..glibc }.descriptor(), None);
        // A 16-bit segment (its stack would show jinxed's high esp bits).
        assert_eq!(UserDesc { flags: LIMIT_IN_PAGES, ..glibc }.descriptor(), None);
        // Empty: cleared.
        let empty = UserDesc { entry: 8, base: 0, limit: 0, flags: READ_EXEC_ONLY | SEG_NOT_PRESENT };
        assert_eq!(empty.descriptor(), Some(0));
        assert_eq!(TLS_SELECTOR, 0x43);
    }

    fn ctx() -> Context {
        let mut c = Context { gregs: [0; 18], cs: 0x3b, ss: 0x1b };
        for (i, g) in c.gregs.iter_mut().enumerate() {
            *g = 0x1000 + i as u64;
        }
        c.gregs[RSP] = 0xffdf_e123;
        c.gregs[RIP] = 0x5655_1234;
        c.gregs[EFLAGS] = 0x202 | 0x400;
        c
    }

    #[test]
    fn frames_give_back_what_they_saved() {
        let a = Action { handler: 0x5655_2000, flags: SA_SIGINFO | SA_RESTORER, restorer: 0xf7f0_0010, mask: 0 };
        let f = Fault { sig: 10, code: 0, addr: 77 | 1000 << 32, trapno: 0, error: 0, cr2: 0, status: 0, errno: 0 };
        let fx = [0x5a; 512];
        for rt in [true, false] {
            let c = ctx();
            let p = place(c.gregs[RSP], None, rt, 512).unwrap();
            assert_eq!((p.frame + 4) % 16, 0, "aligned as after a call");
            assert!(p.frame + p.len <= c.gregs[RSP]);
            assert_eq!((p.fp + FP32_FXSAVE) % 64, 0);
            let mut out = vec![0u8; p.len as usize];
            let mask = bit(12) | bit(40);
            write_frame(&mut out, &p, rt, &c, &f, &a, mask, &AltStack::OFF, &fx, 0, [0x43, 0, 0x1b, 0x1b]);
            assert_eq!(u32_at(&out, 0), 0xf7f0_0010, "returns to the restorer");
            assert_eq!(u32_at(&out, 4), 10);
            let fpo = (p.fp - p.frame) as usize;
            assert_eq!(&out[fpo + 112..fpo + 624], &fx[..]);
            let start = enter(&c, &p, 10, &a, rt).unwrap();
            assert_eq!((start.gregs[RIP], start.gregs[RSP], start.gregs[RAX]), (0x5655_2000, p.frame, 10));
            assert_eq!(start.gregs[EFLAGS] & 0x400, 0, "DF off");
            if rt {
                assert_eq!(u32_at(&out, 8) as u64, p.frame + 16, "pinfo");
                assert_eq!(u32_at(&out, RT_INFO + 12), 77, "si_pid");
                assert_eq!(u32_at(&out, RT_INFO + 16), 1000, "si_uid");
                assert_eq!(start.gregs[RDX], p.frame + 16);
            }
            // The handler changes eax and returns: sigreturn reads it back.
            let sc = if rt { RT_UC + UC_MCONTEXT } else { PLAIN_SC };
            put32(&mut out, sc + SC_REGS + 7 * 4, 0xabcd);
            let (back, m, fp) = restore(&out, &start, rt);
            assert_eq!(m, mask);
            assert_eq!(fp, p.fp);
            assert_eq!(back.gregs[RAX], 0xabcd);
            for r in [RDI, RSI, RBP, RSP, RBX, RDX, RCX, RIP] {
                assert_eq!(back.gregs[r], c.gregs[r] & 0xffff_ffff, "register {r}");
            }
            assert_eq!(back.gregs[EFLAGS] & 0x200, 0x200, "interrupts stay on");
        }
    }

    #[test]
    fn a_frame_that_would_cross_4_gib_is_refused() {
        let alt = AltStack { sp: 0xffff_f000, size: 0x2000, flags: 0 };
        assert!(!alt_fits(&alt));
        assert_eq!(place(0x1000, Some(&alt), true, 512), None);
        assert!(alt_fits(&AltStack::OFF));
        assert_eq!(place(0x100, None, true, 512), None, "no room below");
        let h = Action { handler: 0x1_0000_0000, flags: SA_RESTORER, restorer: 1, mask: 0 };
        let p = place(0x7000_0000, None, false, 512).unwrap();
        assert_eq!(enter(&ctx(), &p, 10, &h, false), None);
    }

    #[test]
    fn thread_area_reads_back_as_set() {
        // glibc's: 32-bit, limit 0xfffff in pages, usable.
        let d = UserDesc { entry: TLS_ENTRY, base: 0xf7d8_1740, limit: 0xfffff, flags: SEG_32BIT | LIMIT_IN_PAGES | USEABLE };
        let back = UserDesc::of_descriptor(TLS_ENTRY, d.descriptor().unwrap());
        assert_eq!(back, d);
        let ro = UserDesc { flags: SEG_32BIT | READ_EXEC_ONLY, ..d };
        assert_eq!(UserDesc::of_descriptor(TLS_ENTRY, ro.descriptor().unwrap()), ro);
        assert!(UserDesc::of_descriptor(TLS_ENTRY, 0).is_empty());
    }
}