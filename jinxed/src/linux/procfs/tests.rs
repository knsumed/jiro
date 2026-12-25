use super::*;
use crate::fs::Path;
use crate::linux::abi::{follow, path, stat as stat_bytes, Kind, Meta, Target};
use crate::linux::view::View;

/// The whole text `f` writes, read `step` bytes at a time: what a program
/// that reads little by little gets.
fn pieces(step: usize, f: impl Fn(&mut Window)) -> String {
    let (mut all, mut buf) = (Vec::new(), vec![0; step]);
    loop {
        let mut w = Window::new(all.len() as u64, &mut buf);
        f(&mut w);
        let n = w.count();
        if n == 0 {
            return String::from_utf8(all).unwrap();
        }
        all.extend_from_slice(&buf[..n]);
    }
}

fn text(f: impl Fn(&mut Window)) -> String {
    let all = pieces(4096, &f);
    assert_eq!(all, pieces(7, &f));
    all
}

#[test]
fn windows() {
    let hello = |w: &mut Window| {
        w.raw(b"hello ");
        let _ = write!(w, "{}", 12345);
    };
    assert_eq!(text(hello), "hello 12345");
    let mut b = [0; 4];
    let mut w = Window::new(5, &mut b);
    hello(&mut w);
    assert!(w.full());
    assert_eq!(&b, b" 123");
    for from in [11, 12, u64::MAX] {
        let mut w = Window::new(from, &mut b);
        hello(&mut w);
        assert_eq!(w.count(), 0);
    }
    let mut w = Window::new(6, &mut b);
    assert!(w.passes(6) && !w.passes(1));
    w.raw(b"ab");
    assert_eq!(w.count(), 2);
}

#[test]
fn names() {
    let what = |p: &str| find(p).map(|n| format!("{:?}", n.what).split(['(', '[']).next().unwrap().to_string());
    assert_eq!(what("/proc").as_deref(), Some("Dir"));
    assert_eq!(what("/proc/self").as_deref(), Some("Link"));
    let n = find("/proc/12/task/13/stat").unwrap();
    assert!(matches!(n.what, What::File(File::Stat)) && (n.pid, n.tid) == (12, 13));
    // A thread's folder has no threads.
    assert!(find("/proc/12/task/13/task").is_none() && find("/proc/12/task").is_some());
    let n = find("/proc/12/fd/7").unwrap();
    assert!(matches!(n.what, What::Link(Link::Fd)) && n.fd == 7);
    assert!(is_fd("/proc/12/fd/7") && !is_fd("/proc/12/fd") && !is_fd("/proc/12/fdinfo/7") && !is_fd("/dev/fd"));
    assert_eq!(find("/sys/class/net/eth0/statistics/rx_bytes").unwrap().name, "eth0");
    assert!(matches!(find("/dev/shm/a").unwrap().what, What::Shm));
    for p in [
        "/proc/0", "/proc/012", "/proc/-1", "/proc/+1", "/proc/4294967296", "/proc/99999999999999999999", "/proc/1x", "/proc/12/fd/1024", "/proc/12/fd/",
        "/proc/12/fd/01", "/proc/cpuinfo/x", "/proc/self/x/y", "/dev/shm/a/b", "/dev/null/x", "/dev/sda", "/sys/block/ata0/size/x", "/proc/sys/kernel/nothing", "/etc",
    ] {
        // A folder's name may end with a `/`, and this function takes it.
        assert_eq!(find(p).is_some(), p == "/proc/12/fd/", "{p}");
    }
    assert!(is_made("/proc") && is_made("/dev/x") && !is_made("/process") && !is_made("/etc/proc") && !is_made("/") && !is_made(""));
    assert_eq!((place("/proc/1").0, place("/sys").0, place("/dev/null").0, place("/dev/shm").0), (2, 3, 4, 5));
}

