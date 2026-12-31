use super::abi::{self, Kind as MetaKind, Meta, Target};
use super::elf::{self, ElfError, PROT_EXEC, PROT_READ, PROT_WRITE};
use super::fds::{Fd, Fds, MAX_FDS};
use super::stack::{self, AT_NULL, AT_PAGESZ, AT_RANDOM};
use super::vma::{Kind, VmaError, Vmas, MAX_AREAS};
use super::*;
use crate::fs::Path;

/// A static-PIE header like musl-gcc makes: four loads, a PT_DYNAMIC,
/// no PT_PHDR (the headers sit in the first load).
fn header(kind: u16, extra: Option<u32>) -> [u8; 4096] {
    let mut b = [0u8; 4096];
    b[..4].copy_from_slice(b"\x7fELF");
    b[4] = 2;
    b[5] = 1;
    b[6] = 1;
    b[16..18].copy_from_slice(&kind.to_le_bytes());
    b[18..20].copy_from_slice(&62u16.to_le_bytes());
    b[24..32].copy_from_slice(&0x1040u64.to_le_bytes());
    b[32..40].copy_from_slice(&64u64.to_le_bytes());
    b[54..56].copy_from_slice(&56u16.to_le_bytes());
    // (type, flags, offset, vaddr, filesz, memsz)
    let mut ph = vec![
        (1u32, 4u32, 0u64, 0u64, 0x500u64, 0x500u64),
        (1, 5, 0x1000, 0x1000, 0x4000, 0x4000),
        (1, 4, 0x6000, 0x6000, 0x800, 0x800),
        (1, 6, 0x6e28, 0x7e28, 0x200, 0x990),
        (2, 6, 0x6e40, 0x7e40, 0x100, 0x100),
    ];
    if let Some(t) = extra {
        ph.push((t, 4, 0x300, 0x300, 0x1c, 0x1c));
    }
    b[56..58].copy_from_slice(&(ph.len() as u16).to_le_bytes());
    for (i, (t, f, o, v, fs, ms)) in ph.iter().enumerate() {
        let p = &mut b[64 + i * 56..64 + (i + 1) * 56];
        p[0..4].copy_from_slice(&t.to_le_bytes());
        p[4..8].copy_from_slice(&f.to_le_bytes());
        p[8..16].copy_from_slice(&o.to_le_bytes());
        p[16..24].copy_from_slice(&v.to_le_bytes());
        p[32..40].copy_from_slice(&fs.to_le_bytes());
        p[40..48].copy_from_slice(&ms.to_le_bytes());
    }
    b
}

const SIZE: u64 = 0x8000;

/// The same program for i386: 32-bit headers, `gcc -m32 -static-pie`.
fn header32(kind: u16, machine: u16) -> [u8; 4096] {
    let mut b = [0u8; 4096];
    b[..4].copy_from_slice(b"\x7fELF");
    b[4] = 1;
    b[5] = 1;
    b[6] = 1;
    b[16..18].copy_from_slice(&kind.to_le_bytes());
    b[18..20].copy_from_slice(&machine.to_le_bytes());
    b[24..28].copy_from_slice(&0x1040u32.to_le_bytes());
    b[28..32].copy_from_slice(&52u32.to_le_bytes());
    b[42..44].copy_from_slice(&32u16.to_le_bytes());
    // (type, offset, vaddr, filesz, memsz, flags)
    let ph = [(6u32, 52u32, 52u32, 0x80u32, 0x80u32, 4u32), (1, 0, 0, 0x500, 0x500, 4), (1, 0x1000, 0x1000, 0x4000, 0x4000, 5), (1, 0x6000, 0x7000, 0x200, 0x990, 6), (3, 0x300, 0x300, 0x14, 0x14, 4)];
    b[44..46].copy_from_slice(&(ph.len() as u16).to_le_bytes());
    for (i, (t, o, v, fs, ms, f)) in ph.iter().enumerate() {
        let p = &mut b[52 + i * 32..52 + (i + 1) * 32];
        for (k, x) in [(0, t), (4, o), (8, v), (12, v), (16, fs), (20, ms), (24, f)] {
            p[k..k + 4].copy_from_slice(&x.to_le_bytes());
        }
    }
    b
}

#[test]
fn elf_i386_programs_are_read() {
    let img = elf::parse(&header32(3, 3), SIZE).unwrap();
    assert!(img.bits32);
    assert!(img.end < 1 << 32, "an i386 image stays below 4 GiB");
    assert_eq!(img.entry, BASE32 + 0x1040);
    assert_eq!(img.phdr, BASE32 + 52, "from PT_PHDR");
    assert_eq!(img.phnum, 5);
    assert_eq!(img.nloads, 3);
    let rw = img.loads()[2];
    assert_eq!((rw.offset, rw.vaddr, rw.filesz, rw.memsz, rw.prot), (0x6000, BASE32 + 0x7000, 0x200, 0x990, PROT_READ | PROT_WRITE));
    assert_eq!(img.loads()[1].prot, PROT_READ | PROT_EXEC);
    assert_eq!(img.interp, Some((0x300, 0x14)));
    assert!(!elf::parse(&header(3, None), SIZE).unwrap().bits32);
    assert_eq!(elf::parse(&header32(2, 3), SIZE), Err(ElfError::FixedAddress), "at address 0");
    assert_eq!(elf::parse(&header32(3, 62), SIZE), Err(ElfError::NotX86_64), "a 32-bit x86_64 header");
    assert_eq!(elf::parse(&header32(3, 40), SIZE), Err(ElfError::NotX86_64), "ARM");
    assert_eq!(elf::parse(&header32(3, 3)[..51], SIZE), Err(ElfError::NotElf));
}

#[test]
fn elf_static_pie_is_read() {
    let img = elf::parse(&header(3, None), SIZE).unwrap();
    assert_eq!(img.entry, BASE + 0x1040);
    assert_eq!(img.nloads, 4);
    assert_eq!(img.phnum, 5);
    assert_eq!(img.phdr, BASE + 64);
    let rw = img.loads()[3];
    assert_eq!(rw.vaddr, BASE + 0x7e28);
    assert!(rw.memsz > rw.filesz);
    assert_eq!(rw.prot, PROT_READ | PROT_WRITE);
    assert_eq!(img.loads()[1].prot, PROT_READ | PROT_EXEC);
    assert_eq!(img.end, BASE + 0x7e28 + 0x990);
}

#[test]
fn elf_dynamic_programs_name_their_loader() {
    let img = elf::parse(&header(3, Some(3)), SIZE).unwrap();
    assert_eq!(img.interp, Some((0x300, 0x1c)));
    assert_eq!(elf::parse(&header(3, None), SIZE).unwrap().interp, None);
    let lib = elf::parse_at(&header(3, None), SIZE, INTERP_BASE).unwrap();
    assert_eq!(lib.entry, INTERP_BASE + 0x1040);
    assert_eq!(lib.loads()[0].vaddr, INTERP_BASE);
    let mut long = header(3, Some(3));
    long[64 + 5 * 56 + 32..64 + 5 * 56 + 40].copy_from_slice(&(elf::INTERP_MAX + 1).to_le_bytes());
    assert_eq!(elf::parse(&long, SIZE), Err(ElfError::Bad));
}

