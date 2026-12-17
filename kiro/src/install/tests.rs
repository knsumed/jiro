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
    Box::leak(Table::boxed())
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
    let files = esp::Files { efi_len: efi.len() as u32, kiro_len: kiro.len() as u32 };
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
