//! The EFI partition of an installed arcane: FAT16, 16 MiB, with
//! `EFI/BOOT/BOOTX64.EFI` (arcane-boot) and `ARCANE/JINXED.BIN` (jinxed). The same
//! geometry as the image `tools/make-iso.py` puts on arcane.iso. Each sector
//! is computed on its own, so the installer writes it without holding the
//! partition in memory.
//!
//! On a disk of larger blocks (`wide::shift` above 0) the firmware wants the
//! file system to count in them: clusters of 4096 bytes then, and 32 MiB,
//! as FAT16 has 4085 clusters or more.

use crate::mbr;

#[cfg(test)]
mod tests;

pub const SECTOR: usize = 512;
/// All in sectors of 512 bytes, whatever the disk's blocks.
struct Shape {
    sectors: u32,
    cluster: u32,
    reserved: u32,
}

const NARROW: Shape = Shape { sectors: mbr::ESP_SECTORS, cluster: 4, reserved: 4 };
const WIDE: Shape = Shape { sectors: mbr::WIDE_ESP_SECTORS, cluster: 8, reserved: 8 };
const FAT_SIZE: u32 = 32;
const ROOT_ENTRIES: u32 = 512;

impl Shape {
    fn root(&self) -> u32 {
        self.reserved + 2 * FAT_SIZE
    }

    fn data(&self) -> u32 {
        self.root() + ROOT_ENTRIES * 32 / SECTOR as u32
    }

    fn cluster_bytes(&self) -> u32 {
        self.cluster * SECTOR as u32
    }
}

const LAST: u16 = 0xFFFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File {
    Efi,
    Jinxed,
}

/// The sizes of the two files, and of the disk's blocks (`wide::shift`).
#[derive(Clone, Copy, Debug)]
pub struct Files {
    pub efi_len: u32,
    pub jinxed_len: u32,
    pub shift: u8,
}

/// Where everything is, in clusters, as make-iso.py places it: the folders
/// and files in name order, depth first.
struct Layout {
    efi_dir: u32,
    boot_dir: u32,
    efi: u32,
    arcane_dir: u32,
    jinxed: u32,
    end: u32,
}

impl Files {
    fn shape(&self) -> &'static Shape {
        if self.shift == 0 { &NARROW } else { &WIDE }
    }

    fn clusters(&self, len: u32) -> u32 {
        len.div_ceil(self.shape().cluster_bytes()).max(1)
    }

    fn layout(&self) -> Layout {
        let efi_dir = 2;
        let boot_dir = 3;
        let efi = 4;
        let arcane_dir = efi + self.clusters(self.efi_len);
        let jinxed = arcane_dir + 1;
        Layout { efi_dir, boot_dir, efi, arcane_dir, jinxed, end: jinxed + self.clusters(self.jinxed_len) }
    }

    /// True if both files fit in the partition.
    pub fn fit(&self) -> bool {
        let g = self.shape();
        self.layout().end - 2 <= (g.sectors - g.data()) / g.cluster
    }
}

/// The sectors of the partition that hold anything (from 0): the rest is
/// free space, which the installer need not write.
pub fn used(f: &Files) -> u32 {
    let g = f.shape();
    g.data() + (f.layout().end - 2) * g.cluster
}