#[test]
fn links_are_followed() {
    let cwd = Path::from_str("/arcane/home").unwrap();
    let links = [
        ("/arcane/linux/root/.wine/dosdevices/c:", "../drive_c"),
        ("/arcane/linux/root/.wine/dosdevices/z:", "/"),
        ("/arcane/linux/usr/lib64", "lib"),
        ("/arcane/linux/lib/libz.so.1", "libz.so.1.3"),
        ("/arcane/linux/loop", "loop"),
        ("/arcane/linux/usr/out", "../../../../etc"),
        ("/arcane/linux/empty", ""),
    ];
    let follow = |p: &str, last: bool| {
        let mut link = |at: &str, buf: &mut [u8]| {
            let (_, to) = links.iter().find(|(l, _)| *l == at)?;
            buf[..to.len()].copy_from_slice(to.as_bytes());
            Some(to.len())
        };
        match abi::follow(None, &cwd, p.as_bytes(), last, &mut link) {
            Ok(Target::Arcane(p)) => Ok(p.as_str().to_string()),
            Ok(other) => panic!("{:?}", other),
            Err(e) => Err(e),
        }
    };
    let at = |p: &str| follow(p, true).unwrap();
    assert_eq!(at("/root/.wine/dosdevices/c:/windows/win.ini"), "/arcane/linux/root/.wine/drive_c/windows/win.ini");
    assert_eq!(at("/root/.wine/dosdevices/z:/usr/bin/wine"), "/arcane/linux/usr/bin/wine");
    assert_eq!(at("/root/.wine/dosdevices/z:"), "/arcane/linux");
    assert_eq!(at("/usr/lib64/../bin"), "/arcane/linux/usr/bin", "resolved before the links");
    assert_eq!(at("/usr/lib64/x.so"), "/arcane/linux/usr/lib/x.so");
    assert_eq!(at("/lib/libz.so.1"), "/arcane/linux/lib/libz.so.1.3");
    assert_eq!(at("/usr/out/a"), "/arcane/linux/etc/a", "a relative link stays in the Linux tree");
    assert_eq!(follow("/lib/libz.so.1", false).unwrap(), "/arcane/linux/lib/libz.so.1", "lstat: the link itself");
    assert_eq!(follow("/usr/lib64/x.so", false).unwrap(), "/arcane/linux/usr/lib/x.so", "only the last name is kept");
    assert_eq!(follow("/loop", true), Err(-abi::ELOOP));
    assert_eq!(follow("/loop", false).unwrap(), "/arcane/linux/loop");
    assert_eq!(follow("/empty/x", true), Err(-abi::ENOENT));
}

#[test]
fn where_a_path_goes_up_again() {
    for (p, k) in [("a/..", Some(1)), ("/a/b/../c", Some(4)), ("../a//../b", Some(5)), ("../../a", None), ("/..", None), ("a/..b/...", None), ("", None), ("./..", None)] {
        assert_eq!(abi::up(p.as_bytes()), k, "{p}");
    }
}

#[test]
fn linux_paths_are_in_arcane_linux() {
    let cwd = Path::from_str("/arcane/home").unwrap();
    let at = |p: &str| match abi::path(&cwd, p.as_bytes()) {
        Ok(Target::Arcane(p)) => p.as_str().to_string(),
        other => panic!("{:?}", other),
    };
    assert_eq!(at("/lib/ld-musl-x86_64.so.1"), "/arcane/linux/lib/ld-musl-x86_64.so.1");
    assert_eq!(at("/usr/lib/libgreet.so"), "/arcane/linux/usr/lib/libgreet.so");
    assert_eq!(at("/etc/fonts/fonts.conf"), "/arcane/linux/etc/fonts/fonts.conf");
    assert_eq!(at("/"), "/arcane/linux");
    assert_eq!(at("/arcane/home/a"), "/arcane/home/a", "arcane's own tree is itself");
    assert_eq!(at("/arcanex"), "/arcane/linux/arcanex");
    assert_eq!(at("/lib/../arcane/home/a"), "/arcane/home/a", "resolved before");
    assert_eq!(at("/usr/../../etc"), "/arcane/linux/etc", "no way out of the root");
    assert_eq!(at("/lib/libc.musl-x86_64.so.1"), "/arcane/linux/lib/ld-musl-x86_64.so.1", "the C library is the loader");
    assert_eq!(at("/usr/lib/libc.musl-x86_64.so.1"), "/arcane/linux/lib/ld-musl-x86_64.so.1");
    assert_eq!(abi::path(&cwd, b"/dev/null"), Ok(Target::Null));
    let up = |from: &str, p: &str| abi::path(&Path::from_str(from).unwrap(), p.as_bytes());
    assert_eq!(up("/arcane/linux", ".."), Ok(Target::Arcane(Path::from_str("/arcane/linux").unwrap())), "above / is /");
    assert_eq!(up("/arcane/linux/usr", ".."), Ok(Target::Arcane(Path::from_str("/arcane/linux").unwrap())));
    assert_eq!(up("/arcane", ".."), Ok(Target::Arcane(Path::from_str("/arcane/linux").unwrap())));
    assert_eq!(up("/arcane/linux/dev", "null"), Ok(Target::Null));
    let long = format!("/{}", "a".repeat(crate::fs::MAX_PATH - 1));
    assert_eq!(abi::path(&cwd, long.as_bytes()), Err(-abi::ENAMETOOLONG), "too long once in /arcane/linux");
}

#[test]
fn linux_programs_write_only_their_places() {
    assert!(abi::linux_may_write("/arcane/linux/tmp/a"));
    assert!(abi::linux_may_write("/arcane/linux/var/lib/x"));
    assert!(abi::linux_may_write("/arcane/home/a"));
    assert!(!abi::linux_may_write("/arcane/linux/dev/a"));
    assert!(!abi::linux_may_write("/arcane/linux/tmp"), "not the folder itself");
    assert!(!abi::linux_may_write("/arcane/linux"));
    assert!(!abi::linux_may_write("/arcane/linux/usr/lib/libxul.so"));
    assert!(!abi::linux_may_write("/arcane/linux/lib/ld-musl-x86_64.so.1"));
    assert!(!abi::linux_may_write("/arcane/linux/tmpx/a"));
    assert!(!abi::linux_may_write("/arcane/run/wayland-0"), "the compositor's");
    assert!(!abi::linux_may_write("/arcane/run/bus"));
    assert!(!abi::linux_may_write("/arcane/run"));
    assert!(!abi::linux_may_write("/arcane/linux/tmp/.gone-00000001"), "a deleted file someone has open");
    assert!(abi::linux_may_write("/arcane/run/pulse"));
    assert_eq!(abi::shown("/arcane/linux/tmp"), "/tmp");
    assert_eq!(abi::shown("/arcane/linux"), "/");
    assert_eq!(abi::shown("/arcane/linuxx"), "/arcane/linuxx");
    assert_eq!(abi::shown("/arcane/home"), "/arcane/home");
}