/// Names in a folder are found by the first that matches, so none may be
/// there twice, and none may look like a number.
#[test]
fn no_name_twice() {
    fn look(entries: &[Entry]) {
        for (i, (name, what)) in entries.iter().enumerate() {
            assert!(!name.is_empty() && number(name).is_none() && entries[..i].iter().all(|e| e.0 != *name), "{name}");
            if let What::Dir(more, _) = what {
                look(more);
            }
        }
    }
    [ROOT, PROCESS, THREAD, INTERFACE, DISK].into_iter().for_each(look);
}

#[test]
fn paths_through_links() {
    let made = |p| Ok(Target::Made(Path::from_str(p).unwrap()));
    let root = Path::from_str("/arcane/linux").unwrap();
    let mut link = |at: &str, buf: &mut [u8]| {
        let to = match at {
            "/proc/self" => "12",
            "/proc/mounts" => "self/mounts",
            "/dev/fd" => "/proc/self/fd",
            "/dev/stdin" => "/proc/self/fd/0",
            "/proc/12/fd/3" => "/arcane/home",
            "/proc/12/cwd" => "/tmp",
            "/proc/12/loop" => "loop",
            _ => return None,
        };
        buf[..to.len()].copy_from_slice(to.as_bytes());
        Some(to.len())
    };
    let mut go = |cwd: &Path, p: &str, last| follow(None, cwd, p.as_bytes(), last, &mut link);
    assert_eq!(go(&root, "/proc/self/stat", true), made("/proc/12/stat"));
    assert_eq!(go(&root, "proc/self/stat", true), made("/proc/12/stat"));
    assert_eq!(go(&root, "/arcane/linux/proc/self/stat", true), made("/proc/12/stat"));
    assert_eq!(go(&root, "/proc/self", false), made("/proc/self"));
    assert_eq!(go(&root, "/proc/mounts", true), made("/proc/12/mounts"));
    assert_eq!(go(&Path::from_str("/proc/12").unwrap(), "stat", true), made("/proc/12/stat"));
    // An open file stays itself, last; on the way it is what its text says.
    assert_eq!(go(&root, "/dev/stdin", true), made("/proc/12/fd/0"));
    assert_eq!(go(&root, "/dev/fd/3", true), made("/proc/12/fd/3"));
    assert_eq!(go(&root, "/dev/fd/3/a", true), Ok(Target::Arcane(Path::from_str("/arcane/home/a").unwrap())));
    assert_eq!(go(&root, "/proc/self/cwd/a", true), Ok(Target::Arcane(Path::from_str("/arcane/linux/tmp/a").unwrap())));
    assert_eq!(go(&root, "/proc/12/loop", true), Err(-crate::linux::abi::ELOOP));
    assert_eq!(path(&root, b"/dev/full"), Ok(Target::Full));
    assert_eq!(path(&root, b"/proc/../etc"), Ok(Target::Arcane(Path::from_str("/arcane/linux/etc").unwrap())));
}

#[test]
fn made_things_have_their_own_device() {
    let m = |kind, rdev, writable| stat_bytes(&Meta { kind, size: 0, ino: 9, writable, rdev, mtime: 0 });
    let word = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let mode = |b: &[u8]| u32::from_le_bytes(b[24..28].try_into().unwrap());
    let file = m(Kind::File, PROC_DEV, false);
    assert_eq!((word(&file, 0), word(&file, 40), mode(&file)), (2, 0, 0o100444));
    assert_eq!(mode(&m(Kind::File, PROC_DEV, true)), 0o100644);
    assert_eq!(mode(&m(Kind::Dir, PROC_DEV, false)), 0o040555);
    let null = m(Kind::Char, 0x103, true);
    assert_eq!((word(&null, 0), word(&null, 40)), (1, 0x103));
    let plain = m(Kind::File, 0, true);
    assert_eq!((word(&plain, 0), mode(&plain)), (1, 0o100700));
}

#[test]
fn a_program_kept_apart_has_the_trees_too() {
    let mut v = View::EMPTY;
    v.read("root\t/arcane/linux/app\n").unwrap_or(());
    assert_eq!(v.shown("/proc/12").as_str(), "/proc/12");
    let cwd = Path::from_str("/proc/12").unwrap();
    assert_eq!(crate::linux::view::path(Some(&v), &cwd, b"stat"), Ok(Target::Made(Path::from_str("/proc/12/stat").unwrap())));
}

