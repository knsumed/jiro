//! exFAT, on images made by the real mkfs.exfat and exfat-fuse
//! (tools/make-exfat-fixtures.sh), and checked by the real fsck.exfat when
//! it is there.

use super::*;

const ALL: [(&str, u32); 2] = [("exfat", 0), ("exfat-mbr", 2048)];

fn image(name: &str) -> Sparse {
    Sparse::new(match name {
        "exfat" => include_bytes!("../fixtures/exfat.sparse"),
        _ => include_bytes!("../fixtures/exfat-mbr.sparse"),
    })
}

fn open(d: Sparse) -> Exfat<Sparse> {
    Exfat::mount(d).map_err(|(_, e)| e).unwrap()
}

fn names(f: &mut Exfat<Sparse>, path: &str) -> Vec<String> {
    let mut v = Vec::new();
    f.list(path, &mut |n, folder| v.push(if folder { format!("{n}/") } else { n.to_string() })).unwrap();
    v
}

fn whole(f: &mut Exfat<Sparse>, path: &str) -> Vec<u8> {
    let mut v = vec![0; f.find(path).unwrap().size as usize + 10];
    let n = f.read(path, 0, &mut v).unwrap();
    v.truncate(n);
    v
}

fn pieces() -> Vec<u8> {
    (0..9000u32).map(|i| (i * 13) as u8).collect()
}

/// Every cluster of every thing is used once and marked so; and the real
/// fsck.exfat finds the volume sound. Clusters marked used by nothing.
fn sound(f: &mut Exfat<Sparse>, name: &str, what: &str) -> u32 {
    let lost = f.apart(what);
    let Some(fsck) = tool("fsck.exfat") else { return lost };
    let start = ALL.iter().find(|a| a.0 == name).unwrap().1;
    let img = dump_from(f.disk(), start, name);
    let out = std::process::Command::new(fsck).arg("-n").arg(&img).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && said.contains(": clean."), "{name}: {what}: {said}");
    std::fs::remove_file(img).unwrap();
    lost
}

#[test]
fn what_is_on_them() {
    for (name, _) in ALL {
        let mut f = open(image(name));
        assert_eq!(names(&mut f, ""), ["hello.txt", "A long file name.txt", "Photos/", "big.bin", "pieces.bin"], "{name}");
        assert_eq!(names(&mut f, "photos"), ["été à Paris.txt"], "{name}");
        assert_eq!(whole(&mut f, "HELLO.txt"), b"hello from an exFAT stick\n", "{name}");
        // Capitals as the volume's own table has them.
        assert_eq!(whole(&mut f, "/PHOTOS/ÉTÉ À PARIS.TXT"), b"summer\n", "{name}");
        assert_eq!(whole(&mut f, "big.bin"), big(), "{name}");
        assert_eq!(whole(&mut f, "pieces.bin"), pieces(), "{name}");
        for (path, e) in [("nothing", Error::NotFound), ("Photos/no", Error::NotFound), ("big.bin/x", Error::NotAFolder)] {
            assert_eq!(f.find(path), Err(e), "{name}: {path}");
        }
        assert_eq!(f.read("Photos", 0, &mut [0; 4]), Err(Error::IsAFolder));
        assert_eq!(f.list("big.bin", &mut |_, _| ()), Err(Error::NotAFolder));
        assert_eq!(sound(&mut f, name, "as made"), 0);
    }
}

#[test]
fn any_part_of_a_file() {
    for (name, _) in ALL {
        let mut f = open(image(name));
        for (path, want) in [("big.bin", big()), ("pieces.bin", pieces())] {
            for (at, n) in [(0, 1), (511, 2), (512, 512), (4095, 4098), (8999, 5), (100, 8000), (3, 512), (9000, 4), (20000, 40000), (69999, 9)] {
                let mut b = vec![0xAA; n];
                let got = f.read(path, at as u32, &mut b).unwrap();
                let end = want.len().min(at + n);
                assert_eq!(b[..got], want[at.min(end)..end], "{name}: {path}: {at} {n}");
            }
        }
    }
}

