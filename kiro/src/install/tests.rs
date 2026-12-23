use std::cell::RefCell;
use std::rc::Rc;
use std::vec::Vec;

use jfs::mem::MemDisk;

use super::*;

/// Part of a disk in memory shared by the whole-disk view and the
/// partition view, as kiro's two drives share the ATA disk.
#[derive(Clone)]
struct Shared {
    bytes: Rc<RefCell<Vec<u8>>>,
    start: u32,
    sectors: u32,
    fail_at: Option<u32>,
}

impl Shared {
    fn disk(sectors: u32) -> Shared {
        Shared { bytes: Rc::new(RefCell::new(vec![0xAB; sectors as usize * SECTOR])), start: 0, sectors, fail_at: None }
    }

    fn part(&self, start: u32) -> Shared {
        Shared { start, sectors: self.sectors - start, ..self.clone() }
    }
}

impl Disk for Shared {
    fn sectors(&self) -> u32 {
        self.sectors
    }

    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        if lba >= self.sectors {
            return Err(Error::Io);
        }
        let at = (self.start + lba) as usize * SECTOR;
        buf.copy_from_slice(&self.bytes.borrow()[at..at + SECTOR]);
        Ok(())
    }

    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error> {
        if lba >= self.sectors || self.fail_at == Some(self.start + lba) {
            return Err(Error::Io);
        }
        let at = (self.start + lba) as usize * SECTOR;
        self.bytes.borrow_mut()[at..at + SECTOR].copy_from_slice(buf);
        Ok(())
    }
}

fn leak_table() -> &'static mut Table {
    Table::leaked(1024)
}

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u32 * 7 + seed as u32 * 13 + (i >> 9) as u32) as u8).collect()
}

const FILES: [(&str, usize, u8); 7] = [
    (EFI_PATH, 3000, 1),
    (KIRO_PATH, 20000, 2),
    ("/jiro/system/programs/paint.jx", CHUNK * 2 + 5, 3),
    ("/jiro/system/programs/hello.jx", 700, 4),
    ("/jiro/home/empty.txt", 0, 5),
    ("/jiro/home/a/b/deep.txt", 33, 6),
    ("/jiro/system/appearance.txt", 13, 7),
];

/// A source like jiro.iso's image, with an account file that must not be
/// copied.
fn source() -> Volume<'static, MemDisk> {
    let mut v = Volume::format(MemDisk::new(2048), leak_table()).unwrap();
    for f in ["/jiro/home", "/jiro/home/a", "/jiro/home/a/b", "/jiro/system", "/jiro/system/boot", "/jiro/system/programs"] {
        v.make_folder(f).unwrap();
    }
    for (path, len, seed) in FILES {
        v.write(path, &data(len, seed)).unwrap();
    }
    v.write(account::PATH, b"jiro account 1\nold\n").unwrap();
    v
}

fn account() -> Account {
    account::make_with("pao", b"jiro-test", [7; 16], account::MIN_ROUNDS).unwrap()
}

fn run<W: Disk, T: Disk>(job: &mut Job<W, T>, src: &mut Volume<MemDisk>) -> State {
    for _ in 0..100_000 {
        match job.step(src) {
            State::Working => {}
            s => return s,
        }
    }
    panic!("the job never ends");
}

fn read_all<D: Disk>(v: &mut Volume<D>, path: &str) -> Vec<u8> {
    let size = v.info(path).unwrap().size as usize;
    let mut out = vec![0; size];
    assert_eq!(v.read(path, 0, &mut out).unwrap(), size);
    out
}