fn some_task() -> Task<'static> {
    Task {
        kept: [0; 4],
        id: 12,
        leader: 12,
        parent: 3,
        name: b"a) R (b",
        state: b'S',
        cpus: 0b1011,
        group: 7,
        session: 6,
        tty: Some((TTY, 7)),
        threads: 2,
        started: 12_340,
        cpu: [1_230_000_000, 450_000_000, 10_000_000, 0],
        mem: Memory { size: 8 << 20, resident: 1 << 20, code_at: (0x1000, 0x2000), args: (5, 6), env: (6, 9), ..Memory::default() },
        signals: [1, 2, 1 << 40, 4, 8],
        files: 1024,
        exit: 0,
    }
}

#[test]
fn stat_has_every_field() {
    let s = text(|w| stat(w, &some_task()));
    assert!(s.starts_with("12 (a) R (b) S 3 7 6 1281 7 0 ") && s.ends_with('\n'), "{s}");
    // As programs do: after the last `)`.
    let rest: Vec<&str> = s[s.rfind(')').unwrap() + 2..].split_whitespace().collect();
    assert_eq!(rest.len(), 50);
    let field = |n: usize| rest[n - 3];
    assert_eq!((field(14), field(15), field(16), field(17)), ("123", "45", "1", "0"));
    assert_eq!((field(20), field(22), field(23), field(24)), ("2", "1234", "8388608", "256"));
    assert_eq!((field(26), field(31), field(32), field(33), field(34)), ("4096", "3", "0", "4", "8"));
    assert_eq!((field(38), field(48), field(51), field(52)), ("17", "5", "9", "0"));
    let ended = text(|w| stat(w, &Task { tty: None, state: b'Z', exit: 256, ..Task::default() }));
    assert!(ended.starts_with("0 () Z 0 0 0 0 -1 ") && ended.ends_with(" 256\n"));
}

#[test]
fn status_and_statm() {
    let s = text(|w| status(w, &Task { name: b"a\nb\\", ..some_task() }));
    for line in ["Name:\ta\\nb\\\\", "State:\tS (sleeping)", "Tgid:\t12", "PPid:\t3", "Uid:\t1000\t1000\t1000\t1000", "VmRSS:\t    1024 kB", "Threads:\t2", "SigBlk:\t0000010000000000", "Cpus_allowed:\tb", "Cpus_allowed_list:\t0-1,3"] {
        assert!(s.lines().any(|l| l == line), "{line}\n{s}");
    }
    assert!(!text(|w| status(w, &Task::default())).contains("Vm"));
    assert_eq!(text(|w| statm(w, &some_task().mem)), "2048 256 0 0 0 0 0\n");
}

#[test]
fn areas() {
    let a = Area { start: 0x40_0000, end: 0x40_1000, prot: 5, offset: 0x2000, dev: 1, ino: 77, name: "/lib/a\nb", ..Area::default() };
    let s = text(|w| area(w, &a));
    assert!(s.starts_with("00400000-00401000 r-xp 00002000 00:01 77 ") && s.ends_with(" /lib/a\\012b\n"), "{s}");
    assert_eq!(s.find('/').unwrap(), 73);
    assert_eq!(text(|w| area(w, &Area { shared: true, ..Area::default() })), "00000000-00000000 ---s 00000000 00:00 0 \n");
    // The widest numbers still fit, and the name is not cut.
    let wide = Area { start: u64::MAX, end: u64::MAX, offset: u64::MAX, dev: u64::MAX, ino: u64::MAX, name: "x", gone: true, ..Area::default() };
    assert!(text(|w| area(w, &wide)).ends_with("x (deleted)\n"));
}

