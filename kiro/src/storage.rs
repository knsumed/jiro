//! Disks: what does not touch the hardware. The layouts and commands of
//! SATA disks behind an AHCI controller and of NVMe disks, and what their
//! IDENTIFY answers say (the drivers are in the bin: `ahci.rs`, `nvme.rs`).

pub mod health;
pub mod megasas;
pub mod mpt;
pub mod pvscsi;
pub mod scsi;
pub mod ufs;
pub mod virtio;
pub mod wide;

#[cfg(test)]
mod tests;

/// kiro's sector: disks of larger blocks go through `wide`.
pub const SECTOR: usize = 512;

/// Most sectors in one command to a disk (64 KiB).
pub const MAX_RUN: usize = 128;

/// A sector count as kiro keeps it (jfs and the MBR count in 32 bits): a
/// larger disk shows its first 2 TiB.
pub fn sectors32(n: u64) -> u32 {
    n.min(u32::MAX as u64) as u32
}

/// The commands that move `len` bytes (whole sectors) from sector `lba` on:
/// for each, its first sector and which of the bytes, `most` sectors at
/// most. None when they do not all lie on a disk of `sectors`.
pub fn runs(sectors: u32, lba: u32, len: usize, most: usize) -> Option<impl Iterator<Item = (u64, core::ops::Range<usize>)>> {
    let inside = len.is_multiple_of(SECTOR) && lba as u64 + (len / SECTOR) as u64 <= sectors as u64;
    let step = most * SECTOR;
    inside.then(|| (0..len).step_by(step).map(move |at| (lba as u64 + (at / SECTOR) as u64, at..len.min(at + step))))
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
/// None if kiro does not take it.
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
pub const ISO_PVD_SECTOR: u32 = 64;

/// Whether `sector` (sector `ISO_PVD_SECTOR` of a disk) is the start of
/// jiro's own ISO: then the disk is the stick jiro was started from, not
/// one to install it on.
pub fn jiro_iso(sector: &[u8]) -> bool {
    sector.len() >= 72 && &sector[..7] == b"\x01CD001\x01" && sector[40..72].trim_ascii_end() == b"JIRO"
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
    /// The bytes of registers kiro reads: up to the last port's.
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

    /// Where kiro puts a port's structures in its page: the command list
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

pub mod nvme {
    //! NVMe 1.4: the controller's registers (BAR 0), the commands kiro
    //! sends and the completions it reads.

    use super::{wide, MAX_RUN};

    pub const CAP: u64 = 0x00;
    pub const CC: u64 = 0x14;
    pub const CSTS: u64 = 0x1C;
    pub const AQA: u64 = 0x24;
    pub const ASQ: u64 = 0x28;
    pub const ACQ: u64 = 0x30;
    pub const CSTS_RDY: u32 = 1 << 0;
    pub const CSTS_CFS: u32 = 1 << 1;
    /// CC: enabled, NVM commands, 4 KiB pages, round robin, 64-byte
    /// submissions, 16-byte completions.
    pub const CC_ENABLE: u32 = 1 | 6 << 16 | 4 << 20;

    pub const ADMIN_CREATE_SQ: u8 = 0x01;
    pub const ADMIN_CREATE_CQ: u8 = 0x05;
    pub const ADMIN_LOG: u8 = 0x02;
    pub const ADMIN_IDENTIFY: u8 = 0x06;
    pub const IO_FLUSH: u8 = 0x00;
    pub const IO_WRITE: u8 = 0x01;
    pub const IO_READ: u8 = 0x02;
    pub const IO_DATASET: u8 = 0x09;

    /// Entries in each of kiro's queues (admin and I/O).
    pub const QUEUE: u16 = 16;

    /// What CAP says: the most entries a queue may have, the doorbells'
    /// stride (4 << DSTRD bytes), the time the controller may take to get
    /// ready (in 500 ms), and whether it takes NVM commands.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Caps {
        pub max_entries: u32,
        pub stride: u32,
        pub timeout: u32,
        pub nvm: bool,
        /// The smallest memory page it takes is 4 KiB.
        pub page_4k: bool,
    }

    pub fn caps(cap: u64) -> Caps {
        Caps {
            max_entries: (cap & 0xFFFF) as u32 + 1,
            stride: ((cap >> 32) & 0xF) as u32,
            timeout: ((cap >> 24) & 0xFF) as u32,
            nvm: cap >> 37 & 1 != 0,
            page_4k: (cap >> 48) & 0xF == 0,
        }
    }

    /// The register offset of queue `queue`'s doorbell: the submission
    /// tail, or the completion head.
    pub fn doorbell(stride: u32, queue: u16, completion: bool) -> u64 {
        0x1000 + (2 * queue as u64 + completion as u64) * (4u64 << stride)
    }

    /// The registers kiro writes, up to the I/O queue's completion doorbell.
    pub fn regs_len(stride: u32) -> u64 {
        doorbell(stride, 1, true) + 4
    }

    /// A submission queue entry.
    pub type Sqe = [u32; 16];

    fn sqe(opcode: u8, cid: u16, nsid: u32, prp: u64) -> Sqe {
        let mut e = [0u32; 16];
        e[0] = opcode as u32 | (cid as u32) << 16;
        e[1] = nsid;
        e[6] = prp as u32;
        e[7] = (prp >> 32) as u32;
        e
    }

    /// IDENTIFY: `cns` 1 the controller, 0 namespace `nsid`; 4 KiB to `prp`.
    pub fn identify(cid: u16, cns: u8, nsid: u32, prp: u64) -> Sqe {
        let mut e = sqe(ADMIN_IDENTIFY, cid, nsid, prp);
        e[10] = cns as u32;
        e
    }

    /// Creates I/O completion queue `qid` of `entries` at `prp`, polled.
    pub fn create_cq(cid: u16, qid: u16, entries: u16, prp: u64) -> Sqe {
        let mut e = sqe(ADMIN_CREATE_CQ, cid, 0, prp);
        e[10] = (entries as u32 - 1) << 16 | qid as u32;
        e[11] = 1; // physically contiguous, no interrupts
        e
    }

    /// Creates I/O submission queue `qid` of `entries` at `prp`, whose
    /// completions go to queue `cq`.
    pub fn create_sq(cid: u16, qid: u16, entries: u16, prp: u64, cq: u16) -> Sqe {
        let mut e = sqe(ADMIN_CREATE_SQ, cid, 0, prp);
        e[10] = (entries as u32 - 1) << 16 | qid as u32;
        e[11] = (cq as u32) << 16 | 1;
        e
    }

    /// The first 512 bytes of log page `log` (2: the disk's health) to `prp`.
    pub fn log(cid: u16, log: u8, prp: u64) -> Sqe {
        let mut e = sqe(ADMIN_LOG, cid, u32::MAX, prp);
        e[10] = log as u32 | (512 / 4 - 1) << 16;
        e
    }

    /// Frees the blocks of the one range at `prp` (`range`).
    pub fn deallocate(cid: u16, nsid: u32, prp: u64) -> Sqe {
        let mut e = sqe(IO_DATASET, cid, nsid, prp);
        e[11] = 1 << 2;
        e
    }

    pub fn range(lba: u64, n: u32) -> [u8; 16] {
        let mut r = [0u8; 16];
        r[4..8].copy_from_slice(&n.to_le_bytes());
        r[8..].copy_from_slice(&lba.to_le_bytes());
        r
    }

    /// Whether the controller takes `deallocate` (ONCS, from IDENTIFY
    /// CONTROLLER).
    pub fn deallocates(page: &[u8; 4096]) -> bool {
        page[520] & 1 << 2 != 0
    }

    /// Reads (or writes) `n` sectors (1 to `MAX_RUN`, whole blocks of
    /// `shift`) at sector `lba` of namespace `nsid`, to (or from) the pages in a row at `buf`; `list` is a page
    /// with `prp_list(buf)`.
    pub fn rw(cid: u16, write: bool, nsid: u32, lba: u64, n: usize, shift: u8, buf: u64, list: u64) -> Sqe {
        let lba = lba >> shift;
        let mut e = sqe(if write { IO_WRITE } else { IO_READ }, cid, nsid, buf);
        // The second pointer: the second page, or the list of the pages
        // after the first.
        let second = match n.div_ceil(8) {
            1 => 0,
            2 => buf + 4096,
            _ => list,
        };
        e[8] = second as u32;
        e[9] = (second >> 32) as u32;
        e[10] = lba as u32;
        e[11] = (lba >> 32) as u32;
        e[12] = (n as u32 >> shift) - 1;
        e
    }

    /// The PRP list of the pages at `buf`, but the first.
    pub fn prp_list(buf: u64) -> [u64; MAX_RUN / 8 - 1] {
        core::array::from_fn(|i| buf + (i as u64 + 1) * 4096)
    }

    /// The most sectors kiro moves in one command, from byte 77 (MDTS) of
    /// IDENTIFY CONTROLLER: 4 KiB pages as a power of two, 0 for no limit.
    pub fn max_run(page: &[u8; 4096]) -> usize {
        match page[77] {
            0 => MAX_RUN,
            m => (8usize << m.min(8)).min(MAX_RUN),
        }
    }

    pub fn flush(cid: u16, nsid: u32) -> Sqe {
        sqe(IO_FLUSH, cid, nsid, 0)
    }

    /// A completion's command id and status, if its phase bit is `phase`
    /// (the controller wrote it this time round the queue).
    pub fn cqe_done(dw3: u32, phase: bool) -> Option<(u16, u16)> {
        let p = dw3 >> 16 & 1 != 0;
        (p == phase).then_some((dw3 as u16, (dw3 >> 17) as u16))
    }

    /// The model, bytes 24-63 of IDENTIFY CONTROLLER.
    pub fn ctrl_model(page: &[u8; 4096]) -> [u8; 40] {
        let mut m = [b' '; 40];
        for (d, &s) in m.iter_mut().zip(&page[24..64]) {
            *d = super::printable(s);
        }
        m
    }

    /// The namespace's size in blocks and their size (`wide::shift`), if the
    /// format in use is one kiro takes, with no metadata; None for other
    /// formats, a format past the ones it lists (NLBAF), or a namespace of
    /// no blocks.
    pub fn ns_blocks(page: &[u8; 4096]) -> Option<(u64, u8)> {
        let nsze = u64::from_le_bytes(page[0..8].try_into().ok()?);
        let flbas = page[26];
        let index = (flbas & 0xF) as usize | (((flbas >> 5) & 0x3) as usize * 16);
        if index > page[25] as usize || index > 63 {
            return None;
        }
        let f = &page[128 + 4 * index..][..4];
        let metadata = u16::from_le_bytes([f[0], f[1]]);
        let shift = wide::shift(1u32.checked_shl(f[2] as u32)?)?;
        (metadata == 0 && nsze > 0).then_some((nsze, shift))
    }
}