#[test]
fn shared_areas_keep_their_pages_when_split() {
    let mut v = Vmas::new();
    let base = MMAP_BASE - 2 * PAGE; // the area starts at page 2 of the memfd
    let kind = Kind::Shared { mem: 3, gen: 7, base, ro: false };
    v.add(MMAP_BASE, 4 * PAGE, PROT_READ | PROT_WRITE, kind).unwrap();
    v.protect(MMAP_BASE + PAGE, PAGE, PROT_READ).unwrap();
    v.remove(MMAP_BASE + 2 * PAGE, PAGE, |_, _| {}).unwrap();
    let last = v.find(MMAP_BASE + 3 * PAGE).unwrap();
    assert_eq!(last.kind.shared_page(MMAP_BASE + 3 * PAGE), Some((3, 7, 5)));
    assert_eq!(v.find(MMAP_BASE).unwrap().kind.shared_page(MMAP_BASE + 100), Some((3, 7, 2)));
    // Two mappings of other parts of the memfd don't join.
    let mut w = Vmas::new();
    w.add(MMAP_BASE, PAGE, PROT_READ, Kind::Shared { mem: 1, gen: 1, base: MMAP_BASE, ro: false }).unwrap();
    w.add(MMAP_BASE + PAGE, PAGE, PROT_READ, Kind::Shared { mem: 1, gen: 1, base: MMAP_BASE + PAGE, ro: false }).unwrap();
    assert_eq!(w.all().len(), 2);
    assert_eq!(Kind::Anon.shared_page(MMAP_BASE), None);
}

#[test]
fn a_shared_word_has_one_futex_key_in_every_program() {
    let (a, b) = (MMAP_BASE, MMAP_BASE + 64 * PAGE);
    let at = |base| Kind::Shared { mem: 3, gen: 7, base, ro: false };
    // Two programs map the same memfd elsewhere, one from its page 2.
    let key = at(a).futex_key(0x5000, a + 2 * PAGE + 8);
    assert_eq!(key, at(b - 2 * PAGE).futex_key(0x9000, b + 8));
    assert_ne!(key, at(a).futex_key(0x5000, a + 2 * PAGE + 12));
    assert_ne!(key, Kind::Shared { mem: 3, gen: 8, base: a, ro: false }.futex_key(0x5000, a + 2 * PAGE + 8));
    // Their own memory is never the same word.
    assert_eq!(Kind::Anon.futex_key(0x5000, a), (0x5000, a));
    assert_ne!(Kind::Anon.futex_key(0x5000, a), Kind::Anon.futex_key(0x9000, a));
    assert_ne!(key.0 % PAGE, 0, "never page tables");
}

fn opens() -> Box<opens::Opens> {
    // SAFETY: zeros are an empty table.
    unsafe { Box::new_zeroed().assume_init() }
}

#[test]
fn copies_of_a_descriptor_share_the_offset() {
    let mut o = opens();
    let p = Path::from_str("/arcane/home/a").unwrap();
    let mut parent = Fds::new();
    let fd = parent.open(Fd::File { open: o.add(&p, 2).unwrap() }, false).unwrap();
    let copy = parent.dup(fd, None, false).unwrap();
    let mut child = parent; // fork
    let mut at = |f: &mut Fds, n| match f.get(n) {
        Some(Fd::File { open }) => core::mem::replace(&mut o.get(*open).pos, 5),
        _ => panic!(),
    };
    assert_eq!(at(&mut child, copy), 0);
    assert_eq!(at(&mut parent, fd), 5);
    // Opened again: an offset of its own.
    let again = o.add(&p, 0).unwrap();
    assert_eq!(o.get(again).pos, 0);
}

#[test]
fn open_files_go_with_their_last_descriptor() {
    let mut o = opens();
    let p = |n: u32| Path::from_str(&format!("/arcane/home/{n}")).unwrap();
    for n in 0..opens::MAX as u32 {
        assert_eq!(o.add(&p(n), 0), Some(n as u16));
    }
    assert_eq!(o.add(&p(0), 0), None, "full");
    let mut seen = [!0; opens::MAX / 64];
    seen[1] = !0b101;
    assert_eq!(o.free_unseen(&seen).map(|o| (o.0, o.1.path)), Some((64, p(64))));
    assert_eq!(o.free_unseen(&seen).map(|o| (o.0, o.1.path)), Some((66, p(66))));
    assert!(o.free_unseen(&seen).is_none());
    assert_eq!(o.used().count(), opens::MAX - 2);
    let old = o.get(64).gen;
    assert_eq!(o.add(&p(7), 0), Some(64));
    assert_ne!(o.get(64).gen, old, "who waited with the old one sees it is gone");
}

#[test]
fn paths_that_leave_their_folder() {
    for p in ["", "a", "a/..", "a/../b", "./a//b/../..", "...", "..a/b"] {
        assert!(!abi::leaves("/top", "/top", p.as_bytes()), "{p}");
    }
    for p in ["..", "../a", "a/../..", "a/../../a", ".//..", "a/b/../../../a/b"] {
        assert!(abi::leaves("/top", "/top", p.as_bytes()), "{p}");
    }
    // From further in, as after a link; and from elsewhere.
    assert!(!abi::leaves("/top", "/top/a/b", b"../../c") && abi::leaves("/top", "/top/a/b", b"../../../top/c"));
    assert!(abi::leaves("/top", "/topper", b"x") && abi::leaves("/top", "/", b"top/x") && abi::leaves("/top", "/top/a", b"/top/b"));
    assert!(!abi::leaves("/", "/a", b"..") && abi::leaves("/", "/a", b"../.."));
}

#[test]
fn renamed_paths_follow() {
    let p = |s: &str| Path::from_str(s).unwrap();
    let moved = |path, from, to| opens::moved(&p(path), &p(from), &p(to)).map(|p| p.as_str().to_string());
    assert_eq!(moved("/a/x.part", "/a/x.part", "/b/x").as_deref(), Some("/b/x"));
    assert_eq!(moved("/a/b/c", "/a", "/d/e").as_deref(), Some("/d/e/b/c"), "in a renamed folder");
    assert_eq!(moved("/ab/c", "/a", "/d"), None, "only the start of a name");
    assert_eq!(moved("/a", "/a/b", "/d"), None);
    let long = format!("/{}", "x".repeat(crate::fs::MAX_PATH - 2));
    assert_eq!(moved("/a/b", "/a", &long), None, "too long");
}

#[test]
fn the_same_open_file() {
    let read = Fd::Pipe { id: 1, gen: 2, write: false, nonblock: false };
    assert!(read.same(&Fd::Pipe { id: 1, gen: 2, write: false, nonblock: true }));
    assert!(!read.same(&Fd::Pipe { id: 1, gen: 2, write: true, nonblock: false }), "its other end");
    assert!(!read.same(&Fd::Pipe { id: 1, gen: 3, write: false, nonblock: false }), "a later pipe");
    let sock = Fd::Sock { id: 1, gen: 2, nonblock: false };
    assert!(sock.same(&Fd::Sock { id: 1, gen: 2, nonblock: true }));
    assert!(!sock.same(&Fd::Inet { id: 1, gen: 2, nonblock: false }));
    assert!(Fd::File { open: 4 }.same(&Fd::File { open: 4 }) && !Fd::File { open: 4 }.same(&Fd::Dir { open: 4 }));
    assert!(!read.same(&Fd::Free));
    // What was read of it since changes nothing (an epoll list kept it).
    let pad = Fd::Input { open: 1, id: 1, gen: 2, seen: 0, nonblock: true, mono: false };
    assert!(pad.same(&Fd::Input { open: 1, id: 1, gen: 2, seen: 9, nonblock: false, mono: true }));
    assert!(!pad.same(&Fd::Input { open: 2, id: 1, gen: 2, seen: 0, nonblock: true, mono: false }), "opened twice");
    assert!(Fd::Ctl { open: 1, seen: None, nonblock: false }.same(&Fd::Ctl { open: 1, seen: Some(3), nonblock: true }));
    assert!(Fd::Pcm { id: 1, gen: 2, nonblock: false }.same(&Fd::Pcm { id: 1, gen: 2, nonblock: true }));
    let end = |id, master, nonblock| Fd::Pty { id, gen: 2, master, nonblock };
    assert!(end(1, true, false).same(&end(1, true, true)) && !end(1, true, false).same(&end(1, false, false)));
    assert!(Fd::Tty.same(&end(0, false, true)) && !Fd::Tty.same(&end(1, false, true)));
}