#[test]
fn tallies() {
    let mut t = Tally::default();
    t.page(1, true);
    t.page(4, false);
    t.page(0, false);
    assert_eq!(t, Tally { resident: 12288, share: 9216, shared: 4096, private: 8192, anon: 4096 });
    let mut both = t;
    both.add(&t);
    assert_eq!((both.resident, both.share), (24576, 18432));
    let s = text(|w| tally(w, &t));
    assert_eq!(s.len() as u64, TALLY_LEN);
    assert!(s.starts_with("Rss:                  12 kB\nPss:                   9 kB\n"), "{s}");
    assert!(text(|w| rollup(w, 0x1000, 0x2000)).ends_with("[rollup]\n"));
}

#[test]
fn pages_are_counted_a_part_at_a_time() {
    use crate::linux::vma::Kind as Its;
    use crate::memory::paging::{tests::setup, WRITABLE};
    const TABLE: u64 = 512 * PAGE;
    let (mut mem, mut fa, mut pt) = setup(1000);
    let area = |start, end, kind| Vma { start, end, prot: 3, kind };
    let areas = [
        area(TABLE, 301 * TABLE, Its::Anon),
        area(1 << 40, (1 << 40) + 2 * PAGE, Its::Shared { mem: 7, gen: 1, base: 1 << 40, ro: false }),
        area(1 << 46, (1 << 47) - PAGE, Its::Stack),
    ];
    // One page in each table, the last one: the slowest to walk.
    for n in 1..301 {
        pt.map(&mut mem, &mut fa, (n + 1) * TABLE - PAGE, 0x7000, WRITABLE).unwrap();
    }
    pt.map(&mut mem, &mut fa, 1 << 40, 0x8000, WRITABLE).unwrap();
    let held = |v: &Vma, _| if v.kind.memfd().is_some() { (2, false) } else { (1, true) };
    let (mut all, mut at, mut parts) = (Tally::default(), Some(0), 0);
    while let Some(from) = at {
        let before = all.resident;
        at = tally_some(&pt, &mut mem, &areas, from, u64::MAX, &mut all, held);
        assert!(all.resident - before <= STEP as u64 * PAGE && at.is_none_or(|a| a > from), "a part is small, and goes on");
        parts += 1;
    }
    assert_eq!(all, Tally { resident: 301 * PAGE, share: 300 * PAGE + PAGE / 2, shared: PAGE, private: 300 * PAGE, anon: 300 * PAGE });
    assert_eq!(parts, 5);
    let mut one = Tally::default();
    assert_eq!(tally_some(&pt, &mut mem, &areas, 1 << 40, (1 << 40) + PAGE, &mut one, held), None);
    assert_eq!(one.resident, PAGE, "only what was asked for");
    // Areas that hold nothing count too.
    let empty: Vec<Vma> = (0..2048).map(|n| area((1 << 41) + n * 2 * PAGE, (1 << 41) + (n * 2 + 1) * PAGE, Its::Anon)).collect();
    assert_eq!(tally_some(&pt, &mut mem, &empty, 0, u64::MAX, &mut one, held), Some(empty[STEP as usize].start));
    assert_eq!(tally_some(&pt, &mut mem, &[], 0, u64::MAX, &mut one, held), None);
}

#[test]
fn limits_line_up() {
    let s = text(|w| limits(w, |r| if r == 7 { (1024, 4096) } else { (u64::MAX, u64::MAX) }));
    assert_eq!(s.lines().count(), 17);
    assert_eq!(s.lines().nth(8).unwrap(), "Max open files            1024                 4096                 files     ");
    assert_eq!(s.lines().nth(1).unwrap(), "Max cpu time              unlimited            unlimited            seconds   ");
}

#[test]
fn mounts() {
    let m = Mount { at: "/arcane/usb/my stick", kind: "vfat", source: "a\\b", dev: 1, writable: false };
    assert_eq!(text(|w| mount(w, &m, None)), "a\\134b /arcane/usb/my\\040stick vfat ro,relatime 0 0\n");
    assert_eq!(text(|w| mount(w, &m, Some(6))), "6 1 0:1 / /arcane/usb/my\\040stick ro,relatime - vfat a\\134b ro\n");
}

