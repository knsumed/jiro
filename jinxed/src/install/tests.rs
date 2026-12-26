use std::cell::RefCell;
use std::rc::Rc;
use std::vec::Vec;

use jfs::mem::MemDisk;

use super::*;

/// Part of a disk in memory shared by the whole-disk view and the
/// partition view, as jinxed's two drives share the ATA disk.
#[derive(Clone)]
struct Shared {
    bytes: Rc<RefCell<Vec<u8>>>,
    start: u64,
    sectors: u64,
    fail_at: Option<u64>,
}

impl Shared {
    fn disk(sectors: u32) -> Shared {
        Shared { bytes: Rc::new(RefCell::new(vec![0xAB; sectors as usize * SECTOR])), start: 0, sectors: sectors as u64, fail_at: None }
    }

    fn part(&self, start: u32) -> Shared {
        Shared { start: start as u64, sectors: self.sectors - start as u64, ..self.clone() }
    }
}

impl Disk for Shared {
    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        if lba >= self.sectors {
            return Err(Error::Io);
        }
        let at = (self.start + lba) as usize * SECTOR;
        buf.copy_from_slice(&self.bytes.borrow()[at..at + SECTOR]);
        Ok(())
    }

    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        if lba >= self.sectors || self.fail_at == Some(self.start + lba) {
            return Err(Error::Io);
        }
        let at = (self.start + lba) as usize * SECTOR;
        self.bytes.borrow_mut()[at..at + SECTOR].copy_from_slice(buf);
        Ok(())
    }
}

fn leak_table() -> &'static mut Table {
    Table::leaked(2048)
}

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u32 * 7 + seed as u32 * 13 + (i >> 9) as u32) as u8).collect()
}

const FILES: [(&str, usize, u8); 7] = [
    (EFI_PATH, 3000, 1),
    (JINXED_PATH, 20000, 2),
    ("/arcane/system/programs/paint.jx", CHUNK * 2 + 5, 3),
    ("/arcane/system/programs/hello.jx", 700, 4),
    ("/arcane/home/empty.txt", 0, 5),
    ("/arcane/home/a/b/deep.txt", 33, 6),
    ("/arcane/system/appearance.txt", 13, 7),
];

/// A source like arcane.iso's image, with an account file that must not be
/// copied.
fn source() -> Volume<'static, MemDisk> {
    let mut v = Volume::format(MemDisk::new(2048), leak_table()).unwrap();
    for f in ["/arcane/home", "/arcane/home/a", "/arcane/home/a/b", "/arcane/system", "/arcane/system/boot", "/arcane/system/programs"] {
        v.make_folder(f).unwrap();
    }
    for (path, len, seed) in FILES {
        v.write(path, &data(len, seed)).unwrap();
    }
    v.write(account::PATH, b"arcane account 1\nold\n").unwrap();
    v
}