#[test]
fn installs_jiro_on_a_disk() {
    let mut src = source();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let mut job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src).unwrap();
    assert_eq!(job.files(), (0, FILES.len() as u32));
    assert_eq!(run(&mut job, &mut src), State::Done);
    assert_eq!(job.phase(), Phase::Done);
    assert_eq!(job.files(), (FILES.len() as u32, FILES.len() as u32));
    let (done, total) = job.progress();
    assert_eq!(done, total);

    // The table names the jfs partition, which mounts with every file.
    let mut first = [0u8; SECTOR];
    disk.clone().read(0, &mut first).unwrap();
    let n = mbr::MIN_SECTORS;
    assert_eq!(mbr::find_jfs(&first, n), Some((mbr::JFS_START, n - mbr::JFS_START)));
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    for (path, len, seed) in FILES {
        assert_eq!(read_all(&mut v, path), data(len, seed), "{path}");
    }
    assert_eq!(v.info("/jiro/home/a/b").unwrap().kind, Kind::Folder);

    // The new account, not the source's.
    let a = account::parse(&read_all(&mut v, account::PATH)).unwrap();
    assert_eq!(a.name(), "pao");
    assert!(account::check(&a, b"jiro-test"));

    // The EFI partition is what `esp` makes, up to its last used sector.
    let (efi, kiro) = (data(3000, 1), data(20000, 2));
    let files = esp::Files { sectors: mbr::ESP_SECTORS, efi_len: efi.len() as u32, kiro_len: kiro.len() as u32 };
    let mut read = |which: esp::File, offset: u32, out: &mut [u8; SECTOR]| {
        let f = if which == esp::File::Efi { &efi } else { &kiro };
        let at = offset as usize;
        let k = (f.len() - at).min(SECTOR);
        out[..k].copy_from_slice(&f[at..at + k]);
    };
    let bytes = disk.bytes.borrow();
    for lba in 0..esp::used(&files) {
        let at = (mbr::ESP_START + lba) as usize * SECTOR;
        assert_eq!(&bytes[at..at + SECTOR], &esp::sector(lba, &files, &mut read)[..], "esp sector {lba}");
    }
}

#[test]
fn a_disk_too_small_is_refused() {
    let src = source();
    let disk = Shared::disk(mbr::MIN_SECTORS - 1);
    let job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src);
    assert_eq!(job.err(), Some(Refused::TooSmall));
}

#[test]
fn no_boot_files_no_install() {
    let mut src = source();
    src.delete(KIRO_PATH).unwrap();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src);
    assert_eq!(job.err(), Some(Refused::NoBootFiles));
}

#[test]
fn a_failing_disk_stops_the_job() {
    for bad in [0, mbr::ESP_START + 70, mbr::JFS_START, mbr::JFS_START + 1 + jfs::default_table(mbr::MIN_SECTORS - mbr::JFS_START) + 3] {
        let mut src = source();
        let mut disk = Shared::disk(mbr::MIN_SECTORS);
        disk.fail_at = Some(bad);
        let mut job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src).unwrap();
        assert_eq!(run(&mut job, &mut src), State::Failed("cannot write the disk"), "sector {bad}");
        assert_ne!(job.phase(), Phase::Done);
        // And it stays failed.
        assert_eq!(job.step(&mut src), State::Failed("cannot write the disk"));
    }
}

#[test]
fn the_time_left() {
    assert_eq!(minutes_left(1000, 10, 100), None);
    assert_eq!(minutes_left(10_000, 0, 100), None);
    assert_eq!(minutes_left(10_000, 100, 100), None);
    assert_eq!(minutes_left(10_000, 50, 100), Some(1));
    assert_eq!(minutes_left(60_000, 25, 100), Some(3));
}

#[test]
fn a_stopped_install_never_starts_without_the_account() {
    let mut src = source();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let mut job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src).unwrap();
    let mut steps = 0;
    while job.phase() != Phase::Copy {
        assert_eq!(job.step(&mut src), State::Working);
        steps += 1;
        assert!(steps < 10_000);
    }
    for _ in 0..6 {
        job.step(&mut src);
    }
    // Power off here: the disk has no table yet, so it does not start as
    // an installed jiro, and its jfs already has the account.
    let mut first = [0u8; SECTOR];
    disk.clone().read(0, &mut first).unwrap();
    assert_eq!(mbr::find_jfs(&first, mbr::MIN_SECTORS), None);
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    let a = account::parse(&read_all(&mut v, account::PATH)).unwrap();
    assert!(account::check(&a, b"jiro-test"));
}