#[test]
fn cpus() {
    let mut c = Cpu { vendor: *b"GenuineIntel", level: 13, signature: 0x000906ea, name: "Some CPU", khz: 2_394_456, cache: 512, line: 64, bits: (39, 48), ..Cpu::default() };
    c.features = [1 << 25 | 1 << 26, 1 | 1 << 28 | 1 << 12, 1 << 5 | 1 << 3 | 1 << 16, 1 << 29, 1, 1 << 2 | 1 << 9 | 1 << 11];
    let s = text(|w| cpu(w, &c));
    assert!(s.contains("cpu family\t: 6\nmodel\t\t: 158\nmodel name\t: Some CPU\nstepping\t: 10\ncpu MHz\t\t: 2394.456\n"), "{s}");
    assert!(s.contains("flags\t\t: sse sse2 pni bmi1 lm lahf_lm umip\n"), "{s}");
    assert!(s.contains("bogomips\t: 4788.91\n") && s.ends_with("power management:\n\n"));
    // Once the kernel saves their registers, they are there.
    c.saved = 7;
    let s = text(|w| cpu(w, &c));
    assert!(s.contains(" fma avx bmi1 avx2 ") && s.contains(" vaes\n") && !s.contains("avx512"), "{s}");
    c.saved = 0xE7;
    assert!(text(|w| cpu(w, &c)).contains(" avx2 avx512f lm lahf_lm umip vaes avx512_vnni\n"));
    // An AMD one: the extended family counts.
    let s = text(|w| cpu(w, &Cpu { signature: 0x00a20f12, ..Cpu::default() }));
    assert!(s.contains("cpu family\t: 25\nmodel\t\t: 33\nmodel name\t: unknown\n"), "{s}");
    text(|w| cpu(w, &Cpu { signature: u32::MAX, features: [u32::MAX; 6], saved: u64::MAX, khz: u64::MAX, ..Cpu::default() }));
}

#[test]
fn sets_of_cpus() {
    for (cpus, mask, list) in [
        (1, "1", "0"),
        (0b1111, "f", "0-3"),
        (0b1101_0110, "d6", "1-2,4,6-7"),
        (1 << 63 | 1 << 32, "80000001,00000000", "32,63"),
        (u64::MAX, "ffffffff,ffffffff", "0-63"),
        (0, "0", ""),
    ] {
        assert_eq!(text(|w| cpu_mask(w, cpus)), format!("{mask}\n"));
        assert_eq!(text(|w| cpu_list(w, cpus)), format!("{list}\n"));
    }
    let n = find("/sys/devices/system/cpu/cpu3/topology/core_id").unwrap();
    assert!(matches!(n.what, What::File(File::CpuNumber)) && n.fd == 3);
    assert!(find("/sys/devices/system/cpu/cpu64").is_none() && find("/sys/devices/system/cpu/cpu03").is_none());
    let s = text(|w| cpu(w, &Cpu { number: 2, count: 4, ..Cpu::default() }));
    assert!(s.starts_with("processor\t: 2\n") && s.contains("siblings\t: 4\ncore id\t\t: 2\ncpu cores\t: 4\n"), "{s}");
}

#[test]
fn machines() {
    let s = text(|w| memory(w, 1 << 30, 1 << 29, 4096, 8192));
    assert!(s.starts_with("MemTotal:        1048576 kB\nMemFree:          524288 kB\n") && s.contains("Shmem:                 8 kB\n"), "{s}");
    let m = Machine { interrupts: 9, switches: 8, boot: 7, started: 6, running: 1 };
    let s = text(|w| machine(w, &m, [(0, [1_000_000_000, 20_000_000, 5_000_000_000]), (2, [500_000_000, 0, 0])].into_iter()));
    assert!(s.starts_with("cpu  150 0 2 500 0 0 0 0 0 0\ncpu0 100 0 2 500 0 0 0 0 0 0\ncpu2 50 0 0 0 ") && s.contains("\nbtime 7\nprocesses 6\nprocs_running 1\n"), "{s}");
    assert_eq!(text(|w| uptime(w, 61_239, 5_120_000_000)), "61.23 5.12\n");
}