#[test]
fn a_fat_stick_is_not_one_and_the_other_way() {
    assert!(matches!(Exfat::mount(fixture("fat32")), Err((_, Error::NotFat))));
    assert!(matches!(Exfat::mount(fixture("fat16-mbr")), Err((_, Error::NotFat))));
    for (name, _) in ALL {
        assert!(matches!(Fat::mount(image(name)), Err((_, Error::NotFat))), "{name}");
    }
}

#[test]
fn files_are_made_replaced_added_to_and_changed() {
    for (name, _) in ALL {
        let mut f = open(image(name));
        let long = data(70000, 1);
        f.change(Change::Write("new.txt", b"made by jinxed\n")).unwrap();
        f.change(Change::Write("Photos/A new, long name: ".trim_end_matches(": "), &long)).unwrap();
        f.change(Change::Write("empty", b"")).unwrap();
        f.change(Change::Write("Œuvre 日本 🎉.txt", b"any name\n")).unwrap();
        f.change(Change::Write("big.bin", b"small now")).unwrap();
        f.change(Change::Write("HELLO.TXT", &long)).unwrap();
        assert_eq!(whole(&mut f, "NEW.TXT"), b"made by jinxed\n");
        assert_eq!(whole(&mut f, "photos/a new, long name"), long);
        assert_eq!(whole(&mut f, "œuvre 日本 🎉.TXT"), b"any name\n");
        assert_eq!(whole(&mut f, "big.bin"), b"small now");
        assert_eq!(whole(&mut f, "hello.txt"), long);
        assert_eq!(names(&mut f, "")[0], "hello.txt", "{name}: replaced, its name kept");
        assert_eq!(f.find("empty").unwrap().size, 0);
        assert_eq!(sound(&mut f, name, "written"), 0);

        // At the end: of an empty file, of one in a row, of one in pieces.
        for (path, was) in [("empty", vec![]), ("A long file name.txt", b"a long name\n".to_vec()), ("pieces.bin", pieces()), ("made", vec![])] {
            let mut want = was;
            for (i, n) in [1usize, 504, 512, 9000, 0, 7].into_iter().enumerate() {
                let more = data(n, i as u32);
                f.change(Change::Append(path, &more)).unwrap();
                want.extend_from_slice(&more);
                assert_eq!(whole(&mut f, path), want, "{name}: {path}: {i}");
            }
        }
        assert_eq!(sound(&mut f, name, "added to"), 0);

        // Inside.
        let mut want = long.clone();
        let piece = data(5000, 9);
        f.change(Change::Put("hello.txt", 1000, &piece)).unwrap();
        want[1000..6000].copy_from_slice(&piece);
        f.change(Change::Put("hello.txt", 69999, b"!")).unwrap();
        want[69999] = b'!';
        assert_eq!(f.change(Change::Put("hello.txt", 69999, b"!!")), Err(Error::Outside));
        let mut again = open(f.disk().clone_sparse());
        assert_eq!(whole(&mut again, "hello.txt"), want, "{name}");
        assert_eq!(sound(&mut again, name, "changed inside"), 0);
    }
}