/// A disk with jiro, a user's files and settings, and a source with other
/// files than those it was installed from.
fn before_an_update() -> (Shared, Volume<'static, MemDisk>) {
    let mut src = source();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let mut job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    v.write("/jiro/home/mine.txt", b"mine").unwrap();
    v.write("/jiro/home/a/b/deep.txt", b"changed").unwrap();
    v.write("/jiro/system/appearance.txt", b"accent 2aa6ad\n").unwrap();
    v.write("/jiro/system/programs/own.jx", b"own").unwrap();
    v.delete("/jiro/home/empty.txt").unwrap();
    src.write(KIRO_PATH, &data(24000, 20)).unwrap();
    src.write("/jiro/system/programs/paint.jx", &data(CHUNK + 1, 30)).unwrap();
    src.write("/jiro/system/programs/new.jx", &data(9, 40)).unwrap();
    src.write("/jiro/system/programs/hello.jx", b"").unwrap();
    src.write("/jiro/system/version.txt", b"2\n").unwrap();
    src.write("/jiro/system/region.txt", b"keyboard fr\n").unwrap();
    src.make_folder("/jiro/linux").unwrap();
    src.make_link("/jiro/linux/bin", b"usr/bin").unwrap();
    src.make_folder("/jiro/system/services").unwrap();
    src.write("/jiro/system/services/tick.txt", b"start boot\n").unwrap();
    (disk, src)
}

/// What the user had is there.
fn all_is_kept(v: &mut Volume<Shared>) {
    assert_eq!(read_all(v, "/jiro/home/mine.txt"), b"mine");
    assert_eq!(read_all(v, "/jiro/home/a/b/deep.txt"), b"changed");
    assert_eq!(read_all(v, "/jiro/system/appearance.txt"), b"accent 2aa6ad\n");
    assert_eq!(read_all(v, "/jiro/system/programs/own.jx"), b"own");
    assert!(account::check(&account::parse(&read_all(v, account::PATH)).unwrap(), b"jiro-test"));
}

#[test]
fn an_update_keeps_what_is_the_users() {
    let (disk, mut src) = before_an_update();
    // Twice: the second finds the links and files of the first.
    for _ in 0..2 {
        let mut job = Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).unwrap();
        assert_eq!(run(&mut job, &mut src), State::Done);
        assert_eq!(job.phase(), Phase::Done);
        assert_eq!(job.progress().0, job.progress().1);
        assert_eq!(job.files().0, job.files().1);
        let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
        all_is_kept(&mut v);
        assert!(v.info("/jiro/home/empty.txt").is_err(), "what the user deleted stays deleted");
        assert!(v.info(PART).is_err());
        assert_eq!(read_all(&mut v, KIRO_PATH), data(24000, 20));
        assert_eq!(read_all(&mut v, "/jiro/system/programs/paint.jx"), data(CHUNK + 1, 30));
        assert_eq!(read_all(&mut v, "/jiro/system/programs/new.jx"), data(9, 40));
        assert_eq!(read_all(&mut v, "/jiro/system/programs/hello.jx"), b"");
        assert_eq!(read_all(&mut v, "/jiro/system/version.txt"), b"2\n");
        assert_eq!(read_all(&mut v, "/jiro/system/region.txt"), b"keyboard fr\n");
        assert_eq!(read_all(&mut v, "/jiro/linux/bin"), b"usr/bin");
        assert_eq!(read_all(&mut v, "/jiro/system/services/tick.txt"), b"start boot\n", "it had no services");
    }
    // The new kiro is in the EFI partition too.
    let new = data(24000, 20);
    let bytes = disk.bytes.borrow();
    let esp = &bytes[mbr::ESP_START as usize * SECTOR..mbr::JFS_START as usize * SECTOR];
    assert!(esp.windows(SECTOR).step_by(SECTOR).any(|w| w == &new[..SECTOR]));
}