#[test]
fn which_files_may_travel() {
    assert!(Fd::Mem { id: 0, gen: 1, pos: 0, ro: false }.may_travel());
    assert!(Fd::Pipe { id: 0, gen: 1, write: true, nonblock: false }.may_travel());
    assert!(Fd::Sock { id: 0, gen: 1, nonblock: false }.may_travel(), "followed by the collector");
    assert!(Fd::Inet { id: 0, gen: 1, nonblock: false }.may_travel(), "IPv4 sockets carry no files");
    assert!(!Fd::Epoll { id: 0, gen: 1 }.may_travel());
    assert!(!Fd::Free.may_travel());
}

#[test]
fn fds_whose_close_others_may_hear() {
    let none = [Fd::Free, Fd::Tty, Fd::Null, Fd::Zero, Fd::Random, Fd::Dir { open: 0 }, Fd::File { open: 0 },
        Fd::Input { open: 0, id: 0, gen: 1, seen: 0, nonblock: false, mono: false }];
    assert!(none.iter().all(|f| !f.collected()));
    let (id, gen, nonblock) = (0, 1, false);
    let some = [
        Fd::Pipe { id, gen, write: true, nonblock },
        Fd::Sock { id, gen, nonblock },
        Fd::Inet { id, gen, nonblock },
        Fd::Mem { id, gen, pos: 0, ro: true },
        Fd::Epoll { id, gen },
        Fd::Event { id, gen, nonblock },
        Fd::Timer { id, gen, nonblock },
        Fd::Notify { id, gen, nonblock },
        Fd::Queue { id, gen, read: true, write: true, nonblock },
        Fd::Pcm { id, gen, nonblock },
        Fd::Camera { open: 1, nonblock },
        Fd::Drm { id, gen, nonblock },
    ];
    assert!(some.iter().all(|f| f.collected()));
}

#[test]
fn fds_above_the_first_ones_are_all_seen() {
    let mut f = Fds::new();
    assert_eq!(f.dup(0, Some(700), false), Some(700));
    assert_eq!(f.all().count(), 4);
    assert_eq!(f.open_from(Fd::Null, MAX_FDS - 1, true), Some(MAX_FDS as i64 - 1));
    assert_eq!(f.all().last(), Some((Fd::Null, true)));
    let copy = f; // as fork does
    assert_eq!(copy.all().count(), 5);
    // In place, over whatever was in memory.
    f.close(0);
    // SAFETY: `f` is an `Fds` nobody else uses.
    unsafe { Fds::make(&mut f) };
    assert_eq!(f.all().count(), 3);
    assert_eq!(f.dup(0, Some(5), false), Some(5));
    assert_eq!(f.all().count(), 4);
}

#[test]
fn fds_as_many_as_the_limit() {
    let mut f = Fds::new();
    f.set_limit(5);
    assert_eq!((f.open(Fd::Null, false), f.open(Fd::Null, false), f.open(Fd::Null, false)), (Some(3), Some(4), None));
    f.set_limit(2);
    assert!(f.get(4).is_some(), "those open stay");
    assert_eq!(f.dup(4, None, false), None);
    f.set_limit(usize::MAX);
    assert_eq!(f.limit(), crate::linux::fds::MAX_FDS);
}

#[test]
fn fds_close_on_exec() {
    let mut f = Fds::new();
    let p = f.open(Fd::Pipe { id: 3, gen: 1, write: true, nonblock: false }, true).unwrap();
    let q = f.open(Fd::Null, false).unwrap();
    assert_eq!(f.all().count(), 5);
    f.close_on_exec();
    assert!(f.get(p).is_none());
    assert_eq!(f.get(q), Some(&mut Fd::Null));
    assert_eq!(f.all().count(), 4);
}

/// A program linked at its address goes there, if that is not jinxed's.
#[test]
fn elf_at_a_fixed_address() {
    let at = |base: u64| {
        let mut b = header(2, None);
        let moved = |b: &mut [u8], at: usize| {
            let v = u64::from_le_bytes(b[at..at + 8].try_into().unwrap()).wrapping_add(base);
            b[at..at + 8].copy_from_slice(&v.to_le_bytes());
        };
        moved(&mut b, 24);
        for i in 0..u16::from_le_bytes([b[56], b[57]]) as usize {
            moved(&mut b, 64 + i * 56 + 16);
        }
        elf::parse(&b, SIZE)
    };
    for base in [0x40_0000, 0x200_0000, USER_LOW, 0x7000_0000_0000] {
        let img = at(base).unwrap();
        assert_eq!((img.entry, img.loads()[0].vaddr), (base + 0x1040, base));
        assert!(img.end > base && img.end < base + 0x10000);
    }
    for base in [0, 0x10_0000, 0x3F_F000, 0x3FF_F000, 0x400_0000, USER_LOW - PAGE] {
        assert_eq!(at(base), Err(ElfError::FixedAddress), "{base:#x}");
    }
    for base in [MMAP_BASE, 1 << 63, u64::MAX - 0x2000] {
        assert_eq!(at(base), Err(ElfError::Bad), "{base:#x}");
    }
    assert!(in_user(0x40_0000, 0x3C0_0000) && !in_user(0x40_0000, 0x3C0_1000) && !in_user(0x200_0000, u64::MAX));
}

#[test]
fn elf_refusals() {
    assert_eq!(elf::parse(&header(2, None), SIZE), Err(ElfError::FixedAddress));
    assert_eq!(elf::parse(&header(3, Some(3)), 0x30c), Err(ElfError::Bad), "loader path past the end");
    let mut arm = header(3, None);
    arm[18] = 183;
    assert_eq!(elf::parse(&arm, SIZE), Err(ElfError::NotX86_64));
    assert_eq!(elf::parse(b"#!/bin/sh\n", 10), Err(ElfError::NotElf));
    // A load past the end of the file.
    assert_eq!(elf::parse(&header(3, None), 0x6000), Err(ElfError::Bad));
    // Overlapping loads.
    let mut over = header(3, None);
    over[64 + 56 + 16..64 + 56 + 24].copy_from_slice(&0x400u64.to_le_bytes());
    assert_eq!(elf::parse(&over, SIZE), Err(ElfError::Bad));
    // Loads that are all the same large part of the file.
    let mut same = header(3, None);
    let big = 0x100_0000u64;
    for (i, at) in [(0usize, 0u64), (1, 0x100_0000), (2, 0x200_0000), (3, 0x300_0000)] {
        let p = &mut same[64 + i * 56..][..56];
        p[8..16].copy_from_slice(&0u64.to_le_bytes());
        p[16..24].copy_from_slice(&at.to_le_bytes());
        p[32..40].copy_from_slice(&big.to_le_bytes());
        p[40..48].copy_from_slice(&big.to_le_bytes());
    }
    assert_eq!(elf::parse(&same, big), Err(ElfError::Bad), "read four times");
    // Too many headers.
    let mut many = header(3, None);
    many[56..58].copy_from_slice(&33u16.to_le_bytes());
    assert_eq!(elf::parse(&many, SIZE), Err(ElfError::Bad));
    // A load past the image's room.
    let mut huge = header(3, None);
    huge[64 + 3 * 56 + 40..64 + 3 * 56 + 48].copy_from_slice(&(IMAGE_MAX).to_le_bytes());
    assert_eq!(elf::parse(&huge, SIZE), Err(ElfError::Bad));
    // Wrapping sizes.
    let mut wrap = header(3, None);
    wrap[64 + 3 * 56 + 16..64 + 3 * 56 + 24].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(elf::parse(&wrap, SIZE), Err(ElfError::Bad));
    // Headers outside what was read.
    let h = header(3, None);
    assert!(elf::parse(&h[..100], SIZE).is_err());
    // Random bytes never panic.
    let mut x: u64 = 0x9e3779b97f4a7c15;
    for _ in 0..2000 {
        let mut b = header(3, None);
        for _ in 0..8 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let at = (x % 400) as usize;
            b[at] = (x >> 32) as u8;
        }
        let _ = elf::parse(&b, x % 0x10000);
    }
}