fn account() -> Account {
    account::make_with("pao", b"arcane-test", [7; 16], account::MIN_ROUNDS).unwrap()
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
fn installs_arcane_on_a_disk() {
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
    assert_eq!(mbr::tests::find_jfs(&first, n, 0), Some((mbr::JFS_START as u64, (n - mbr::JFS_START) as u64)));
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    for (path, len, seed) in FILES {
        assert_eq!(read_all(&mut v, path), data(len, seed), "{path}");
    }
    assert_eq!(v.info("/arcane/home/a/b").unwrap().kind, Kind::Folder);

    // The new account, not the source's.
    let a = account::parse(&read_all(&mut v, account::PATH)).unwrap();
    assert_eq!(a.name(), "pao");
    assert!(account::check(&a, b"arcane-test"));

    // The EFI partition is what `esp` makes, up to its last used sector.
    let (efi, jinxed) = (data(3000, 1), data(20000, 2));
    let files = esp::Files { sectors: mbr::ESP_SECTORS, efi_len: efi.len() as u32, jinxed_len: jinxed.len() as u32, shift: 0 };
    let mut read = |which: esp::File, offset: u32, out: &mut [u8; SECTOR]| {
        let f = if which == esp::File::Efi { &efi } else { &jinxed };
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
    src.delete(JINXED_PATH).unwrap();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src);
    assert_eq!(job.err(), Some(Refused::NoBootFiles));
}

#[test]
fn a_failing_disk_stops_the_job() {
    for bad in [0, mbr::ESP_START + 70, mbr::JFS_START, mbr::JFS_START + 1 + jfs::default_table((mbr::MIN_SECTORS - mbr::JFS_START) as u64) + 3] {
        let mut src = source();
        let mut disk = Shared::disk(mbr::MIN_SECTORS);
        disk.fail_at = Some(bad as u64);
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
    // an installed arcane, and its jfs already has the account.
    let mut first = [0u8; SECTOR];
    disk.clone().read(0, &mut first).unwrap();
    assert_eq!(mbr::tests::find_jfs(&first, mbr::MIN_SECTORS, 0), None);
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    let a = account::parse(&read_all(&mut v, account::PATH)).unwrap();
    assert!(account::check(&a, b"arcane-test"));
}

/// A disk with arcane, a user's files and settings, and a source with other
/// files than those it was installed from.
fn before_an_update() -> (Shared, Volume<'static, MemDisk>) {
    let mut src = source();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let mut job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    v.write("/arcane/home/mine.txt", b"mine").unwrap();
    v.write("/arcane/home/a/b/deep.txt", b"changed").unwrap();
    v.write("/arcane/system/appearance.txt", b"accent 2aa6ad\n").unwrap();
    v.write("/arcane/system/programs/own.jx", b"own").unwrap();
    v.delete("/arcane/home/empty.txt").unwrap();
    src.write(JINXED_PATH, &data(24000, 20)).unwrap();
    src.write("/arcane/system/programs/paint.jx", &data(CHUNK + 1, 30)).unwrap();
    src.write("/arcane/system/programs/new.jx", &data(9, 40)).unwrap();
    src.write("/arcane/system/programs/hello.jx", b"").unwrap();
    src.write("/arcane/system/version.txt", b"2\n").unwrap();
    src.write("/arcane/system/region.txt", b"keyboard fr\n").unwrap();
    src.make_folder("/arcane/linux").unwrap();
    src.make_link("/arcane/linux/bin", b"usr/bin").unwrap();
    src.make_folder("/arcane/system/services").unwrap();
    src.write("/arcane/system/services/tick.txt", b"start boot\n").unwrap();
    (disk, src)
}

/// What the user had is there.
fn all_is_kept(v: &mut Volume<Shared>) {
    assert_eq!(read_all(v, "/arcane/home/mine.txt"), b"mine");
    assert_eq!(read_all(v, "/arcane/home/a/b/deep.txt"), b"changed");
    assert_eq!(read_all(v, "/arcane/system/appearance.txt"), b"accent 2aa6ad\n");
    assert_eq!(read_all(v, "/arcane/system/programs/own.jx"), b"own");
    assert!(account::check(&account::parse(&read_all(v, account::PATH)).unwrap(), b"arcane-test"));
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
        assert!(v.info("/arcane/home/empty.txt").is_err(), "what the user deleted stays deleted");
        assert!(v.info(PART).is_err());
        assert_eq!(read_all(&mut v, JINXED_PATH), data(24000, 20));
        assert_eq!(read_all(&mut v, "/arcane/system/programs/paint.jx"), data(CHUNK + 1, 30));
        assert_eq!(read_all(&mut v, "/arcane/system/programs/new.jx"), data(9, 40));
        assert_eq!(read_all(&mut v, "/arcane/system/programs/hello.jx"), b"");
        assert_eq!(read_all(&mut v, "/arcane/system/version.txt"), b"2\n");
        assert_eq!(read_all(&mut v, "/arcane/system/region.txt"), b"keyboard fr\n");
        assert_eq!(read_all(&mut v, "/arcane/linux/bin"), b"usr/bin");
        assert_eq!(read_all(&mut v, "/arcane/system/services/tick.txt"), b"start boot\n", "it had no services");
    }
    // The new jinxed is in the EFI partition too.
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
    let kept = ["/arcane/home/mine.txt", "/arcane/home/a/b/deep.txt", "/arcane/system/appearance.txt", "/arcane/system/programs/own.jx", account::PATH];
    let mut v = Volume::mount(part(), leak_table()).unwrap();
    let files = kept.map(|p| read_all(&mut v, p));
    let size = v.usage().sectors;
    let mut v = Volume::format_with(part(), leak_table(), 80).unwrap();
    for f in ["/arcane/home", "/arcane/home/a", "/arcane/home/a/b", "/arcane/system", "/arcane/system/programs"] {
        v.make_folder(f).unwrap();
    }
    for (p, data) in kept.iter().zip(&files) {
        v.write(p, data).unwrap();
    }
    let mut job = Job::update(disk.clone(), part(), leak_table(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    let mut v = Volume::mount(part(), leak_table()).unwrap();
    assert_eq!(v.data_start(), 1 + jfs::default_table(size) as u64);
    all_is_kept(&mut v);
    assert_eq!(read_all(&mut v, JINXED_PATH), data(24000, 20));
    assert_eq!(read_all(&mut v, "/arcane/linux/bin"), b"usr/bin");
}

/// What the user put where arcane has something else stays, and does not
/// stop the update.
#[test]
fn an_update_goes_round_what_is_in_its_way() {
    let (disk, mut src) = before_an_update();
    for f in ["/arcane/linux/lib", "/arcane/linux/lib/sub", "/arcane/linux/opt", "/arcane/linux/etc", "/arcane/linux/z"] {
        src.make_folder(f).unwrap();
    }
    for f in ["/arcane/linux/lib/sub/x", "/arcane/linux/opt/y", "/arcane/linux/etc/passwd", "/arcane/linux/etc/other", "/arcane/system/services/clock.txt", "/arcane/linux/z/last"] {
        src.write(f, b"arcane's").unwrap();
    }
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    for f in ["/arcane/linux", "/arcane/linux/usr", "/arcane/linux/etc", "/arcane/system/services", "/arcane/system/programs/new.jx"] {
        v.make_folder(f).unwrap();
    }
    v.make_link("/arcane/linux/lib", b"usr").unwrap();
    for f in ["/arcane/linux/opt", "/arcane/linux/bin", "/arcane/linux/etc/passwd"] {
        v.write(f, b"mine").unwrap();
    }
    let mut job = Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).unwrap();
    assert_eq!(run(&mut job, &mut src), State::Done);
    assert_eq!(job.progress().0, job.progress().1);
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    all_is_kept(&mut v);
    for f in ["/arcane/linux/opt", "/arcane/linux/bin", "/arcane/linux/etc/passwd"] {
        assert_eq!(read_all(&mut v, f), b"mine", "{f}");
    }
    assert_eq!(read_all(&mut v, "/arcane/linux/lib"), b"usr");
    for f in ["/arcane/linux/etc/other", "/arcane/linux/z/last"] {
        assert_eq!(read_all(&mut v, f), b"arcane's", "{f}");
    }
    assert!(v.info("/arcane/system/services/clock.txt").is_err(), "a service the user deleted");
    assert_eq!(v.info("/arcane/system/programs/new.jx").unwrap().kind, Kind::Folder);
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
        let paint = read_all(&mut v, "/arcane/system/programs/paint.jx");
        assert!(paint == data(CHUNK * 2 + 5, 3) || paint == data(CHUNK + 1, 30), "old or new, whole ({stop})");
        let mut job = Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).unwrap();
        assert_eq!(run(&mut job, &mut src), State::Done);
        all_is_kept(&mut Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap());
    }
}