/// A disk from when tables were smaller gets one as large as a new disk's,
/// once the rest is done.
#[test]
fn an_update_makes_the_table_larger() {
    let (disk, mut src) = before_an_update();
    let part = || disk.part(mbr::JFS_START);
    let kept = ["/jiro/home/mine.txt", "/jiro/home/a/b/deep.txt", "/jiro/system/appearance.txt", "/jiro/system/programs/own.jx", account::PATH];
    let mut v = Volume::mount(part(), leak_table()).unwrap();
    let files = kept.map(|p| read_all(&mut v, p));
    let size = v.usage().sectors;
    let mut v = Volume::format_with(part(), leak_table(), 80).unwrap();
    for f in ["/jiro/home", "/jiro/home/a", "/jiro/home/a/b", "/jiro/system", "/jiro/system/programs"] {
        v.make_folder(f).unwrap();
    }
    for (p, data) in kept.iter().zip(&files) {
        v.write(p, data).unwrap();
    }
    let mut job = Job::update(disk.clone(), part(), leak_table(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    let mut v = Volume::mount(part(), leak_table()).unwrap();
    assert_eq!(v.data_start(), 1 + jfs::default_table(size));
    all_is_kept(&mut v);
    assert_eq!(read_all(&mut v, KIRO_PATH), data(24000, 20));
    assert_eq!(read_all(&mut v, "/jiro/linux/bin"), b"usr/bin");
}

/// What the user put where jiro has something else stays, and does not
/// stop the update.
#[test]
fn an_update_goes_round_what_is_in_its_way() {
    let (disk, mut src) = before_an_update();
    for f in ["/jiro/linux/lib", "/jiro/linux/lib/sub", "/jiro/linux/opt", "/jiro/linux/etc", "/jiro/linux/z"] {
        src.make_folder(f).unwrap();
    }
    for f in ["/jiro/linux/lib/sub/x", "/jiro/linux/opt/y", "/jiro/linux/etc/passwd", "/jiro/linux/etc/other", "/jiro/system/services/clock.txt", "/jiro/linux/z/last"] {
        src.write(f, b"jiro's").unwrap();
    }
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    for f in ["/jiro/linux", "/jiro/linux/usr", "/jiro/linux/etc", "/jiro/system/services", "/jiro/system/programs/new.jx"] {
        v.make_folder(f).unwrap();
    }
    v.make_link("/jiro/linux/lib", b"usr").unwrap();
    for f in ["/jiro/linux/opt", "/jiro/linux/bin", "/jiro/linux/etc/passwd"] {
        v.write(f, b"mine").unwrap();
    }
    let mut job = Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    assert_eq!(job.progress().0, job.progress().1);
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    all_is_kept(&mut v);
    for f in ["/jiro/linux/opt", "/jiro/linux/bin", "/jiro/linux/etc/passwd"] {
        assert_eq!(read_all(&mut v, f), b"mine", "{f}");
    }
    assert_eq!(read_all(&mut v, "/jiro/linux/lib"), b"usr");
    for f in ["/jiro/linux/etc/other", "/jiro/linux/z/last"] {
        assert_eq!(read_all(&mut v, f), b"jiro's", "{f}");
    }
    assert!(v.info("/jiro/system/services/clock.txt").is_err(), "a service the user deleted");
    assert_eq!(v.info("/jiro/system/programs/new.jx").unwrap().kind, Kind::Folder);
}

#[test]
fn an_update_stopped_anywhere_can_be_done_again() {
    for stop in 0..60 {
        let (disk, mut src) = before_an_update();
        let mut job = Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).unwrap();
        for _ in 0..stop {
            job.step(&mut src);
        }
        let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
        all_is_kept(&mut v);
        let paint = read_all(&mut v, "/jiro/system/programs/paint.jx");
        assert!(paint == data(CHUNK * 2 + 5, 3) || paint == data(CHUNK + 1, 30), "old or new, whole ({stop})");
        let mut job = Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).unwrap();
        assert_eq!(run(&mut job, &mut src), State::Done);
        all_is_kept(&mut Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap());
    }
}

