//! Disks: what does not touch the hardware. The layouts and commands of
//! SATA disks behind an AHCI controller and of NVMe disks, and what their
//! IDENTIFY answers say (the drivers are in the bin: `ahci.rs`, and `nvme.rs`
//! for what `nvme` here needs of jinxed).

pub mod esp;
pub mod health;
pub mod megasas;
pub mod mpt;
pub mod nvme;
pub mod pvscsi;
pub mod rtsx;
pub mod scsi;
pub mod sd;
pub mod siop;
pub mod spi;
pub mod ufs;
pub mod virtio;
pub mod vmd;
pub mod wide;

#[cfg(test)]
mod tests;

/// jinxed's sector: disks of larger blocks go through `wide`.
pub const SECTOR: usize = 512;

/// Most sectors in one command to a disk (64 KiB).
pub const MAX_RUN: usize = 128;

/// The commands that move `len` bytes (whole sectors) from sector `lba` on:
/// for each, its first sector and which of the bytes, `most` sectors at
/// most. None when they do not all lie on a disk of `sectors`.
pub fn runs(sectors: u64, lba: u64, len: usize, most: usize) -> Option<impl Iterator<Item = (u64, core::ops::Range<usize>)>> {
    let inside = len.is_multiple_of(SECTOR) && lba.checked_add((len / SECTOR) as u64).is_some_and(|end| end <= sectors);
    let step = most * SECTOR;
    inside.then(|| (0..len).step_by(step).map(move |at| (lba + (at / SECTOR) as u64, at..len.min(at + step))))
}

/// A model name: printable ASCII, the rest as spaces (trim it to show it).
fn printable(b: u8) -> u8 {
    if b.is_ascii_graphic() {
        b
    } else {
        b' '
    }
}

/// What an ATA IDENTIFY DEVICE answer says: the sectors (48-bit when the
/// disk has 48-bit addresses, else the 28-bit count) and the model.
pub fn ata_identity(words: &[u16; 256]) -> (u64, [u8; 40]) {
    let lba48 = words[83] & (1 << 10) != 0;
    let sectors = if lba48 {
        (0..4).fold(0u64, |n, i| n | (words[100 + i] as u64) << (16 * i))
    } else {
        words[60] as u64 | (words[61] as u64) << 16
    };
    // Two characters a word, the first in the high byte.
    let mut model = [b' '; 40];
    for (i, w) in words[27..47].iter().enumerate() {
        let [hi, lo] = w.to_be_bytes();
        model[2 * i] = printable(hi);
        model[2 * i + 1] = printable(lo);
    }
    (sectors, model)
}

/// The size of the disk's blocks (`wide::shift`), from the same answer;
/// None if jinxed does not take it.
pub fn ata_shift(words: &[u16; 256]) -> Option<u8> {
    // Word 106 is only believed with its top bits 01; bit 12: more than 512
    // bytes, as many words as 117 and 118 say.
    if words[106] >> 14 != 1 || words[106] & 1 << 12 == 0 {
        return Some(0);
    }
    wide::shift((words[117] as u32 | (words[118] as u32) << 16).checked_mul(2)?)
}

/// Whether the disk frees blocks (TRIM), and whether it watches its own
/// health (SMART).
pub fn ata_extras(words: &[u16; 256]) -> (bool, bool) {
    (words[169] & 1 != 0, words[82] & 1 != 0 && words[83] >> 14 == 1)
}

/// Most blocks in one TRIM: 64 ranges of 65535.
pub const TRIM_MAX: u32 = 64 * 65535;

/// The ranges of a TRIM of the `n` blocks from `lba` on.
pub fn trim_list(mut lba: u64, mut n: u32) -> [u8; SECTOR] {
    let mut s = [0u8; SECTOR];
    for e in s.chunks_exact_mut(8) {
        let now = n.min(65535);
        if now == 0 {
            break;
        }
        e.copy_from_slice(&(lba & 0xFFFF_FFFF_FFFF | (now as u64) << 48).to_le_bytes());
        (lba, n) = (lba + now as u64, n - now);
    }
    s
}

/// A model as text, spaces trimmed.
pub fn model_str(model: &[u8; 40]) -> &str {
    core::str::from_utf8(model).unwrap_or("").trim()
}

/// The 512-byte sector where an ISO 9660 volume says what it is.
pub const ISO_PVD_SECTOR: u64 = 64;

/// Whether `sector` (sector `ISO_PVD_SECTOR` of a disk) is the start of
/// arcane's own ISO: then the disk is the stick arcane was started from, not
/// one to install it on.
pub fn arcane_iso(sector: &[u8]) -> bool {
    sector.len() >= 72 && &sector[..7] == b"\x01CD001\x01" && sector[40..72].trim_ascii_end() == b"ARCANE"
}

pub mod ahci {
    //! AHCI 1.3: the controller's registers (BAR 5), a port's, and the
    //! structures a command is made of.

    pub const CAP: u64 = 0x00;
    pub const GHC: u64 = 0x04;
    pub const PI: u64 = 0x0C;
    pub const GHC_AE: u32 = 1 << 31;
    /// Ports start here, 0x80 bytes each; 32 ports at most.
    pub const PORTS: u64 = 0x100;
    pub const PORT_LEN: u64 = 0x80;
    /// The bytes of registers jinxed reads: up to the last port's.
    pub const REGS_LEN: u64 = PORTS + 32 * PORT_LEN;