#[test]
fn folders_and_names() {
    for (name, _) in ALL {
        let mut f = open(image(name));
        f.change(Change::Folder("Trip")).unwrap();
        assert_eq!(f.change(Change::Folder("TRIP")), Err(Error::Exists));
        assert_eq!(f.change(Change::Write("trip", b"")), Err(Error::IsAFolder));
        assert_eq!(f.change(Change::Folder("no/way")), Err(Error::NotFound));
        for bad in ["a:b", "a?", "end.", "end ", "a\\b", "Trip/..", &"n".repeat(256)] {
            assert_eq!(f.change(Change::Write(bad, b"x")), Err(Error::BadName), "{name}: {bad}");
            assert_eq!(f.change(Change::Rename("hello.txt", bad)), Err(Error::BadName), "{name}: {bad}");
        }
        // Enough to grow the folder and the root by many clusters.
        let long = "n".repeat(240);
        for i in 0..60 {
            f.change(Change::Write(&format!("Trip/{long}{i}"), format!("{i}").as_bytes())).unwrap();
            f.change(Change::Write(&format!("{long}{i}"), format!("{i}").as_bytes())).unwrap();
        }
        assert_eq!(names(&mut f, "Trip").len(), 60);
        assert_eq!(whole(&mut f, &format!("trip/{long}59")), b"59");
        // (fsck.exfat 1.2 misreads entries across 512-byte clusters, also
        // those exfat-fuse wrote.)
        let sound = |f: &mut Exfat<Sparse>, what| if name == "exfat" { sound(f, name, what) } else { f.apart(what) };
        assert_eq!(sound(&mut f, "many files"), 0);
        assert_eq!(f.change(Change::Delete("Trip")), Err(Error::NotEmpty));
        for i in 0..60 {
            f.change(Change::Delete(&format!("Trip/{long}{i}"))).unwrap();
        }

        f.change(Change::Rename("Photos", "Trip/Pictures")).unwrap();
        f.change(Change::Rename("trip/pictures/été à Paris.txt", "Trip/Pictures/ÉTÉ.txt")).unwrap();
        f.change(Change::Rename("trip/pictures/ÉTÉ.txt", "Trip/Pictures/été.txt")).unwrap();
        assert_eq!(names(&mut f, "Trip/Pictures"), ["été.txt"], "{name}: only its case changed");
        assert_eq!(f.change(Change::Rename("Trip", "Trip/Pictures/x")), Err(Error::IntoItself));
        assert_eq!(f.change(Change::Rename("Trip", "trip/x")), Err(Error::IntoItself));
        assert_eq!(f.change(Change::Rename("hello.txt", "big.bin")), Err(Error::Exists));
        f.change(Change::Rename("Trip", "TRIP")).unwrap();
        f.change(Change::Rename("big.bin", "TRIP/large.bin")).unwrap();
        assert_eq!(whole(&mut f, "trip/large.bin"), big());
        assert_eq!(whole(&mut f, "trip/pictures/été.txt"), b"summer\n");
        assert_eq!(f.find("big.bin"), Err(Error::NotFound));
        assert_eq!(sound(&mut f, "renamed"), 0);
        f.change(Change::Delete("trip/large.bin")).unwrap();
        f.change(Change::Delete("trip/pictures/été.txt")).unwrap();
        f.change(Change::Delete("trip/pictures")).unwrap();
        f.change(Change::Delete("trip")).unwrap();
        f.change(Change::Delete("pieces.bin")).unwrap();
        assert_eq!(sound(&mut f, "deleted"), 0);
    }
}

#[test]
fn a_full_stick_says_so_and_keeps_what_it_had() {
    let mut f = open(image("exfat-mbr"));
    let free = f.free_count();
    let much = data((free as usize + 1) * 512, 3);
    assert_eq!(f.change(Change::Write("much", &much)), Err(Error::Full));
    assert_eq!(f.change(Change::Write("big.bin", &much)), Err(Error::Full));
    assert_eq!(f.change(Change::Append("pieces.bin", &much)), Err(Error::Full));
    assert_eq!(f.free_count(), free);
    assert_eq!(whole(&mut f, "big.bin"), big());
    assert_eq!(whole(&mut f, "pieces.bin"), pieces());
    // To the last cluster.
    f.change(Change::Write("much", &much[..free as usize * 512])).unwrap();
    assert_eq!(f.free_count(), 0);
    assert_eq!(f.change(Change::Folder("x")), Err(Error::Full));
    assert_eq!(whole(&mut f, "much"), much[..free as usize * 512]);
    assert_eq!(sound(&mut f, "exfat-mbr", "full"), 0);
    f.change(Change::Delete("much")).unwrap();
    assert_eq!(f.free_count(), free);
}