#[test]
fn an_update_needs_a_arcane_and_room() {
    let (disk, src) = before_an_update();
    let blank = Shared::disk(mbr::MIN_SECTORS);
    assert_eq!(Job::update(blank.clone(), blank.part(mbr::JFS_START), leak_table(), &src).err(), Some(Refused::NoArcane));
    let mut v = Volume::mount(disk.part(mbr::JFS_START), leak_table()).unwrap();
    let u = v.usage();
    v.reserve("/arcane/home/big", (u.sectors - u.used - 20) as u32 * SECTOR as u32).unwrap();
    assert_eq!(Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).err(), Some(Refused::NoRoom));
    v.delete(account::PATH).unwrap();
    assert_eq!(Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).err(), Some(Refused::NoArcane));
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
    assert_eq!(read_all(&mut v, JINXED_PATH), data(24000, 20));
    let bytes = old.bytes.borrow();
    assert_eq!(bytes[..SECTOR], table0[..], "the table stays");
    // Its FAT still says 16 MiB, and has the new jinxed.
    let esp = &bytes[mbr::ESP_START as usize * SECTOR..start as usize * SECTOR];
    assert_eq!(esp[19..21], (mbr::OLD_ESP_SECTORS as u16).to_le_bytes());
    assert!(esp.windows(SECTOR).step_by(SECTOR).any(|w| w == &data(24000, 20)[..SECTOR]));
}

#[test]
fn an_install_stopped_over_the_older_layout_leaves_no_arcane() {
    let (disk, mut src) = before_an_update();
    let (old, _) = as_installed_before(&disk);
    let first = || {
        let mut s = [0u8; SECTOR];
        old.clone().read(0, &mut s).unwrap();
        mbr::tests::esp_sectors(&s, mbr::MIN_SECTORS, 0)
    };
    let mut job = Job::new(old.clone(), old.part(mbr::JFS_START), leak_table(), account(), &src).unwrap();
    assert_eq!(first(), Some(mbr::OLD_ESP_SECTORS));
    // From the first step to the last but one.
    while job.phase() != Phase::Table {
        assert_eq!(job.step(&mut src), State::Working);
        assert_eq!(first(), None);
    }
    assert_eq!(run(&mut job, &mut src), State::Done);
    assert_eq!(first(), Some(mbr::ESP_SECTORS));
}