fn word(out: &[u8], bottom: u64, at: u64) -> u64 {
    let i = (at - bottom) as usize;
    u64::from_le_bytes(out[i..i + 8].try_into().unwrap())
}

fn cstr(out: &[u8], bottom: u64, at: u64) -> &[u8] {
    let i = (at - bottom) as usize;
    let n = out[i..].iter().position(|c| *c == 0).unwrap();
    &out[i..i + n]
}

#[test]
fn start_stack_layout() {
    let mut out = vec![0u8; 4096];
    let bottom = STACK_TOP - 4096;
    let random = [7u8; 16];
    let rsp = stack::build(STACK_TOP, &[b"hello", b"a b"], &[b"HOME=/arcane/home"], &[(AT_PAGESZ, 4096)], &random, &mut out).unwrap();
    assert_eq!(rsp % 16, 0);
    assert_eq!(word(&out, bottom, rsp), 2);
    assert_eq!(cstr(&out, bottom, word(&out, bottom, rsp + 8)), b"hello");
    assert_eq!(cstr(&out, bottom, word(&out, bottom, rsp + 16)), b"a b");
    assert_eq!(word(&out, bottom, rsp + 24), 0);
    assert_eq!(cstr(&out, bottom, word(&out, bottom, rsp + 32)), b"HOME=/arcane/home");
    assert_eq!(word(&out, bottom, rsp + 40), 0);
    // The strings follow one another upward, as on Linux: argv[1] right
    // after argv[0], then the environment.
    let (a0, a1, e0) = (word(&out, bottom, rsp + 8), word(&out, bottom, rsp + 16), word(&out, bottom, rsp + 32));
    assert_eq!((a1 - a0, e0 - a1), (6, 4));
    let mut at = rsp + 48;
    let mut seen = Vec::new();
    loop {
        let (k, v) = (word(&out, bottom, at), word(&out, bottom, at + 8));
        seen.push(k);
        if k == AT_RANDOM {
            let i = (v - bottom) as usize;
            assert_eq!(out[i..i + 16], random);
        }
        if k == AT_PAGESZ {
            assert_eq!(v, 4096);
        }
        if k == AT_NULL {
            break;
        }
        at += 16;
    }
    assert_eq!(seen.last(), Some(&AT_NULL));
    assert!(seen.contains(&AT_RANDOM));
    let mut small = [0u8; 64];
    assert_eq!(stack::build(STACK_TOP, &[b"hello"], &[], &[], &random, &mut small), None);
    // i386: four-byte words, the same order.
    let mut o32 = vec![0u8; 4096];
    let b32 = STACK32_TOP - 4096;
    let esp = stack::build_sized(STACK32_TOP, &[b"hi", b"x"], &[b"A=1"], &[(AT_PAGESZ, 4096)], &random, &mut o32, 4).unwrap();
    let w32 = |at: u64| u32::from_le_bytes(o32[(at - b32) as usize..][..4].try_into().unwrap()) as u64;
    assert_eq!(esp % 16, 0);
    assert_eq!(w32(esp), 2);
    assert_eq!(cstr(&o32, b32, w32(esp + 4)), b"hi");
    assert_eq!(cstr(&o32, b32, w32(esp + 8)), b"x");
    assert_eq!(w32(esp + 12), 0);
    assert_eq!(cstr(&o32, b32, w32(esp + 16)), b"A=1");
    assert_eq!((w32(esp + 20), w32(esp + 24), w32(esp + 28)), (0, AT_PAGESZ, 4096));
    assert_eq!(w32(esp + 32), AT_RANDOM);
    assert_eq!(o32[(w32(esp + 36) - b32) as usize..][..16], random);
    let many: Vec<&[u8]> = (0..=stack::MAX_STRINGS).map(|_| b"x" as &[u8]).collect();
    assert_eq!(stack::build(STACK_TOP, &many, &[], &[], &random, &mut out), None);
    // `size` is enough for as many as there may be.
    let aux = [(AT_PAGESZ, 4096); 28];
    let mut full = vec![0u8; stack::size(&many[1..], &many[1..]) as usize];
    assert!(stack::build(STACK_TOP, &many[1..], &many[1..], &aux, &random, &mut full).is_some());
}

const RW: u8 = PROT_READ | PROT_WRITE;

#[test]
fn vmas_add_split_and_find() {
    let mut v = Vmas::new();
    let a = MMAP_BASE;
    v.add(a, 0x3000, RW, Kind::Anon).unwrap();
    v.add(a + 0x10000, 0x4000, PROT_READ, Kind::Anon).unwrap();
    v.add(STACK_TOP - STACK_SIZE, STACK_SIZE, RW, Kind::Stack).unwrap();
    assert_eq!(v.add(a + 0x2000, 0x2000, RW, Kind::Anon), Err(VmaError::Overlap));
    assert_eq!(v.add(a + 1, 0x1000, RW, Kind::Anon), Err(VmaError::Bad));
    // Touching areas that match become one.
    v.add(a + 0x3000, 0x1000, RW, Kind::Anon).unwrap();
    assert_eq!(v.find(a + 0x3800).unwrap().start, a);
    assert_eq!(v.all().len(), 3);
    // A hole in the middle.
    let mut freed = Vec::new();
    v.remove(a + 0x1000, 0x1000, |s, l| freed.push((s, l))).unwrap();
    assert_eq!(freed, vec![(a + 0x1000, 0x1000)]);
    assert_eq!(v.all().len(), 4);
    assert!(v.find(a + 0x1000).is_none());
    assert!(v.find(a).is_some() && v.find(a + 0x2000).is_some());
    // Rights on part of an area.
    v.protect(a + 0x11000, 0x1000, RW).unwrap();
    assert_eq!(v.find(a + 0x11000).unwrap().prot, RW);
    assert_eq!(v.find(a + 0x10000).unwrap().prot, PROT_READ);
    assert_eq!(v.find(a + 0x12000).unwrap().prot, PROT_READ);
    v.protect(a + 0x11000, 0x1000, PROT_READ).unwrap();
    assert_eq!(v.find(a + 0x12000).unwrap().start, a + 0x10000);
    assert_eq!(v.protect(a + 0x1000, 0x1000, RW), Err(VmaError::NotMapped));
    // covers
    assert!(v.covers(a, 0x1000, true));
    assert!(!v.covers(a + 0x800, 0x1000, false));
    assert!(!v.covers(a + 0x10000, 8, true));
    assert!(v.covers(a + 0x10000, 0x4000, false));
    assert!(!v.covers(a + 0x10000, 0x4001, false));
    assert!(!v.covers(u64::MAX - 4, 16, false));
    assert!(!v.covers(0x1000, 1, false));
    // free_range skips what is used.
    let f = v.free_range(0x2000).unwrap();
    assert_eq!(f, a + 0x4000);
    assert_eq!(v.free_range(MMAP_END - MMAP_BASE), None);
    let mut small = Vmas::new();
    small.set_window(MMAP32_BASE, MMAP32_END);
    assert_eq!(small.free_range(PAGE), Some(MMAP32_BASE));
    assert_eq!(small.free_range(MMAP32_END - MMAP32_BASE + PAGE), None, "nothing past 4 GiB");
    // Fills up.
    let mut w = Vmas::new();
    for i in 0..MAX_AREAS as u64 {
        let prot = if i % 2 == 0 { RW } else { PROT_READ };
        w.add(MMAP_BASE + i * 0x1000, 0x1000, prot, Kind::Anon).unwrap();
    }
    assert_eq!(w.add(MMAP_BASE + 0x1000_0000, 0x1000, RW, Kind::Anon), Err(VmaError::Full));
    assert_eq!(w.remove(MMAP_BASE + 0x1000 * 4 + 0x0, 0x1000, |_, _| {}), Ok(()));
}