/// Every change, cut after any number of sectors written, or out of time
/// after any number of steps: no cluster is given twice, every other file
/// is whole, and the volume reads.
#[test]
fn a_change_cut_short_anywhere_loses_nothing_else() {
    let long = data(3000, 5);
    let changes = [
        Change::Write("new", &long),
        Change::Write("pieces.bin", &long),
        Change::Append("A long file name.txt", &long),
        Change::Append("pieces.bin", &long),
        Change::Folder("Photos/more"),
        Change::Delete("pieces.bin"),
        Change::Rename("pieces.bin", "Photos/p"),
        Change::Rename("pieces.bin", "PIECES.BIN"),
    ];
    for c in changes {
        for slow in [false, true] {
            for n in 0.. {
                let mut d = image("exfat-mbr");
                d.broken = (!slow).then_some(n);
                let mut f = open(d);
                f.disk_mut().renew();
                f.disk_mut().budget = slow.then_some(n);
                let r = f.change(c);
                let what = format!("{c:.0?} cut at {n} ({slow})");
                let mut d = f.disk().clone_sparse();
                d.broken = None;
                let dirty = d.get(2048)[106] & 2 != 0;
                let mut f = open(d);
                f.apart(&what);
                assert_eq!(whole(&mut f, "big.bin"), big(), "{what}");
                assert_eq!(whole(&mut f, "hello.txt"), b"hello from an exFAT stick\n", "{what}");
                assert_eq!(names(&mut f, "Photos")[0], "été à Paris.txt", "{what}");
                if !matches!(c, Change::Write(..) | Change::Delete(_)) {
                    let mut p = Vec::new();
                    for path in ["pieces.bin", "Photos/p"] {
                        if f.find(path).is_ok() {
                            p = whole(&mut f, path);
                        }
                    }
                    // (Only its case changes: the old entries go first. Cut
                    // there, the file's clusters stay marked used.)
                    let gone = matches!(c, Change::Rename(_, "PIECES.BIN")) && p.is_empty();
                    assert!(gone || p.starts_with(&pieces()), "{what}");
                }
                if r.is_ok() {
                    assert!(!dirty, "{what}: marked clean after");
                    break;
                }
                assert!(n < 400, "{what}");
            }
        }
    }
}

#[test]
fn entries_that_point_anywhere_change_nothing_else() {
    for (name, _) in ALL {
        let f = open(image(name));
        let (root, bitmap, clusters) = f.own();
        for first in [0, 1, root, bitmap, clusters + 1, clusters + 2, u32::MAX] {
            for run in [1u8, 3] {
                for size in [1u64, 70000, 1 << 32, u64::MAX] {
                    let mut d = image(name);
                    let (lba, at) = open(d.clone_sparse()).stream("big.bin");
                    d.put(lba, at + 1, &[run]);
                    d.put(lba, at + 8, &size.to_le_bytes());
                    d.put(lba, at + 20, &first.to_le_bytes());
                    d.put(lba, at + 24, &size.to_le_bytes());
                    let mut f = open(d);
                    let mut before = f.disk().sectors.clone();
                    before.retain(|_, s| *s != [0; SECTOR]);
                    let what = format!("{name}: {first} {run} {size}");
                    let _ = f.read("big.bin", 0, &mut vec![0; 80000]);
                    for c in [Change::Write("big.bin", b"x"), Change::Append("big.bin", b"x"), Change::Put("big.bin", 0, b"x"), Change::Delete("big.bin")] {
                        assert!(f.change(c).is_err(), "{what}: {c:?}");
                    }
                    let mut after = f.disk().sectors.clone();
                    after.retain(|_, s| *s != [0; SECTOR]);
                    assert!(before == after, "{what}: something was written");
                }
            }
        }
    }
}

#[test]
fn a_folder_that_holds_one_above_it_is_broken() {
    let mut d = image("exfat");
    let (lba, at) = open(d.clone_sparse()).stream("Photos");
    let first: [u8; 4] = d.get(lba)[at + 20..at + 24].try_into().unwrap();
    let root = open(image("exfat")).own().0;
    // Photos holds itself, or the root.
    for above in [first, root.to_le_bytes()] {
        let mut f = open(d.clone_sparse());
        f.change(Change::Folder("Photos/in")).unwrap();
        let mut e = f.disk().clone_sparse();
        let (l, a) = f.stream("Photos/in");
        e.put(l, a + 20, &above);
        let mut f = open(e);
        assert_eq!(f.find("Photos/in"), Err(Error::Broken));
        assert_eq!(f.change(Change::Delete("Photos/in/hello.txt")), Err(Error::Broken));
    }
    // A folder said to be endless ends.
    d.put(lba, at + 24, &u64::MAX.to_le_bytes());
    let mut f = open(d);
    let _ = f.find("Photos/nothing");
    assert!(f.disk().reads < 40000, "{} reads", f.disk().reads);
}