/// A disk of jiro: the same table, with every path under /jiro.
#[test]
fn a_disk_of_jiro_is_named_and_left_alone() {
    let (disk, src) = before_an_update();
    let (old, start) = as_installed_before(&disk);
    for s in (start + 1..).take(jfs::default_table((mbr::MIN_SECTORS - mbr::JFS_START) as u64) as usize) {
        let mut bytes = old.bytes.borrow_mut();
        let sector = &mut bytes[s as usize * SECTOR..][..SECTOR];
        let text = std::str::from_utf8(sector).unwrap().trim_end_matches('\0').replace(" /arcane", " /jiro");
        sector.fill(0);
        sector[..text.len()].copy_from_slice(text.as_bytes());
    }
    let before = old.bytes.borrow().clone();
    assert_eq!(Job::update(old.clone(), old.part(start), leak_table(), &src).err(), Some(Refused::Jiro));
    assert!(*old.bytes.borrow() == before, "nothing is written");
}

#[test]
fn a_jinxed_too_big_for_the_older_efi_partition_is_refused() {
    let (disk, _) = before_an_update();
    let (old, start) = as_installed_before(&disk);
    let mut src = Volume::format(MemDisk::new(40000), leak_table()).unwrap();
    for f in ["/arcane/home", "/arcane/system", "/arcane/system/boot"] {
        src.make_folder(f).unwrap();
    }
    src.write(EFI_PATH, &data(250_000, 1)).unwrap();
    src.reserve(JINXED_PATH, 16 << 20).unwrap();
    let before = old.bytes.borrow().clone();
    assert_eq!(Job::update(old.clone(), old.part(start), leak_table(), &src).err(), Some(Refused::SmallBoot));
    assert!(*old.bytes.borrow() == before, "nothing is written");
    assert!(Job::update(disk.clone(), disk.part(mbr::JFS_START), leak_table(), &src).is_ok());
}

#[test]
fn files_the_disk_cannot_hold_are_refused_before_it_is_erased() {
    let mut src = Volume::format(MemDisk::new(230_000), leak_table()).unwrap();
    for f in ["/arcane/home", "/arcane/system", "/arcane/system/boot"] {
        src.make_folder(f).unwrap();
    }
    src.write(EFI_PATH, &data(3000, 1)).unwrap();
    src.write(JINXED_PATH, &data(20000, 2)).unwrap();
    src.reserve("/arcane/home/big", 104 << 20).unwrap();
    let disk = Shared::disk(mbr::MIN_SECTORS);
    let job = Job::new(disk.clone(), disk.part(mbr::JFS_START), leak_table(), account(), &src);
    assert_eq!(job.err(), Some(Refused::TooSmall));
    assert!(disk.bytes.borrow().iter().all(|&b| b == 0xAB));
}

/// Part of a disk of any size.
#[derive(Clone)]
struct Far(Rc<RefCell<crate::gpt::tests::Big>>, u64, u64);

impl Disk for Far {
    fn sectors(&self) -> u64 {
        self.2
    }
    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        assert!(lba < self.2);
        self.0.borrow_mut().read(self.1 + lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        assert!(lba < self.2);
        self.0.borrow_mut().write(self.1 + lba, buf)
    }
    fn block_shift(&self) -> u8 {
        self.0.borrow().block_shift()
    }
}

#[test]
fn a_disk_past_2_tib_is_installed_on_and_updated() {
    for (sectors, shift) in [((6u64 << 31) + 5, 0), (9 << 31, 3)] {
        let mut src = source();
        let whole = Far(Rc::new(RefCell::new(crate::gpt::tests::Big::new(sectors, shift))), 0, sectors);
        let start = mbr::jfs_start(shift) as u64;
        let part = Far(whole.0.clone(), start, gpt::jfs_end(sectors, shift) - start);
        let mut job = Job::new(whole.clone(), part.clone(), Table::leaked(1024), account(), &src).unwrap();
        assert_eq!(run(&mut job, &mut src), State::Done);
        assert_eq!(gpt::find_jfs(&mut whole.clone()), Some((start, part.2)));
        let mut v = Volume::mount(part.clone(), Table::leaked(1 << 15)).unwrap();
        assert!(v.usage().sectors > sectors - 100_000);
        v.write("/arcane/home/mine", &data(5000, 9)).unwrap();
        v.sync().unwrap();
        let mut job = Job::update(whole.clone(), part.clone(), Table::leaked(1 << 15), &src).unwrap();
        assert_eq!(run(&mut job, &mut src), State::Done);
        let mut v = Volume::mount(part.clone(), Table::leaked(1 << 15)).unwrap();
        assert_eq!(read_all(&mut v, "/arcane/home/mine"), data(5000, 9));
        assert_eq!(read_all(&mut v, "/arcane/system/programs/hello.jx"), data(700, 4));
    }
}