/// An area `mremap` moved shows the same part of what it maps.
#[test]
fn moved_areas_show_the_same() {
    let k = Kind::Shared { mem: 3, gen: 9, base: 0x7000_0000, ro: false };
    let by = 0x5000u64.wrapping_sub(0x7000_1000);
    assert_eq!(k.moved(by).futex_key(1, 0x5010), k.futex_key(1, 0x7000_1010));
    assert_eq!(k.moved(by).moved(by.wrapping_neg()), k);
    assert_eq!(Kind::Anon.moved(by), Kind::Anon);
}

#[test]
fn vmas_remove_around_when_full() {
    let mut w = Vmas::new();
    for i in 0..MAX_AREAS as u64 {
        let prot = if i % 2 == 0 { RW } else { PROT_READ };
        w.add(MMAP_BASE + i * 0x3000, 0x3000, prot, Kind::Anon).unwrap();
    }
    // Cutting the middle out of one area needs a new one.
    assert_eq!(w.remove(MMAP_BASE + 0x1000, 0x1000, |_, _| {}), Err(VmaError::Full));
    assert!(w.find(MMAP_BASE + 0x1000).is_some());
    assert_eq!(w.protect(MMAP_BASE + 0x1000, 0x1000, PROT_READ), Err(VmaError::Full));
    // A range over several areas.
    let mut n = 0;
    w.remove(MMAP_BASE + 0x2000, 0x5000, |_, l| n += l).unwrap();
    assert_eq!(n, 0x5000);
}

#[test]
fn fds_lowest_and_dup() {
    let mut f = Fds::new();
    assert_eq!(f.get(1), Some(&mut Fd::Tty));
    assert_eq!(f.open(Fd::Null, false), Some(3));
    assert!(f.close(3));
    assert_eq!(f.open(Fd::Zero, true), Some(3));
    assert_eq!(f.cloexec(3), Some(true));
    assert_eq!(f.dup(1, Some(10), false), Some(10));
    assert_eq!(f.get(10), Some(&mut Fd::Tty));
    assert_eq!(f.dup(5, None, false), None);
    assert_eq!(f.dup(1, Some(MAX_FDS as i64), false), None);
    assert!(!f.close(MAX_FDS as i64 + 5));
    assert!(!f.close(-1));
    assert_eq!(f.get(-5), None);
    while f.open(Fd::Null, false).is_some() {}
    assert_eq!(f.open(Fd::Null, false), None);
    assert!(f.get(MAX_FDS as i64 - 1).is_some());
}

#[test]
fn abi_structures() {
    let m = Meta { kind: MetaKind::File, size: 1234, ino: 9, writable: true, rdev: 0, mtime: 5 };
    let s = abi::stat(&m);
    assert_eq!(u64::from_le_bytes(s[48..56].try_into().unwrap()), 1234);
    assert_eq!(u32::from_le_bytes(s[24..28].try_into().unwrap()), 0o100700, "its own, closed to others");
    let d = abi::stat(&Meta { kind: MetaKind::Dir, writable: false, ..m });
    assert_eq!(u32::from_le_bytes(d[24..28].try_into().unwrap()) & 0o170000, 0o040000);
    let x = abi::statx(&m);
    assert_eq!(u64::from_le_bytes(x[40..48].try_into().unwrap()), 1234);

    let mut buf = [0u8; 64];
    let n = abi::dirent64(&mut buf, 1, 1, MetaKind::Dir, b"notes").unwrap();
    assert_eq!(n % 8, 0);
    assert_eq!(n, 32);
    assert_eq!(buf[18], 4);
    assert_eq!(&buf[19..25], b"notes\0");
    assert_eq!(abi::dirent64(&mut buf[..20], 1, 1, MetaKind::File, b"a"), None);

    let u = abi::uname();
    assert_eq!(&u[..6], b"Linux\0");
    assert_eq!(&u[4 * 65..4 * 65 + 7], b"x86_64\0");

    let home = Path::from_str("/arcane/home").unwrap();
    assert_eq!(abi::path(&home, b"/dev/null"), Ok(Target::Null));
    for (name, is) in [
        ("/dev/tty", Some(Target::Tty)),
        ("/dev/console", Some(Target::Console)),
        ("/dev/pts/ptmx", Some(Target::Ptmx)),
        ("/dev/pts/0", Some(Target::Pts(0))),
        ("/dev/pts/255", Some(Target::Pts(255))),
    ] {
        assert_eq!(abi::device(name), is, "{name}");
    }
    for name in ["/dev/pts/256", "/dev/pts/07", "/dev/pts/+7", "/dev/pts/7/x"] {
        assert!(matches!(abi::device(name), Some(Target::Made(_))), "{name}");
        assert!(crate::linux::procfs::find(name).is_none(), "{name}");
    }
    assert_eq!(abi::path(&home, b"a.txt"), Ok(Target::Arcane(Path::from_str("/arcane/home/a.txt").unwrap())));
    assert_eq!(abi::path(&home, b"../.."), Ok(Target::Arcane(Path::from_str("/arcane/linux").unwrap())), "/ is the Linux tree");
    assert_eq!(abi::path(&home, &[b'a'; 300]), Err(-abi::ENAMETOOLONG));
    assert_eq!(abi::path(&home, b""), Err(-abi::ENOENT));
    assert_eq!(abi::path(&home, &[0xff, 0xfe]), Err(-abi::ENOENT));

    assert_eq!(abi::read_timespec(&abi::timespec(1_500_000_000)), Some(1_500_000_000));
    let mut bad = abi::timespec(0);
    bad[8..16].copy_from_slice(&2_000_000_000i64.to_le_bytes());
    assert_eq!(abi::read_timespec(&bad), None);
}