fn entry(out: &mut [u8], name: &[u8; 11], attr: u8, cluster: u32, size: u32) {
    // 2026-12-16 00:00 for every date, as make-iso.py.
    let date: u16 = ((2026 - 1980) << 9) | (12 << 5) | 16;
    out[..11].copy_from_slice(name);
    out[11] = attr;
    for at in [16, 18, 24] {
        out[at..at + 2].copy_from_slice(&date.to_le_bytes());
    }
    out[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    out[28..32].copy_from_slice(&size.to_le_bytes());
}

const DIR: u8 = 0x10;
const ARCHIVE: u8 = 0x20;

fn boot_sector(g: &Shape, shift: u8) -> [u8; SECTOR] {
    let mut b = [0u8; SECTOR];
    b[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    b[3..11].copy_from_slice(b"ARCANE  ");
    b[11..13].copy_from_slice(&((SECTOR as u16) << shift).to_le_bytes());
    b[13] = (g.cluster >> shift) as u8;
    b[14..16].copy_from_slice(&((g.reserved >> shift) as u16).to_le_bytes());
    b[16] = 2;
    b[17..19].copy_from_slice(&(ROOT_ENTRIES as u16).to_le_bytes());
    b[19..21].copy_from_slice(&((g.sectors >> shift) as u16).to_le_bytes());
    b[21] = 0xF8;
    b[22..24].copy_from_slice(&((FAT_SIZE >> shift) as u16).to_le_bytes());
    b[24..26].copy_from_slice(&32u16.to_le_bytes());
    b[26..28].copy_from_slice(&64u16.to_le_bytes());
    b[36] = 0x80;
    b[38] = 0x29;
    b[39..43].copy_from_slice(&0x4A49524Fu32.to_le_bytes());
    b[43..54].copy_from_slice(b"ARCANE     ");
    b[54..62].copy_from_slice(b"FAT16   ");
    b[510] = 0x55;
    b[511] = 0xAA;
    b
}

/// The FAT entry for cluster `c`.
fn fat(l: &Layout, f: &Files, c: u32) -> u16 {
    let chain = |first: u32, len: u32| {
        let n = f.clusters(len);
        (first..first + n).contains(&c).then(|| if c + 1 < first + n { (c + 1) as u16 } else { LAST })
    };
    match c {
        0 => 0xFFF8,
        1 => LAST,
        _ if c == l.efi_dir || c == l.boot_dir || c == l.arcane_dir => LAST,
        _ => chain(l.efi, f.efi_len).or_else(|| chain(l.jinxed, f.jinxed_len)).unwrap_or(0),
    }
}

/// Sector `lba` (of 512 bytes, from 0) of the partition. `read(file, offset,
/// out)` fills `out` with the file's bytes from `offset` (what is past the
/// end of the file is zeroed here).
pub fn sector(lba: u32, f: &Files, read: &mut dyn FnMut(File, u32, &mut [u8; SECTOR])) -> [u8; SECTOR] {
    let (l, g) = (f.layout(), f.shape());
    let (root, data) = (g.root(), g.data());
    let mut s = [0u8; SECTOR];
    if lba == 0 {
        return boot_sector(g, f.shift);
    }
    if (g.reserved..root).contains(&lba) {
        let first = (lba - g.reserved) % FAT_SIZE * (SECTOR as u32 / 2);
        for (i, e) in s.chunks_exact_mut(2).enumerate() {
            e.copy_from_slice(&fat(&l, f, first + i as u32).to_le_bytes());
        }
        return s;
    }
    if lba == root {
        entry(&mut s[0..32], b"EFI        ", DIR, l.efi_dir, 0);
        entry(&mut s[32..64], b"ARCANE     ", DIR, l.arcane_dir, 0);
        return s;
    }
    if lba < data || lba >= g.sectors {
        return s;
    }
    let c = 2 + (lba - data) / g.cluster;
    let within = (lba - data) % g.cluster;
    let folder = |s: &mut [u8; SECTOR], me: u32, parent: u32, name: &[u8; 11], attr: u8, at: u32, size: u32| {
        if within == 0 {
            entry(&mut s[0..32], b".          ", DIR, me, 0);
            entry(&mut s[32..64], b"..         ", DIR, parent, 0);
            entry(&mut s[64..96], name, attr, at, size);
        }
    };
    let file = |s: &mut [u8; SECTOR], which: File, first: u32, len: u32, read: &mut dyn FnMut(File, u32, &mut [u8; SECTOR])| {
        let offset = (c - first) * g.cluster_bytes() + within * SECTOR as u32;
        if offset < len {
            read(which, offset, s);
            let valid = (len - offset) as usize;
            if valid < SECTOR {
                s[valid..].fill(0);
            }
        }
    };
    if c == l.efi_dir {
        folder(&mut s, l.efi_dir, 0, b"BOOT       ", DIR, l.boot_dir, 0);
    } else if c == l.boot_dir {
        folder(&mut s, l.boot_dir, l.efi_dir, b"BOOTX64 EFI", ARCHIVE, l.efi, f.efi_len);
    } else if c == l.arcane_dir {
        folder(&mut s, l.arcane_dir, 0, b"JINXED  BIN", ARCHIVE, l.jinxed, f.jinxed_len);
    } else if (l.efi..l.arcane_dir).contains(&c) {
        file(&mut s, File::Efi, l.efi, f.efi_len, read);
    } else if (l.jinxed..l.end).contains(&c) {
        file(&mut s, File::Jinxed, l.jinxed, f.jinxed_len, read);
    }
    s
}