#[test]
fn what_was_never_written_reads_as_zeros() {
    let mut d = image("exfat");
    let (lba, at) = open(d.clone_sparse()).stream("big.bin");
    d.put(lba, at + 8, &1000u64.to_le_bytes());
    let mut f = open(d);
    let got = whole(&mut f, "big.bin");
    assert_eq!(got.len(), 70000);
    assert_eq!(got[..1000], big()[..1000]);
    assert!(got[1000..].iter().all(|&b| b == 0));
    // Not made whole by writing past it.
    assert_eq!(f.change(Change::Append("big.bin", b"x")), Err(Error::Broken));
    assert_eq!(f.change(Change::Put("big.bin", 5, b"x")), Err(Error::Broken));
}

/// Bytes changed anywhere in what describes the volume: no panic, and no
/// endless loop.
#[test]
fn damaged_volumes_do_not_panic() {
    let base = image("exfat-mbr");
    let mut seed = 0x1234_5678u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let lbas: Vec<u64> = base.sectors.keys().copied().collect();
    let root = open(base.clone_sparse()).stream("hello.txt").0;
    for _ in 0..3000 {
        let mut d = base.clone_sparse();
        for _ in 0..1 + next() % 6 {
            let lba = match next() % 4 {
                0 => 2048,
                1 => lbas[next() as usize % lbas.len()],
                _ => root,
            };
            let v = [0, 1, 0x7F, 0x80, 0xFF, next() as u8][next() as usize % 6];
            d.put(lba, next() as usize % SECTOR, &[v]);
        }
        let Ok(mut f) = Exfat::mount(d) else { continue };
        let _ = f.list("", &mut |_, _| ());
        let _ = f.list("Photos", &mut |_, _| ());
        let _ = f.read("pieces.bin", 700, &mut [0; 9000]);
        let _ = f.read("big.bin", 700, &mut [0; 9000]);
        for c in [Change::Append("pieces.bin", b"more"), Change::Rename("Photos", "p"), Change::Write("p/new", &[7; 2000]), Change::Delete("big.bin")] {
            let _ = f.change(c);
        }
        assert!(f.disk().asked < 2_000_000, "{} steps", f.disk().asked);
    }
}

/// An empty stick of `gib` GiB, with 128 KiB clusters.
fn large(gib: u32) -> Sparse {
    let count = gib << 21;
    let (spc, fat, fat_size) = (256u32, 2048u32, 65536u32);
    let heap = fat + fat_size;
    let clusters = (count - heap) / spc;
    let map = clusters.div_ceil(8);
    let map_clusters = map.div_ceil(spc * 512);
    let up = 2 + map_clusters;
    let mut d = Sparse { count: count as u64, sectors: BTreeMap::new(), reads: 0, writes: 0, broken: None, asked: 0, budget: None, shift: 0 };
    d.put(0, 3, b"EXFAT   ");
    d.put(0, 72, &(count as u64).to_le_bytes());
    for (at, v) in [(80, fat), (84, fat_size), (88, heap), (92, clusters), (96, up + 1)] {
        d.put(0, at, &v.to_le_bytes());
    }
    d.put(0, 108, &[9, 8, 1]);
    d.put(0, 510, &[0x55, 0xAA]);
    for c in 2..up + 2 {
        let v = if c + 1 < up { c + 1 } else { u32::MAX };
        d.put(fat + c / 128, (c % 128) as usize * 4, &v.to_le_bytes());
    }
    for c in 0..up {
        let s = d.get(heap + c / 4096);
        let o = (c % 4096) as usize / 8;
        d.put(heap + c / 4096, o, &[s[o] | 1 << (c % 8)]);
    }
    let root = heap + (up - 1) * spc;
    d.put(root, 0, &[0x81]);
    d.put(root, 20, &2u32.to_le_bytes());
    d.put(root, 24, &(map as u64).to_le_bytes());
    d.put(root, 32, &[0x82]);
    d.put(root, 52, &up.to_le_bytes());
    d.put(root, 56, &256u64.to_le_bytes());
    d
}