#[test]
fn write_only_memory_can_be_read() {
    use crate::linux::elf::{may_touch, PROT_EXEC, PROT_READ, PROT_WRITE};
    assert!(may_touch(PROT_WRITE, false) && may_touch(PROT_WRITE, true));
    assert!(may_touch(PROT_READ, false) && !may_touch(PROT_READ, true));
    assert!(may_touch(PROT_EXEC, false) && !may_touch(PROT_EXEC, true));
    assert!(!may_touch(0, false) && !may_touch(0, true));
}

#[test]
fn private_memfd_areas_keep_their_pages_when_split() {
    let mut v = Vmas::new();
    let base = MMAP_BASE - PAGE;
    v.add(MMAP_BASE, 3 * PAGE, PROT_READ | PROT_WRITE, Kind::Private { mem: 4, gen: 2, base }).unwrap();
    v.protect(MMAP_BASE + PAGE, PAGE, PROT_READ).unwrap();
    let k = v.find(MMAP_BASE + 2 * PAGE).unwrap().kind;
    assert_eq!(k.private_page(MMAP_BASE + 2 * PAGE), Some((4, 2, 3)));
    assert_eq!(k.shared_page(MMAP_BASE + 2 * PAGE), None, "never written through to the memfd");
    assert_eq!(k.memfd(), Some((4, 2)));
    assert_eq!(Kind::Anon.memfd(), None);
}

#[test]
fn moves_right_become_spaces() {
    use crate::linux::term::{Out, Term};
    let show = |input: &[u8]| {
        let mut t = Term::default();
        let mut out = Vec::new();
        for b in input {
            match t.feed(*b) {
                Out::Byte(c) => out.push(c),
                Out::Spaces(n) => out.extend(core::iter::repeat_n(b' ', n as usize)),
                Out::Nothing => {}
            }
        }
        out
    };
    // What Wine's console writes for "win: ok".
    // Titles, questions and the like go whole, whatever is in them.
    assert_eq!(show(b"a\x1b]2;title\x07b\x1b]52;c;?\x1b\\c\x1bP+q43\x1b\\d\x1b[48:2::1:2:3me\x08\x07"), b"abcde");
    assert_eq!(show(b"\x1b[?25lw\x1b[?25hin:\x1b[?25l\x1b[K\x1b[1C\x1b[?25hok"), b"win: ok");
    assert_eq!(show(b"a\x1b[Cb\x1b[3Cc"), b"a b   c", "no number: one");
    assert_eq!(show(b"\x1b[2;5Cx"), b"  x", "the first number counts");
    assert_eq!(show(b"\x1b[99999C").len(), 200, "bounded");
    assert_eq!(show(b"\x1b[31mred\x1b[0m \x1b(Bplain"), b"red plain", "colours and charsets dropped");
}

