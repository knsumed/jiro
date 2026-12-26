//! The disks: the NVMe disks, the SATA disks behind AHCI, the IDE (ATA)
//! disk, those of virtual machines (virtio), SCSI ones, SD cards and eMMC,
//! the USB disks, in that order. Looked for once, at boot (the USB ones by
//! `xhci::init`, which runs first).

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::storage::health::Health;
use jinxed::storage::{vmd, wide, SECTOR};

use crate::ahci::Ahci;
use crate::arch::ata::Ata;
use crate::nvme::Nvme;
use crate::usbdisk::UsbDisk;
use crate::{scsi, sdhci, virtio_disk};

/// Microseconds, about, jinxed waited for the disks inside the PC and the
/// cards so far: what reading them cost, as jinxed has no clock running then
/// (`usbdisk::polls` for the USB ones).
pub static WAITED: AtomicU64 = AtomicU64::new(0);

/// Bytes read from the disks, and written to them.
pub static MOVED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

#[derive(Clone, Copy)]
pub enum Blk {
    Ata(Ata),
    Sata(Ahci),
    Nvme(Nvme),
    Virtio(virtio_disk::Disk),
    Scsi(scsi::Disk),
    Sd(sdhci::Disk),
    Usb(UsbDisk),
}

#[derive(Debug)]
pub struct IoError;

/// `$do` on the driver's disk in `$b`, whichever it is.
macro_rules! on {
    ($b:expr, $d:ident => $do:expr) => {
        match $b {
            Blk::Ata($d) => $do,
            Blk::Sata($d) => $do,
            Blk::Nvme($d) => $do,
            Blk::Virtio($d) => $do,
            Blk::Scsi($d) => $do,
            Blk::Sd($d) => $do,
            Blk::Usb($d) => $do,
        }
    };
}

/// Most sectors a disk is told of at once (1 GiB), so that each command
/// takes a bounded time, whatever the disk says it takes.
const DISCARD_MOST: u32 = 1 << 21;

/// The names of the disks, as the settings show the one arcane is on.
const PARTS: [&str; 27] = [
    "nvme0, partition 2",
    "nvme1, partition 2",
    "nvme2, partition 2",
    "nvme3, partition 2",
    "sata0, partition 2",
    "sata1, partition 2",
    "sata2, partition 2",
    "sata3, partition 2",
    "ata0, partition 2",
    "virtio0, partition 2",
    "virtio1, partition 2",
    "virtio2, partition 2",
    "virtio3, partition 2",
    "scsi0, partition 2",
    "scsi1, partition 2",
    "scsi2, partition 2",
    "scsi3, partition 2",
    "scsi4, partition 2",
    "scsi5, partition 2",
    "scsi6, partition 2",
    "scsi7, partition 2",
    "sd0, partition 2",
    "sd1, partition 2",
    "usb0, partition 2",
    "usb1, partition 2",
    "usb2, partition 2",
    "usb3, partition 2",
];

impl Blk {
    pub fn sectors(&self) -> u64 {
        on!(self, d => d.sectors())
    }

    /// The sectors in one of its blocks, as a power of two.
    pub fn shift(&self) -> u8 {
        match self {
            Blk::Ata(_) | Blk::Sd(_) => 0,
            Blk::Sata(d) => d.shift(),
            Blk::Nvme(d) => d.shift(),
            Blk::Virtio(d) => d.shift(),
            Blk::Scsi(d) => d.shift(),
            Blk::Usb(d) => d.shift(),
        }
    }

    pub fn model(&self) -> &str {
        on!(self, d => d.model())
    }

    /// A disk that can be plugged in by anyone near the PC (USB, SD cards).
    pub fn removable(&self) -> bool {
        match self {
            Blk::Usb(_) => true,
            Blk::Sd(d) => !d.emmc(),
            _ => false,
        }
    }

    /// Whether `other` is this very disk (not a stick or card put in its place).
    pub fn same(&self, other: &Blk) -> bool {
        match (self, other) {
            (Blk::Usb(a), Blk::Usb(b)) => a.same(b),
            (Blk::Sd(a), Blk::Sd(b)) => a.same(b),
            _ => self.name() == other.name(),
        }
    }

    /// The files on this disk are used from now on: it may take its time.
    pub fn keep(&self) {
        if let Blk::Usb(d) = self {
            d.keep();
        }
    }