#[test]
fn an_update_needs_a_jiro_and_room() {
    let (disk, src) = before_an_update();
    let blank = Shared::disk(mbr::MIN_SECTORS);
    assert_eq!(Job::update(blank.clone(), blank.part(mbr::JFS_START), leak_table(), &src).err(), Some(Refused::NoJiro));
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    let u = v.usage();
    v.reserve("/jiro/home/big", (u.sectors - u.used - 20) * SECTOR as u32).unwrap();
    assert_eq!(Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).err(), Some(Refused::NoRoom));
    v.delete(account::PATH).unwrap();
    assert_eq!(Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).err(), Some(Refused::NoJiro));
}

/// The disk of `before_an_update` as it was when the EFI partition was of
/// 16 MiB, and where its jfs starts.
fn as_installed_before(disk: &Shared) -> (Shared, u32) {
    let start = mbr::ESP_START + mbr::OLD_ESP_SECTORS;
    let old = Shared::disk(mbr::MIN_SECTORS);
    {
        let (from, mut to) = (disk.bytes.borrow(), old.bytes.borrow_mut());
        to[..SECTOR].copy_from_slice(&from[..SECTOR]);
        for (at, v) in [(458, mbr::OLD_ESP_SECTORS), (470, start), (474, mbr::MIN_SECTORS - start)] {
            to[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        let jfs = &from[mbr::JFS_START as usize * SECTOR..];
        to[start as usize * SECTOR..][..jfs.len()].copy_from_slice(jfs);
    }
    (old, start)
}

#[test]
fn a_disk_with_the_older_efi_partition_is_updated_in_place() {
    let (disk, mut src) = before_an_update();
    let (old, start) = as_installed_before(&disk);
    let table0 = old.bytes.borrow()[..SECTOR].to_vec();
    let mut job = Job::update(old.clone(), old.part(start), leak_table(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    let mut v = Volume::mount(old.part(start), leak_table()).unwrap();
    all_is_kept(&mut v);
    assert_eq!(read_all(&mut v, KIRO_PATH), data(24000, 20));
    let bytes = old.bytes.borrow();
    assert_eq!(bytes[..SECTOR], table0[..], "the table stays");
    // Its FAT still says 16 MiB, and has the new kiro.
    let esp = &bytes[mbr::ESP_START as usize * SECTOR..start as usize * SECTOR];
    assert_eq!(esp[19..21], (mbr::OLD_ESP_SECTORS as u16).to_le_bytes());
    assert!(esp.windows(SECTOR).step_by(SECTOR).any(|w| w == &data(24000, 20)[..SECTOR]));
}

#[test]
fn a_kiro_too_big_for_the_older_efi_partition_is_refused() {
    let (disk, _) = before_an_update();
    let (old, start) = as_installed_before(&disk);
    let mut src = Volume::format(MemDisk::new(40000), leak_table()).unwrap();
    for f in ["/jiro/home", "/jiro/system", "/jiro/system/boot"] {
        src.make_folder(f).unwrap();
    }
    src.write(EFI_PATH, &data(250_000, 1)).unwrap();
    src.reserve(KIRO_PATH, 16 << 20).unwrap();
    let before = old.bytes.borrow().clone();
    assert_eq!(Job::update(old.clone(), old.part(start), leak_table(), &src).err(), Some(Refused::SmallBoot));
    assert!(*old.bytes.borrow() == before, "nothing is written");
    assert!(Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).is_ok());
}

#[test]
fn files_the_disk_cannot_hold_are_refused_before_it_is_erased() {
    let mut src = Volume::format(MemDisk::new(100_000), leak_table()).unwrap();
    for f in ["/jiro/home", "/jiro/system", "/jiro/system/boot"] {
        src.make_folder(f).unwrap();
    }
    src.write(EFI_PATH, &data(3000, 1)).unwrap();
    src.write(KIRO_PATH, &data(20000, 2)).unwrap();
    src.reserve("/jiro/home/big", 40 << 20).unwrap();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src);
    assert_eq!(job.err(), Some(Refused::TooSmall));
    assert!(disk.bytes.borrow().iter().all(|&b| b == 0xAB));
}