#[test]
fn a_large_stick_is_used_in_few_steps() {
    let mut f = open(large(1024));
    let much = data(32 << 20, 1);
    f.disk_mut().asked = 0;
    f.change(Change::Write("video", &much)).unwrap();
    f.change(Change::Append("video", &much)).unwrap();
    let asked = f.disk().asked;
    assert!(asked < 400, "{asked} steps to write");
    f.disk_mut().asked = 0;
    assert_eq!(whole(&mut f, "video")[32 << 20..], much);
    f.change(Change::Delete("video")).unwrap();
    let asked = f.disk().asked;
    assert!(asked < 400, "{asked} steps to read and delete");
    f.apart("large");
}

/// As above, past what one cluster of the bitmap covers (128 GiB here).
#[test]
fn far_into_a_large_stick_too() {
    let mut d = large(1024);
    for k in 1..=256 {
        d.put(2048 + 65536 + k, 0, &[0xFF; 512]);
    }
    let mut f = open(d);
    let much = data(32 << 20, 1);
    f.change(Change::Write("video", &much)).unwrap();
    f.disk_mut().asked = 0;
    f.change(Change::Put("video", 5, b"x")).unwrap();
    f.change(Change::Delete("video")).unwrap();
    let asked = f.disk().asked;
    assert!(asked < 200, "{asked} steps to change and delete");
}

#[test]
fn a_folder_with_no_cluster_is_empty() {
    let mut f = open(image("exfat"));
    f.change(Change::Folder("z")).unwrap();
    let (lba, at) = f.stream("z");
    let d = f.disk_mut();
    d.put(lba, at + 1, &[1]);
    d.put(lba, at + 8, &[0; 8]);
    d.put(lba, at + 20, &[0; 12]);
    let copy = f.disk().clone_sparse();
    let mut f = open(copy);
    f.list("z", &mut |_, _| panic!("nothing in it")).unwrap();
    f.change(Change::Write("z/a", b"x")).unwrap();
    assert_eq!(whole(&mut f, "z/a"), b"x");
}

#[test]
fn a_volume_that_counts_in_4096_byte_sectors() {
    let mut d = image("exfat");
    let s = d.get(0);
    // The same volume, said in larger sectors.
    d.put(0, 72, &(131072u64 / 8).to_le_bytes());
    for at in [80, 84, 88] {
        assert_eq!(u32_at(&s, at) % 8, 0);
        d.put(0, at, &(u32_at(&s, at) / 8).to_le_bytes());
    }
    d.put(0, 108, &[12, s[109] - 3]);
    let mut f = open(d.clone_sparse());
    assert_eq!(whole(&mut f, "pieces.bin"), pieces());
    f.change(Change::Folder("in")).unwrap();
    f.change(Change::Write("in/a long name.txt", &big())).unwrap();
    assert_eq!(whole(&mut f, "in/a long name.txt"), big());
    assert_eq!(f.apart("4096-byte sectors"), 0);
    for lie in [[8, 0], [13, 0], [12, 14], [255, 255], [9, 3]] {
        d.put(0, 108, &lie);
        assert!(Exfat::mount(d.clone_sparse()).is_err(), "{lie:?}");
    }
}

#[test]
fn a_partition_past_2_tib() {
    for (name, start) in ALL {
        let mut f = open(far(&image(name), start as u64));
        let mut old = open(image(name));
        assert_eq!(names(&mut f, ""), names(&mut old, ""), "{name}");
        for f in [&mut f, &mut old] {
            f.change(Change::Write("Photos/new.bin", &big())).unwrap();
            assert!(whole(f, "photos/new.bin") == big());
        }
        assert!(far(old.disk(), start as u64).sectors == f.disk().sectors, "{name}: the same, further on");
    }
}