    /// Its name in the logs and the settings.
    pub fn name(&self) -> &'static str {
        match self {
            Blk::Ata(_) => "ata0",
            Blk::Sata(d) => d.name(),
            Blk::Nvme(d) => d.name(),
            Blk::Virtio(d) => d.name(),
            Blk::Scsi(d) => d.name(),
            Blk::Sd(d) => d.name(),
            Blk::Usb(d) => d.name(),
        }
    }

    /// "sata0, partition 2".
    pub fn part_name(&self) -> &'static str {
        PARTS.iter().find(|p| p.split(',').next() == Some(self.name())).unwrap_or(&PARTS[0])
    }

    /// What drives it, for the settings.
    pub fn driver(&self) -> &'static str {
        match self {
            Blk::Ata(_) => "ATA",
            Blk::Sata(_) => "AHCI",
            Blk::Nvme(_) => "NVMe",
            Blk::Virtio(_) => "virtio-blk",
            Blk::Scsi(d) => d.driver(),
            Blk::Sd(d) => if d.emmc() { "eMMC" } else { "SD card" },
            Blk::Usb(d) => if d.uas { "USB (UAS)" } else { "USB storage" },
        }
    }

    /// Reads whole blocks.
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        on!(self, d => d.read(lba, buf).map_err(|_| IoError))
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors).
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        MOVED[0].fetch_add(buf.len() as u64, Relaxed);
        wide::read(self.shift(), lba, buf, |lba, buf| self.read_blocks(lba, buf))
    }

    /// Writes `buf` (whole sectors) from `lba` on.
    pub fn write(&self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        MOVED[1].fetch_add(buf.len() as u64, Relaxed);
        wide::write(self.shift(), lba, buf, |lba, io| match io {
            wide::Io::Read(buf) => self.read_blocks(lba, buf),
            wide::Io::Write(buf) => on!(self, d => d.write(lba, buf).map_err(|_| IoError)),
        })
    }

    pub fn flush(&self) -> Result<(), IoError> {
        on!(self, d => d.flush().map_err(|_| IoError))
    }

    /// Tells the disk that nothing in the `n` sectors from `lba` on is used
    /// any more (TRIM), if it wants to know: an SSD that does writes faster
    /// and lasts longer. Only a hint: what fails is left, and a disk that
    /// failed one is told no more.
    pub fn discard(&self, lba: u64, n: u32) {
        static REFUSED: AtomicU32 = AtomicU32::new(0);
        let bit = 1 << PARTS.iter().position(|&p| p == self.part_name()).unwrap_or(0);
        if REFUSED.load(Relaxed) & bit != 0 {
            return;
        }
        let most = match self {
            Blk::Ata(_) => 0,
            Blk::Usb(d) => d.frees(),
            Blk::Sata(d) => d.frees(),
            Blk::Nvme(d) => d.frees(),
            Blk::Virtio(d) => d.frees(),
            Blk::Scsi(d) => d.frees(),
            Blk::Sd(d) => d.frees(),
        };
        let shift = self.shift();
        let most = most.min(DISCARD_MOST) >> shift << shift;
        let end = lba.saturating_add(n as u64).min(self.sectors());
        let Some((mut lba, mut n)) = wide::inside(shift, lba, end.saturating_sub(lba) as u32).filter(|_| most > 0) else { return };
        while n > 0 {
            let now = n.min(most);
            let done = match self {
                Blk::Ata(_) => return,
                Blk::Usb(d) => d.discard(lba, now).is_ok(),
                Blk::Sata(d) => d.discard(lba, now).is_ok(),
                Blk::Nvme(d) => d.discard(lba, now).is_ok(),
                Blk::Virtio(d) => d.discard(lba, now).is_ok(),
                Blk::Scsi(d) => d.discard(lba, now).is_ok(),
                Blk::Sd(d) => d.discard(lba, now).is_ok(),
            };
            if !done {
                REFUSED.fetch_or(bit, Relaxed);
                return;
            }
            (lba, n) = (lba + now as u64, n - now);
        }
    }

    /// What the disk says of its own health; None: it does not.
    pub fn health(&self) -> Option<Health> {
        match self {
            Blk::Ata(d) => d.health(),
            Blk::Sata(d) => d.health(),
            Blk::Nvme(d) => d.health(),
            _ => None,
        }
    }
}

/// Disks jinxed keeps: one ATA, and the most of each other kind.
pub const MAX: usize = PARTS.len();
// The installer offers them all.
const _: () = assert!(MAX == jinxed::installer::MAX_TARGETS);

struct Found {
    looked: bool,
    disks: [Option<Blk>; MAX],
    n: usize,
    /// The disks arcane may be installed on: not the stick it came from.
    targets: [Option<Blk>; MAX],
    n_targets: usize,
}