    // A port's registers, from its base.
    pub const P_CLB: u64 = 0x00;
    pub const P_CLBU: u64 = 0x04;
    pub const P_FB: u64 = 0x08;
    pub const P_FBU: u64 = 0x0C;
    pub const P_IS: u64 = 0x10;
    pub const P_IE: u64 = 0x14;
    pub const P_CMD: u64 = 0x18;
    pub const P_TFD: u64 = 0x20;
    pub const P_SIG: u64 = 0x24;
    pub const P_SSTS: u64 = 0x28;
    pub const P_SCTL: u64 = 0x2C;
    pub const P_SERR: u64 = 0x30;
    pub const P_CI: u64 = 0x38;

    pub const CMD_ST: u32 = 1 << 0;
    pub const CMD_FRE: u32 = 1 << 4;
    pub const CMD_FR: u32 = 1 << 14;
    pub const CMD_CR: u32 = 1 << 15;
    /// IS: the disk reported an error.
    pub const IS_TFES: u32 = 1 << 30;
    pub const TFD_ERR: u32 = 0x01;
    pub const TFD_DRQ: u32 = 0x08;
    pub const TFD_BSY: u32 = 0x80;

    /// The signature of a SATA disk (an ATAPI CD drive has 0xEB140101).
    pub const SATA_SIG: u32 = 0x0000_0101;

    pub const IDENTIFY: u8 = 0xEC;
    pub const READ_DMA_EXT: u8 = 0x25;
    pub const WRITE_DMA_EXT: u8 = 0x35;
    pub const FLUSH_CACHE_EXT: u8 = 0xEA;
    pub const TRIM: u8 = 0x06;
    pub const SMART: u8 = 0xB0;
    /// SMART's own commands, and the LBA that goes with them: the health
    /// data, its limits, turn it on, and "are you failing", whose answer is
    /// another LBA when it is not.
    pub const SMART_DATA: u8 = 0xD0;
    pub const SMART_LIMITS: u8 = 0xD1;
    pub const SMART_ON: u8 = 0xD8;
    pub const SMART_STATUS: u8 = 0xDA;
    pub const SMART_LBA: u64 = 0xC2_4F00;

    /// Where the disk's last answer (a D2H Register FIS) puts bits 8 to 23
    /// of its LBA, in the port's page: 0x4F and 0xC2 after `SMART_STATUS`
    /// from a disk that is well.
    pub const PAGE_ANSWER_LBA: u64 = PAGE_FB + 0x40 + 5;
    pub const SMART_WELL: [u8; 2] = [0x4F, 0xC2];

    /// Where jinxed puts a port's structures in its page: the command list
    /// (1 KiB, aligned to 1 KiB), the received FISes (256 bytes, aligned to
    /// 256), command table 0 (aligned to 128: the FIS, then one PRD at
    /// 0x80), and the disk's answer to IDENTIFY (the sectors it reads and
    /// writes go through frames of their own).
    pub const PAGE_CLB: u64 = 0x000;
    pub const PAGE_FB: u64 = 0x400;
    pub const PAGE_TABLE: u64 = 0x500;
    pub const PAGE_BUF: u64 = 0x800;

    /// True if the port has a SATA disk, its link up: the device is there
    /// and talks (DET 3), the link is active (IPM 1), and its signature is
    /// a disk's, not a CD drive's.
    pub fn port_is_disk(ssts: u32, sig: u32) -> bool {
        ssts & 0xF == 3 && (ssts >> 8) & 0xF == 1 && sig == SATA_SIG
    }

    /// A Register FIS, host to device, for `command` on `count` sectors at
    /// `lba` (48-bit, LBA mode); some commands have `feature`s.
    pub fn h2d_fis(command: u8, feature: u8, lba: u64, count: u16) -> [u8; 20] {
        let l = lba.to_le_bytes();
        let [c0, c1] = count.to_le_bytes();
        let mut f = [0u8; 20];
        f[0] = 0x27; // Register FIS, host to device
        f[1] = 0x80; // a command, not the control register
        f[2] = command;
        f[3] = feature;
        f[4..7].copy_from_slice(&l[0..3]);
        f[7] = if command == IDENTIFY { 0 } else { 0x40 };
        f[8..11].copy_from_slice(&l[3..6]);
        f[12] = c0;
        f[13] = c1;
        f
    }

    /// Command header 0: a 5-dword FIS, written to the disk or not, and
    /// one PRD; its table at `table`.
    pub fn header(write: bool, table: u64) -> [u32; 8] {
        let dw0 = 5 | (write as u32) << 6 | 1 << 16;
        [dw0, 0, table as u32, (table >> 32) as u32, 0, 0, 0, 0]
    }

    /// One PRD: `bytes` (even, at most 4 MiB) at `addr`.
    pub fn prd(addr: u64, bytes: u32) -> [u32; 4] {
        [addr as u32, (addr >> 32) as u32, 0, (bytes - 1) & 0x3F_FFFF]
    }
}