#[test]
fn loads() {
    let mut l = Load([0; 3]);
    // A minute with one task running: 1 - 1/e of the way to 1.
    (0..12).for_each(|_| l.look(1));
    assert!(text(|w| l.show(w, 1, 5, 9)).starts_with("0.6") && text(|w| l.show(w, 1, 5, 9)).ends_with(" 1/5 9\n"));
    (0..5000).for_each(|_| l.look(1));
    assert_eq!(text(|w| l.show(w, 1, 5, 9)), "1.00 1.00 1.00 1/5 9\n");
    (0..50000).for_each(|_| l.look(0));
    assert_eq!(text(|w| l.show(w, 0, 5, 9)), "0.00 0.00 0.00 0/5 9\n");
}

#[test]
fn networks() {
    let s = text(|w| net_route(w, Some(([10, 0, 2, 15], [255, 255, 255, 0], [10, 0, 2, 2]))));
    assert_eq!(s.lines().nth(1).unwrap(), "eth0\t00000000\t0202000A\t0003\t0\t0\t0\t00000000\t0\t0\t0");
    assert_eq!(s.lines().nth(2).unwrap(), "eth0\t0002000A\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0");
    assert_eq!(text(|w| net_route(w, None)).lines().count(), 1);
    let i = Inet { tcp: true, v6: false, local: (Addr::LOCAL4, 8080), remote: (Addr::ANY4, 0), state: LISTEN, waiting: 5, ino: 0x5001 };
    let s = text(|w| net_inet(w, 3, &i));
    assert!(s.starts_with("   3: 0100007F:1F90 00000000:0000 0A 00000000:00000005 00:00000000 00000000  1000        0 20481 "), "{s}");
    let s = text(|w| net_inet(w, 3, &Inet { v6: true, local: (Addr::LOCAL, 8080), ..i }));
    assert!(s.starts_with("   3: 00000000000000000000000001000000:1F90 0000000000000000FFFF000000000000:0000 0A "), "{s}");
    assert_eq!(text(|w| net_arp(w, [10, 0, 2, 2], &[0x52, 0x54, 0, 0x12, 0x34, 0x56])), "10.0.2.2         0x1         0x2         52:54:00:12:34:56     *        eth0\n");
    assert!(text(|w| net_unix(w, true, false, 1, 8193, b"\0abc")).ends_with(": 00000002 00000000 00010000 0001 01  8193 @abc\n"));
    // Any bytes: the reader's trouble, never jinxed's.
    let mut b = [0; 200];
    net_unix(&mut Window::new(0, &mut b), false, true, 255, u64::MAX, &[0xff; 108]);
    assert!(text(|w| net_dev(w, "eth0", &[1, 2, 3, 4])).starts_with("  eth0:       1       2    0 "));
}

#[test]
fn numbers_written() {
    assert_eq!((score(b"500\n"), score(b"-1000"), score(b" 0 ")), (Some(500), Some(-1000), Some(0)));
    for bad in [&b""[..], b"1001", b"-1001", b"x", b"99999999999", b"1 2", &[0xff, 0xfe]] {
        assert_eq!(score(bad), None);
    }
    assert_eq!(text(|w| uuid(w, &[0xff; 16])), "ffffffff-ffff-4fff-bfff-ffffffffffff\n");
}

#[test]
fn the_gpu_is_where_libdrm_looks() {
    assert!(matches!(find("/dev/dri/renderD128").unwrap().what, What::Device));
    // It follows the node's number to the device, and its links.
    for p in ["/sys/dev/char/226:128/device/drm", "/sys/dev/char/226:128/device/vendor", "/sys/class/drm/renderD128"] {
        assert!(find(p).is_some() && is_gpu(p), "{p}");
    }
    assert!(!is_gpu("/dev/shm/dri") && !is_gpu("/dev/drive") && !is_gpu("/sys/dev/char"));
    assert!(is_gpu_in("/dev", "dri") && is_gpu_in("/sys/dev/char", "226:128") && !is_gpu_in("/dev", "shm") && !is_gpu_in("/dev/shm", "dri"));
}