static mut FOUND: Found = Found { looked: false, disks: [None; MAX], n: 0, targets: [None; MAX], n_targets: 0 };

/// Looked for again after a sleep: no firmware started the disks.
pub static WOKEN: AtomicBool = AtomicBool::new(false);

/// `detect` anew, after a sleep. Who kept a disk must look for it again
/// (`disk::woken`, `media::forget_all`).
pub fn detect_again(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    WOKEN.store(true, Relaxed);
    // SAFETY: jsh's task, while nothing else runs.
    unsafe { FOUND.looked = false };
    detect(frames, ram);
    WOKEN.store(false, Relaxed);
}

/// Whether `b` holds arcane's ISO, as the stick it was started from does.
fn is_arcane_stick(b: &Blk) -> bool {
    let mut s = [0u8; SECTOR];
    b.read(jinxed::storage::ISO_PVD_SECTOR, &mut s).is_ok() && jinxed::storage::arcane_iso(&s)
}

/// Whether an Intel RAID may have `b`, a disk inside the PC: it is then left
/// out, however the firmware's settings show it now (RST, VMD, or AHCI once
/// that was changed).
fn on_raid(b: &Blk) -> bool {
    use core::fmt::Write;
    let member = vmd::raid_member(b.sectors(), b.shift(), |lba, s| b.read(lba, s).is_ok());
    let why = match member {
        Some(false) => return false,
        Some(true) => "is part of an Intel RAID or Optane volume",
        None => "does not say if it is part of an Intel RAID (its end cannot be read)",
    };
    let _ = writeln!(crate::serial::Serial, "disks: {} {why}: left alone, neither shown nor written to", b.name());
    true
}

/// The disks found at boot.
pub fn disks() -> impl Iterator<Item = &'static Blk> {
    // SAFETY: filled once by `detect`, at boot, then only read.
    let f = unsafe { &*addr_of_mut!(FOUND) };
    f.disks[..f.n].iter().flatten()
}

/// The disks the installer offers: every disk but those that hold arcane's
/// own ISO (the stick it was started from), in the same order.
pub fn targets() -> &'static [Option<Blk>] {
    // SAFETY: filled once by `detect`, at boot, then only read.
    let f = unsafe { &*addr_of_mut!(FOUND) };
    &f.targets[..f.n_targets]
}

/// The disks, the first time looked for, in the order of `PARTS`.
pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion]) -> &'static [Option<Blk>] {
    // SAFETY: at boot, before any task, then only read but after a sleep.
    let f = unsafe { &mut *addr_of_mut!(FOUND) };
    if !f.looked {
        *f = Found { looked: true, disks: [None; MAX], n: 0, targets: [None; MAX], n_targets: 0 };
        let mut add = |b: Blk| {
            if f.n < MAX && !(matches!(b, Blk::Nvme(_) | Blk::Sata(_) | Blk::Ata(_)) && on_raid(&b)) {
                f.disks[f.n] = Some(b);
                f.n += 1;
            }
        };
        let mut nvme = [None; crate::nvme::MAX_DISKS];
        Nvme::detect(frames, ram, &mut nvme);
        for d in nvme.into_iter().flatten() {
            add(Blk::Nvme(d));
        }
        let mut sata = [None; crate::ahci::MAX_DISKS];
        let n = Ahci::detect(frames, ram, &mut sata);
        for d in sata[..n].iter().flatten() {
            add(Blk::Sata(*d));
        }
        if let Some(d) = Ata::detect() {
            add(Blk::Ata(d));
        }
        let mut virtio = [None; virtio_disk::MAX_DISKS];
        virtio_disk::Disk::detect(frames, ram, &mut virtio);
        for d in virtio.into_iter().flatten() {
            add(Blk::Virtio(d));
        }
        let mut scsi = [None; scsi::MAX_DISKS];
        scsi::Disk::detect(frames, ram, &mut scsi);
        for d in scsi.into_iter().flatten() {
            add(Blk::Scsi(d));
        }
        sdhci::init(frames, ram);
        for d in sdhci::disks() {
            add(Blk::Sd(d));
        }
        for d in crate::usbdisk::disks() {
            add(Blk::Usb(d));
        }
        for b in f.disks[..f.n].iter().flatten() {
            if !is_arcane_stick(b) {
                f.targets[f.n_targets] = Some(*b);
                f.n_targets += 1;
            }
        }
    }
    &f.disks[..f.n]
}