/// A program kept apart names only what it is shown.
#[test]
fn a_view_shows_only_its_places() {
    use super::view::{self, View};
    let parse = |text: &str| {
        let mut v = View::EMPTY;
        v.read(text).map(|_| v)
    };
    let text = "root\t/arcane/flat/data/a\nsee\t/app\t/arcane/flat/app/a/1/files\nsee\t/usr\t/arcane/flat/runtime/r/files\n\
        open\t/arcane/home\t/arcane/home\nfile\t/arcane/usb/usb0/a b.txt\t/arcane/usb/usb0/a b.txt\nnet\nrun\t/app/bin/a\n";
    let v = parse(text).unwrap();
    assert!(v.net && !v.sound);
    let home = Path::from_str("/arcane/home").unwrap();
    assert_eq!(view::path(Some(&v), &home, b"/dev/snd/pcmC0D0c"), Err(-abi::ENOENT), "no microphone unless it is said");
    let heard = parse("root\t/arcane/flat/data/a\nsound\n").unwrap();
    assert_eq!(view::path(Some(&heard), &home, b"/dev/snd/pcmC0D0c"), Ok(Target::Snd(super::abi::Snd::Record)));
    assert_eq!(view::path(Some(&heard), &home, b"/dev/video0"), Err(-abi::ENOENT), "nor a camera");
    assert_eq!(view::path(Some(&parse("root\t/arcane/flat/data/a\ncamera\n").unwrap()), &home, b"/dev/video0"), Ok(Target::Camera));
    // The host's GPU is for programs that are not kept apart.
    assert_eq!(view::path(Some(&heard), &home, b"/dev/dri/renderD128"), Err(-super::abi::ENOENT));
    assert_eq!(view::path(None, &home, b"/dev/dri/renderD128"), Ok(Target::Gpu));
    assert!(v.net);
    for (folder, used) in [("/arcane/flat", true), ("/arcane/flat/app/a/1", true), ("/arcane/flat/app/a/10", false), ("/arcane/flat/app/a/1/f", false), ("/arcane/flat/data/a", true)] {
        assert_eq!(v.uses(folder), used, "{folder}");
    }
    // Started once more, it is in the same view, with the file it is to open.
    let running = parse(text).unwrap();
    let again = |more: &str| parse(&text.replace("net\n", more)).unwrap();
    assert!(running.show(&Path::from_str("/arcane/usb/usb1").unwrap(), true));
    assert!(running.takes(&again("net\nfile\t/arcane/usb/usb0/c\t/arcane/usb/usb0/c\n")) && running.open("/arcane/usb/usb0/c"));
    for other in ["", "net\nsound\n", "net\nsee\t/x\t/arcane/flat/x\n", "net\nfile\t/arcane/system/x\t/arcane/system/x\n"] {
        assert!(!running.takes(&again(other)), "{other}");
    }
    assert!(!running.takes(&parse(&text.replace("a/1", "a/2")).unwrap()), "a new version");
    assert!(!running.takes(&parse(&text.replace("data/a", "data/b")).unwrap()));

    let root = Path::from_str("/arcane/flat/data/a").unwrap();
    let links = [
        ("/arcane/flat/data/a/lib", "usr/lib"),
        ("/arcane/flat/data/a/out", "../../../../arcane/system/x"),
        ("/arcane/flat/runtime/r/files/lib/up", "../../../../../../arcane/linux/x"),
        ("/arcane/flat/runtime/r/files/lib/abs", "/arcane/flat/app/other"),
        ("/arcane/home/l", "/etc/passwd"),
        // Above what is shown: never looked at.
        ("/arcane/flat", "/nowhere"),
    ];
    let at = |cwd: &Path, p: &str, last: bool| {
        let mut link = |at: &str, buf: &mut [u8]| {
            let (_, to) = links.iter().find(|(l, _)| *l == at)?;
            buf[..to.len()].copy_from_slice(to.as_bytes());
            Some(to.len())
        };
        match abi::follow(Some(&v), cwd, p.as_bytes(), last, &mut link).unwrap() {
            Target::Arcane(p) => p.as_str().to_string(),
            other => format!("{other:?}"),
        }
    };
    let its = |p: &str| at(&root, p, true);
    for (p, to) in [
        ("/", "/arcane/flat/data/a"),
        ("tmp/x", "/arcane/flat/data/a/tmp/x"),
        ("/app/bin/a", "/arcane/flat/app/a/1/files/bin/a"),
        ("/lib/x.so", "/arcane/flat/runtime/r/files/lib/x.so"),
        ("/lib/up", "/arcane/flat/data/a/arcane/linux/x"),
        ("/lib/abs", "/arcane/flat/data/a/arcane/flat/app/other"),
        ("/out", "/arcane/flat/data/a/arcane/system/x"),
        ("/application", "/arcane/flat/data/a/application"),
        ("/../../arcane/system/account.txt", "/arcane/flat/data/a/arcane/system/account.txt"),
        ("/arcane/linux/tmp/x", "/arcane/flat/data/a/arcane/linux/tmp/x"),
        ("/arcane/home/x", "/arcane/home/x"),
        ("/arcane/home/l", "/arcane/flat/data/a/etc/passwd"),
        ("/arcane/homes", "/arcane/flat/data/a/arcane/homes"),
        ("/arcane/usb/usb0/a b.txt", "/arcane/usb/usb0/a b.txt"),
        ("/arcane/usb/usb0/b", "/arcane/flat/data/a/arcane/usb/usb0/b"),
        ("/dev/null", "Null"),
    ] {
        assert_eq!(its(p), to, "{p}");
    }
    assert_eq!(at(&root, "/lib", false), "/arcane/flat/data/a/lib");
    // Gamepads: only if it is shown their folder.
    let pad = |v: &View| view::path(Some(v), &root, b"/dev/input/event1");
    assert_eq!(pad(&v), Err(-abi::ENOENT));
    assert_eq!(pad(&parse(&format!("{text}see\t/dev/input\t{}\n", abi::PADS)).unwrap()), Ok(Target::Pad(1)));
    assert_eq!(abi::device("/dev/input/event0"), Some(Target::Pad(0)));
    for p in ["/dev/input/event10", "/dev/input/mice"] {
        assert!(super::procfs::find(p).is_none(), "{p}");
    }
    // From one of its folders, and back to what it calls it.
    let lib = Path::from_str("/arcane/flat/runtime/r/files/lib").unwrap();
    assert_eq!(at(&lib, "../bin/x", true), "/arcane/flat/runtime/r/files/bin/x");
    assert_eq!(at(&lib, "../../tmp", true), "/arcane/flat/data/a/tmp");
    for (p, name) in [("/arcane/flat/runtime/r/files", "/usr"), ("/arcane/flat/data/a", "/"), ("/arcane/flat/data/a/tmp", "/tmp"), ("/arcane/home/x", "/arcane/home/x"), ("/arcane/system", "/")] {
        assert_eq!(view::shown(Some(&v), p).as_str(), name);
    }
    for p in ["/arcane/flat/data/a/x", "/arcane/home/x", "/arcane/usb/usb0/a b.txt"] {
        assert!(v.may_change(p), "{p}");
    }
    for p in ["/arcane/flat/data/a", "/arcane/home", "/arcane/flat/app/a/1/files/x", "/arcane/flat/runtime/r/files", "/arcane/flat/data/b", "/arcane/system/x"] {
        assert!(!v.may_change(p), "{p}");
    }
    // Shown while it runs: a file, then a folder; never what holds the
    // account.
    let p = |s: &str| Path::from_str(s).unwrap();
    assert!(v.show(&p("/arcane/usb/usb0/c"), false) && v.show(&p("/arcane/usb/d"), true) && v.show(&p("/arcane/home/x"), false));
    assert_eq!(its("/arcane/usb/usb0/c"), "/arcane/usb/usb0/c");
    assert!(v.may_change("/arcane/usb/usb0/c") && v.may_change("/arcane/usb/d/e") && !v.may_change("/arcane/usb/d"));
    for no in ["/", "/arcane", "/arcane/system", "/arcane/flat", "/arcane/flat/app/a", "/arcane/linux", "/arcane/linux/tmp/x", "/arcane/homes"] {
        assert!(!v.show(&p(no), true) && !v.show(&p(no), false), "{no}");
    }
    assert_eq!((0..99).filter(|i| v.show(&p(&format!("/arcane/usb/f{i}")), false)).count(), view::MOUNTS - 6);
    assert_eq!(v.bus, 0);
    assert!(!v.is_bus(&root, view::BUS.as_bytes()));
    let b = parse("root\t/arcane/flat/data/a\nbus\n").unwrap();
    assert!(b.is_bus(&root, b"/run/user/../user/1000/bus") && b.is_bus(&root, b"run/user/1000/bus"));
    assert!(!b.is_bus(&root, b"/run/user/1000/wayland-0"));
    assert!(v.open("/arcane/home") && !v.open("/arcane/flat/app/a/1/files"));
    for bad in ["", "root\t/", "root\t/arcane", "root\t/a/../b", "see\t/app\t/x", "root\t/a\nsee\t/app", "root\t/a\nopen\t/x\t/arcane/system", "root\t/a\nopen\t/\t/b",
        "root\t/a\nfile\t/x\t/arcane/system/account.txt"] {
        assert!(parse(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn elf_says_what_is_run() {
    const GNU_STACK: u32 = 0x6474_E551;
    let of = |b: &[u8]| elf::parse(b, SIZE).map(|i| (i.exec_stack, i.exec_all)).unwrap();
    let flags64 = 64 + 5 * 56 + 4;
    let mut b = header(3, Some(GNU_STACK));
    assert_eq!(of(&b), (false, false));
    b[flags64] = 7;
    assert_eq!(of(&b), (true, false));
    assert_eq!(of(&header(3, None)), (false, false), "an x86_64 program that says nothing");
    // An i386 one that says nothing is from before anyone asked.
    let mut b = header32(3, 3);
    assert_eq!(of(&b), (false, true));
    b[52..56].copy_from_slice(&GNU_STACK.to_le_bytes());
    assert_eq!(of(&b), (false, false));
    b[52 + 24] = 7;
    assert_eq!(of(&b), (true, false));

    // Not present; read; written; run.
    assert!(elf::may_fault(PROT_READ, 4) && !elf::may_fault(PROT_READ, 7) && !elf::may_fault(PROT_READ | PROT_WRITE, 0x15));
    assert!(elf::may_fault(PROT_READ | PROT_EXEC, 0x14) && !elf::may_fault(0, 4));
}

#[test]
fn places_are_random_and_apart() {
    for bits32 in [false, true] {
        assert_eq!(Layout::new(&[0; 24], bits32), Layout::default());
        let l = Layout::new(&[0xFF; 24], bits32);
        for v in [l.image, l.mmap, l.interp, l.stack, l.brk] {
            assert!(v > 0 && v % PAGE == 0);
        }
        assert!(l.start < PAGE && l.start % 16 == 0);
        assert!(!bits32 || l.image < 1 << 20 && l.stack < 1 << 20);
    }
    let img = elf::parse(&header(3, None), SIZE).unwrap();
    let up = img.moved(5 * PAGE);
    assert_eq!((up.entry, up.phdr, up.end), (img.entry + 5 * PAGE, img.phdr + 5 * PAGE, img.end + 5 * PAGE));
    assert_eq!(up.loads()[3].vaddr, img.loads()[3].vaddr + 5 * PAGE);

    let mut v = Vmas::new();
    let from = MMAP_BASE + 77 * PAGE;
    v.look_from(from);
    assert_eq!(v.free_range(PAGE), Some(from));
    // What only fits before it goes there.
    assert_eq!(v.free_range(MMAP_END - MMAP_BASE), Some(MMAP_BASE));
    v.look_from(MMAP_END);
    assert_eq!(v.free_range(PAGE), Some(MMAP_BASE));
}
