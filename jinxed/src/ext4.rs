//! ext2, ext3 and ext4, as Linux makes them, read only: 32 and 64-bit
//! volumes with blocks of 1 to 4 KiB, extents and the older block maps,
//! holes, data kept in inodes, folders of any size (read from end to end,
//! their hash trees too), symbolic links (followed inside the volume), and
//! the CRC-32C of everything read but files' own data. A volume not
//! unmounted has changes only in its journal: they are read from there
//! (`journal`), never written back.
//!
//! Nothing is trusted: a block outside the volume, a wrong checksum or an
//! impossible size is an error, never a panic, and what one look may cost
//! is bounded, so that a folder or a link that loops ends.

#[cfg(test)]
mod tests;
mod journal;

use crate::fat::{Change, Error, Sectors, SECTOR};
use journal::Replay;

/// Sectors of the superblock: 1024 bytes, 1024 from the volume's start.
const SUPER: usize = 1024;
const MAX_BLOCK: usize = 4096;
/// Blocks of metadata kept in memory.
const SLOTS: usize = 64;
const NEAR: usize = 8;
/// What one look may cost: blocks of folders and trees, and inodes.
const WORK: u32 = 65536;
/// With less than this left, a listing no longer looks where links lead.
const WORK_LINKS: u32 = WORK / 2;
/// Longest path kept for the last thing found.
const PATH_MAX: usize = 255;
const NAME_MAX: usize = 255;
/// Folders deep, and folders passed through on one path.
const DEEP: usize = 64;
/// Links followed on one path, as Linux.
const LINKS: u32 = 40;
/// A path with the links' targets put in it.
const ROOM: usize = 1024;

const ROOT: u32 = 2;

const COMPAT_JOURNAL: u32 = 0x4;
const COMPAT_SPARSE_SUPER2: u32 = 0x200;

const FILETYPE: u32 = 0x2;
const RECOVER: u32 = 0x4;
const META_BG: u32 = 0x10;
const EXTENTS: u32 = 0x40;
const BITS64: u32 = 0x80;
const CSUM_SEED: u32 = 0x2000;
/// The incompatible features read here. These change nothing for a reader:
/// MMP (0x100, against two writers), FLEX_BG (0x200), EA_INODE (0x400),
/// LARGEDIR (0x4000), and ENCRYPT and CASEFOLD (0x10000, 0x20000), which
/// inodes say for themselves; INLINE_DATA (0x8000) is an inode's too.
const KNOWN: u32 = FILETYPE | RECOVER | META_BG | EXTENTS | BITS64 | CSUM_SEED | 0x100 | 0x200 | 0x400 | 0x4000 | 0x8000 | 0x10000 | 0x20000;

const RO_SPARSE_SUPER: u32 = 0x1;
const RO_CSUM: u32 = 0x400;

const I_ENCRYPTED: u32 = 0x800;
const I_EXTENTS: u32 = 0x8_0000;
const I_INLINE: u32 = 0x1000_0000;

/// Why a volume is not mounted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Io,
    NotExt4,
    /// It is ext4, and this keeps jinxed from reading it.
    Refused(&'static str),
}

/// What an operation's error at mount says of the volume.
impl From<Error> for Why {
    fn from(e: Error) -> Why {
        match e {
            Error::Io => Why::Io,
            _ => Why::Refused("it is damaged"),
        }
    }
}

/// A file or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub folder: bool,
    /// 4 GiB - 1 for more, which `read` refuses.
    pub size: u32,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

const CRC: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { c >> 1 ^ 0x82F6_3B78 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// CRC-32C of `b`, going on from `c` (`!0` at first), not inverted at the
/// end: as ext4 keeps it.
fn crc(c: u32, b: &[u8]) -> u32 {
    b.iter().fold(c, |c, &b| c >> 8 ^ CRC[(c as u8 ^ b) as usize])
}

/// What the superblock says.
#[derive(Clone, Copy, Debug)]
struct Layout {
    /// Bytes a block.
    bs: u32,
    blocks: u32,
    /// Block 1 with blocks of 1 KiB, else 0.
    first: u32,
    per_group: u32,
    inodes_per_group: u32,
    inodes: u32,
    inode_size: u32,
    desc_size: u32,
    first_meta: u32,
    /// The groups with a copy of the superblock, when it lists them.
    copies: [u32; 2],
    compat: u32,
    incompat: u32,
    ro: u32,
    /// What every checksum begins with.
    seed: u32,
    journal: u32,
}

impl Layout {
    /// The layout superblock `s` describes, on `count` sectors.
    fn new(s: &[u8; SUPER], count: u32) -> Result<Layout, Why> {
        let log = u32_at(s, 0x18);
        if u16_at(s, 0x38) != 0xEF53 || log > 6 {
            return Err(Why::NotExt4);
        }
        // The first version had none of these.
        let new = u32_at(s, 0x4C) > 0;
        let (compat, incompat, ro) = if new { (u32_at(s, 0x5C), u32_at(s, 0x60), u32_at(s, 0x64)) } else { (0, 0, 0) };
        if ro & RO_CSUM != 0 && (s[0x175] != 1 || crc(!0, &s[..0x3FC]) != u32_at(s, 0x3FC)) {
            return Err(Why::Refused("the checksum of its superblock is wrong"));
        }
        if incompat & 0x8 != 0 {
            return Err(Why::Refused("it is another volume's journal"));
        }
        if incompat & !KNOWN != 0 {
            return Err(Why::Refused("it uses a feature jinxed does not know"));
        }
        let bs = 1024u32 << log;
        if bs as usize > MAX_BLOCK {
            return Err(Why::Refused("its blocks are larger than 4 KiB"));
        }
        let wide = incompat & BITS64 != 0;
        let blocks = u32_at(s, 0x4) as u64 | if wide { (u32_at(s, 0x150) as u64) << 32 } else { 0 };
        if blocks * (bs as u64 / SECTOR as u64) > count as u64 {
            return Err(Why::Refused("it is larger than its partition"));
        }
        let l = Layout {
            bs,
            blocks: blocks as u32,
            first: u32_at(s, 0x14),
            per_group: u32_at(s, 0x20),
            inodes_per_group: u32_at(s, 0x28),
            inodes: u32_at(s, 0),
            inode_size: if new { u16_at(s, 0x58) as u32 } else { 128 },
            desc_size: if wide { u16_at(s, 0xFE) as u32 } else { 32 },
            first_meta: if incompat & META_BG != 0 { u32_at(s, 0x104) } else { u32::MAX },
            copies: [u32_at(s, 0x24C), u32_at(s, 0x250)],
            compat,
            incompat,
            ro,
            seed: if incompat & CSUM_SEED != 0 { u32_at(s, 0x270) } else { crc(!0, &s[0x68..0x78]) },
            journal: if compat & COMPAT_JOURNAL != 0 { u32_at(s, 0xE0) } else { 0 },
        };
        let sound = l.first <= 1
            && l.blocks > l.first
            && l.per_group > 0
            && l.inodes_per_group > 0
            && l.inode_size.is_power_of_two()
            && (128..=bs).contains(&l.inode_size)
            && l.desc_size.is_power_of_two()
            && (if wide { 64 } else { 32 }..=1024).contains(&l.desc_size);
        if sound { Ok(l) } else { Err(Why::Refused("its superblock is damaged")) }
    }

    fn holds(&self, block: u32, n: u32) -> bool {
        block.checked_add(n).is_some_and(|end| end <= self.blocks)
    }

    /// Whether group `g` begins with a copy of the superblock.
    fn has_super(&self, g: u32) -> bool {
        if self.compat & COMPAT_SPARSE_SUPER2 != 0 {
            return g == 0 || self.copies.contains(&g);
        }
        let power = |of: u32| {
            let mut n = g;
            while n.is_multiple_of(of) {
                n /= of;
            }
            n == 1
        };
        g <= 1 || self.ro & RO_SPARSE_SUPER == 0 || power(3) || power(5) || power(7)
    }

    /// The block with the descriptor of group `g`.
    fn descriptors(&self, g: u32) -> Option<u32> {
        let per = self.bs / self.desc_size;
        let k = g / per;
        if k < self.first_meta {
            // After the superblock, which with 1 KiB blocks is block 1
            // even when the first group begins at 0.
            return k.checked_add(1 + (self.bs == SUPER as u32) as u32);
        }
        // In the first group of those it describes.
        let own = k * per;
        let at = self.first.checked_add(own.checked_mul(self.per_group)?)?;
        let after = self.has_super(own) as u32 + (own == 0 && self.bs == SUPER as u32 && self.first == 0) as u32;
        at.checked_add(after)
    }
}

/// What of an inode reading needs.
#[derive(Clone, Copy)]
struct Inode {
    ino: u32,
    mode: u16,
    flags: u32,
    size: u64,
    /// Its own checksums begin with this.
    seed: u32,
    /// Its map of blocks, or its first 60 bytes of data.
    root: [u8; 60],
    /// Where `root` is (block, offset), and the rest of its data when it is
    /// in the inode (offsets in the same block).
    block: u32,
    at: usize,
    more: (usize, usize),
}

impl Inode {
    fn is(&self, kind: u16) -> bool {
        self.mode & 0xF000 == kind
    }

    fn folder(&self) -> bool {
        self.is(0x4000)
    }

    fn link(&self) -> bool {
        self.is(0xA000)
    }

    fn file(&self) -> bool {
        self.is(0x8000)
    }
}

/// Where in inode `raw` the data past its first 60 bytes is: the value of
/// attribute "system.data" (offset, end), if there is one.
fn inline(raw: &[u8]) -> Result<(usize, usize), Error> {
    if raw.len() <= 128 {
        return Ok((0, 0));
    }
    let base = 128 + u16_at(raw, 0x80) as usize + 4;
    if base > raw.len() || u32_at(raw, base - 4) != 0xEA02_0000 {
        return Ok((0, 0));
    }
    let mut at = base;
    // Four zeros end the list.
    while at + 16 <= raw.len() && u32_at(raw, at) != 0 {
        let e = &raw[at..];
        let n = e[0] as usize;
        if e.len() < 16 + n {
            return Err(Error::Broken);
        }
        if e[1] == 7 && &e[16..16 + n] == b"data" {
            let (from, len) = (base + u16_at(e, 2) as usize, u32_at(e, 8) as usize);
            // In the inode only, not in one of its own.
            let end = from.checked_add(len).filter(|&end| end <= raw.len() && u32_at(e, 4) == 0);
            return end.map(|end| (from, end)).ok_or(Error::Broken);
        }
        at += (16 + n).next_multiple_of(4);
    }
    Ok((0, 0))
}

/// Where a tree of extents leads for one block.
enum Step {
    /// This block, and how many follow it.
    At(u64, u32),
    Hole(u32),
    /// The node to look in next, how deep it is, and the first block that is
    /// not its own.
    Down(u64, u16, u64),
}

/// Looks for block `l` in `node`, whose own blocks end at `until`; `depth`
/// is what it must have (None for the root).
fn extent(node: &[u8], l: u32, until: u64, depth: Option<u16>) -> Result<Step, Error> {
    let (n, max, deep) = (u16_at(node, 2) as usize, u16_at(node, 4) as usize, u16_at(node, 6));
    if u16_at(node, 0) != 0xF30A || n > max || 12 + 12 * max > node.len() || deep > 5 || depth.is_some_and(|d| d != deep) {
        return Err(Error::Broken);
    }
    let entries = || node[12..12 + 12 * n].chunks_exact(12);
    let k = entries().take_while(|e| u32_at(e, 0) <= l).count();
    let until = entries().nth(k).map_or(until, |e| until.min(u32_at(e, 0) as u64));
    let hole = Step::Hole(until.saturating_sub(l as u64).clamp(1, u32::MAX as u64) as u32);
    let Some(e) = k.checked_sub(1).and_then(|k| entries().nth(k)) else { return Ok(hole) };
    if deep > 0 {
        return Ok(Step::Down(u32_at(e, 4) as u64 | (u16_at(e, 8) as u64) << 32, deep - 1, until));
    }
    // Past 32768: kept for the file, but never written: zeros.
    let (len, unwritten) = match u16_at(e, 4) as u32 {
        len @ 0..=32768 => (len, false),
        len => (len - 32768, true),
    };
    let k = l - u32_at(e, 0);
    if k >= len {
        return Ok(hole);
    }
    if unwritten {
        return Ok(Step::Hole(len - k));
    }
    Ok(Step::At((u32_at(e, 8) as u64 | (u16_at(e, 6) as u64) << 32) + k as u64, len - k))
}

/// The block `table` has at `k`, and how many follow it one after the
/// other (0: a hole).
fn run(table: &[u8], k: usize) -> (u32, u32) {
    let b = u32_at(table, 4 * k);
    let next = |j: u32| if b == 0 { 0 } else { b.wrapping_add(j) };
    let n = table[4 * k..].chunks_exact(4).zip(0..).take_while(|(p, j)| u32_at(p, 0) == next(*j)).count();
    (b, n as u32)
}

/// A block of metadata in memory.
#[derive(Clone, Copy)]
struct Slot {
    block: Option<u32>,
    /// The inode it was found sound for: its checksum begins with it.
    sound: u32,
    used: u32,
}

const EMPTY: Slot = Slot { block: None, sound: 0, used: 0 };

/// Folders on the way to a place.
#[derive(Clone, Copy)]
struct Trail {
    /// The folders above, as `..` goes, the root first.
    up: [u32; DEEP],
    n: usize,
    /// Every folder passed through, so that a listing does not name a link
    /// that leads back to one: what copies or deletes a folder with all it
    /// holds would never end.
    seen: [u32; DEEP],
    m: usize,
    /// A folder passed through does not let others in.
    shut: bool,
}

impl Trail {
    fn new() -> Trail {
        Trail { up: [ROOT; DEEP], n: 1, seen: [ROOT; DEEP], m: 1, shut: false }
    }

    fn passed(&self, ino: u32) -> bool {
        self.seen[..self.m].contains(&ino)
    }

    fn last(&self) -> u32 {
        self.up[self.n - 1]
    }

    fn enter(&mut self, ino: u32) -> Result<(), Error> {
        *self.up.get_mut(self.n).ok_or(Error::Broken)? = ino;
        self.n += 1;
        if !self.passed(ino) {
            *self.seen.get_mut(self.m).ok_or(Error::Broken)? = ino;
            self.m += 1;
        }
        Ok(())
    }
}

/// What is done with each name of a folder (`each`).
type OnName<'a, V> = dyn FnMut(&mut V, &[u8], u32, u8) -> Result<bool, Error> + 'a;

/// An ext2, ext3 or ext4 volume on `S`, with memory `M` for its blocks.
pub struct Ext4<S, M> {
    disk: S,
    l: Layout,
    cache: M,
    slots: [Slot; SLOTS],
    clock: u32,
    /// What this look may still cost.
    work: u32,
    /// The blocks whose newest copy is in the journal.
    replay: Option<Replay<M>>,
    /// The last run of blocks found: (inode, its block, on the disk, how
    /// many).
    run: (u32, u32, u32, u32),
    /// The last block read of some folders, by inode: (inode, its block). A
    /// name is looked for from there on, as those of a folder being copied
    /// follow each other.
    near: [(u32, u32); NEAR],
    /// The last path found, and what it is.
    last: [u8; PATH_MAX],
    last_len: Option<usize>,
    last_found: (Inode, Trail),
}

impl<S: Sectors, M: AsRef<[u8]> + AsMut<[u8]>> Ext4<S, M> {
    /// Mounts the volume `disk` holds from its first sector on. `take`
    /// gives that many bytes, all zeros, or None.
    pub fn mount(mut disk: S, take: fn(usize) -> Option<M>) -> Result<Ext4<S, M>, Why> {
        const FIRST: u32 = (SUPER / SECTOR) as u32;
        let mut s = [0; SUPER];
        if disk.count() < 2 * FIRST {
            return Err(Why::NotExt4);
        }
        disk.read(FIRST, &mut s).map_err(|_| Why::Io)?;
        let l = Layout::new(&s, disk.count())?;
        let none = Inode { ino: 0, mode: 0, flags: 0, size: 0, seed: 0, root: [0; 60], block: 0, at: 0, more: (0, 0) };
        let mut v = Ext4 {
            disk,
            l,
            cache: take(SLOTS * l.bs as usize).ok_or(Why::Refused("there is too little memory for it"))?,
            slots: [EMPTY; SLOTS],
            clock: 0,
            work: WORK,
            replay: None,
            run: (0, 0, 0, 0),
            near: [(0, 0); NEAR],
            last: [0; PATH_MAX],
            last_len: None,
            last_found: (none, Trail::new()),
        };
        if l.incompat & RECOVER != 0 {
            v.replay = v.read_journal(take)?;
            // What was read may be older than the journal, the superblock
            // too.
            v.slots = [EMPTY; SLOTS];
            v.run = (0, 0, 0, 0);
            let i = v.load(SUPER as u32 / l.bs)?;
            s.copy_from_slice(&v.bytes(i)[SUPER % l.bs as usize..][..SUPER]);
            v.l = Layout::new(&s, v.disk.count())?;
            if v.l.bs != l.bs {
                return Err(Why::Refused("its superblock is damaged"));
            }
        }
        if !v.inode(ROOT)?.folder() {
            return Err(Why::Refused("it is damaged"));
        }
        Ok(v)
    }

    pub fn kind(&self) -> &'static str {
        // What Linux's own tools go by: features ext3 does not have.
        if self.l.incompat & !(FILETYPE | RECOVER | META_BG) != 0 || self.l.ro & !0x7 != 0 {
            "ext4"
        } else if self.l.compat & COMPAT_JOURNAL != 0 {
            "ext3"
        } else {
            "ext2"
        }
    }

    pub fn disk(&self) -> &S {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut S {
        &mut self.disk
    }

    pub fn set_time(&mut self, _: (u16, u16)) {}

    pub fn change(&mut self, _: Change) -> Result<(), Error> {
        Err(Error::ReadOnly)
    }

    fn spend(&mut self) -> Result<(), Error> {
        self.work = self.work.checked_sub(1).ok_or(Error::Broken)?;
        Ok(())
    }

    fn sums(&self) -> bool {
        self.l.ro & RO_CSUM != 0
    }

    /// Whether the newest copy of block `b` is in the journal.
    fn moved(&self, b: u32) -> bool {
        self.replay.as_ref().is_some_and(|r| r.find(b).is_some())
    }

    /// Block `b` in memory: its slot.
    fn load(&mut self, b: u32) -> Result<usize, Error> {
        self.clock = self.clock.wrapping_add(1);
        if let Some(i) = self.slots.iter().position(|s| s.block == Some(b)) {
            self.slots[i].used = self.clock;
            return Ok(i);
        }
        if !self.l.holds(b, 1) {
            return Err(Error::Broken);
        }
        let i = (0..SLOTS).min_by_key(|&i| self.slots[i].used).unwrap_or(0);
        self.slots[i] = EMPTY;
        let copy = self.replay.as_ref().and_then(|r| r.find(b));
        let at = copy.map_or(b, |c| c.place);
        let bs = self.l.bs as usize;
        let buf = &mut self.cache.as_mut()[i * bs..][..bs];
        self.disk.read(at * (self.l.bs / SECTOR as u32), buf).map_err(|_| Error::Io)?;
        if copy.is_some_and(|c| !c.sound(buf)) {
            return Err(Error::Broken);
        }
        if copy.is_some_and(|c| c.escaped) {
            buf[..4].copy_from_slice(&journal::MAGIC.to_be_bytes());
        }
        self.slots[i] = Slot { block: Some(b), sound: 0, used: self.clock };
        Ok(i)
    }

    fn bytes(&self, slot: usize) -> &[u8] {
        let bs = self.l.bs as usize;
        &self.cache.as_ref()[slot * bs..][..bs]
    }

    fn inode(&mut self, ino: u32) -> Result<Inode, Error> {
        self.spend()?;
        let l = self.l;
        if ino == 0 || ino > l.inodes {
            return Err(Error::Broken);
        }
        let (g, k) = ((ino - 1) / l.inodes_per_group, (ino - 1) % l.inodes_per_group);
        let i = self.load(l.descriptors(g).ok_or(Error::Broken)?)?;
        let d = &self.bytes(i)[(g % (l.bs / l.desc_size) * l.desc_size) as usize..][..l.desc_size as usize];
        if self.sums() {
            let c = crc(crc(crc(l.seed, &g.to_le_bytes()), &d[..0x1E]), &[0; 2]);
            if crc(c, &d[0x20..]) as u16 != u16_at(d, 0x1E) {
                return Err(Error::Broken);
            }
        }
        if d.len() >= 64 && u32_at(d, 0x28) != 0 {
            return Err(Error::Broken);
        }
        let per = l.bs / l.inode_size;
        let block = u32_at(d, 8).checked_add(k / per).ok_or(Error::Broken)?;
        let i = self.load(block)?;
        let from = (k % per * l.inode_size) as usize;
        let raw = &self.bytes(i)[from..][..l.inode_size as usize];
        let seed = crc(crc(l.seed, &ino.to_le_bytes()), &raw[0x64..0x68]);
        if self.sums() {
            let mut c = crc(crc(crc(seed, &raw[..0x7C]), &[0; 2]), &raw[0x7E..0x80]);
            let mut want = u16_at(raw, 0x7C) as u32;
            let mut mask = 0xFFFF;
            if raw.len() > 128 {
                c = crc(c, &raw[0x80..0x82]);
                // The other half, in inodes made with room for it.
                let half = if u16_at(raw, 0x80) >= 4 { [0; 2] } else { [raw[0x82], raw[0x83]] };
                if u16_at(raw, 0x80) >= 4 {
                    want |= (u16_at(raw, 0x82) as u32) << 16;
                    mask = !0;
                }
                c = crc(crc(c, &half), &raw[0x84..]);
            }
            if c & mask != want {
                return Err(Error::Broken);
            }
        }
        let (mode, flags) = (u16_at(raw, 0), u32_at(raw, 0x20));
        // Deleted, or in a form jinxed cannot read.
        if mode == 0 || u16_at(raw, 0x1A) == 0 || flags & I_ENCRYPTED != 0 {
            return Err(Error::Broken);
        }
        let more = if flags & I_INLINE != 0 { inline(raw)? } else { (0, 0) };
        let high = if mode & 0xF000 == 0x8000 { u32_at(raw, 0x6C) } else { 0 };
        Ok(Inode {
            ino,
            mode,
            flags,
            size: u32_at(raw, 4) as u64 | (high as u64) << 32,
            seed,
            root: core::array::from_fn(|k| raw[0x28 + k]),
            block,
            at: from + 0x28,
            more: (from + more.0, from + more.1),
        })
    }

    /// Block `l` of `i` on the disk (0: a hole), and how many go on from
    /// there one after the other.
    fn map(&mut self, i: &Inode, l: u32) -> Result<(u32, u32), Error> {
        let (ino, first, b, n) = self.run;
        if ino == i.ino && l >= first && l - first < n {
            let k = l - first;
            return Ok((if b == 0 { 0 } else { b + k }, n - k));
        }
        let (b, n) = if i.flags & I_EXTENTS != 0 { self.extents(i, l)? } else { self.pointers(i, l)? };
        if b != 0 && !self.l.holds(b, n) {
            return Err(Error::Broken);
        }
        self.run = (i.ino, l, b, n);
        Ok((b, n))
    }

    fn extents(&mut self, i: &Inode, l: u32) -> Result<(u32, u32), Error> {
        let mut step = extent(&i.root, l, 1 << 32, None)?;
        loop {
            match step {
                Step::At(b, n) => return u32::try_from(b).ok().filter(|&b| b > 0).map(|b| (b, n)).ok_or(Error::Broken),
                Step::Hole(n) => return Ok((0, n)),
                Step::Down(b, depth, until) => {
                    self.spend()?;
                    let k = self.load(u32::try_from(b).map_err(|_| Error::Broken)?)?;
                    let node = self.bytes(k);
                    if self.sums() && self.slots[k].sound != i.ino {
                        let end = 12 + 12 * u16_at(node, 4) as usize;
                        if end + 4 > node.len() || crc(i.seed, &node[..end]) != u32_at(node, end) {
                            return Err(Error::Broken);
                        }
                        self.slots[k].sound = i.ino;
                    }
                    step = extent(self.bytes(k), l, until, Some(depth))?;
                }
            }
        }
    }

    /// As ext2 has it: 12 blocks, then a block of pointers, then a block of
    /// pointers to those, then one more level.
    fn pointers(&mut self, i: &Inode, l: u32) -> Result<(u32, u32), Error> {
        if l < 12 {
            return Ok(run(&i.root[..48], l as usize));
        }
        let per = self.l.bs as u64 / 4;
        let mut rest = l as u64 - 12;
        // The blocks under one pointer of this level.
        let mut span = per;
        for level in 12..15 {
            if rest < span {
                let mut b = u32_at(&i.root, 4 * level);
                loop {
                    if b == 0 {
                        return Ok((0, (span - rest) as u32));
                    }
                    self.spend()?;
                    let k = self.load(b)?;
                    span /= per;
                    let at = (rest / span) as usize;
                    rest %= span;
                    if span == 1 {
                        return Ok(run(self.bytes(k), at));
                    }
                    b = u32_at(self.bytes(k), 4 * at);
                }
            }
            rest -= span;
            span *= per;
        }
        Err(Error::Broken)
    }

    /// The data of `i` from `offset`, into `buf`: how many bytes.
    fn content(&mut self, i: &Inode, offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        let want = buf.len().min(i.size.saturating_sub(offset).min(usize::MAX as u64) as usize);
        let bs = self.l.bs as usize;
        let mut done = 0;
        while done < want {
            let pos = offset + done as u64;
            let left = want - done;
            if i.flags & I_INLINE != 0 {
                // In the inode: 60 bytes, then the attribute's.
                let (from, end) = match pos {
                    0..60 => (i.at + pos as usize, i.at + 60),
                    _ => (i.more.0.saturating_add(pos as usize - 60), i.more.1),
                };
                let n = left.min(end.checked_sub(from).filter(|&n| n > 0).ok_or(Error::Broken)?);
                let k = self.load(i.block)?;
                buf[done..done + n].copy_from_slice(&self.bytes(k)[from..from + n]);
                done += n;
                continue;
            }
            let l = u32::try_from(pos / bs as u64).map_err(|_| Error::Broken)?;
            let o = (pos % bs as u64) as usize;
            let (b, n) = self.map(i, l)?;
            let run = (n as usize * bs - o).min(left);
            let to = &mut buf[done..done + run];
            if b == 0 {
                to.fill(0);
                done += run;
                continue;
            }
            if self.moved(b) {
                let k = self.load(b)?;
                let n = run.min(bs - o);
                buf[done..done + n].copy_from_slice(&self.bytes(k)[o..o + n]);
                done += n;
                continue;
            }
            // Up to the next block that is in the journal.
            let plain = match self.replay {
                Some(_) => (1..n).take_while(|&k| (k as usize * bs) < o + run && !self.moved(b + k)).count() + 1,
                None => n as usize,
            };
            let to = &mut to[..run.min(plain * bs - o)];
            let lba = b * (bs / SECTOR) as u32 + (o / SECTOR) as u32;
            let o = o % SECTOR;
            done += if o == 0 && to.len() >= SECTOR {
                let n = to.len() / SECTOR * SECTOR;
                self.disk.read(lba, &mut to[..n]).map_err(|_| Error::Io)?;
                n
            } else {
                let mut s = [0; SECTOR];
                self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
                let n = to.len().min(SECTOR - o);
                to[..n].copy_from_slice(&s[o..o + n]);
                n
            };
        }
        Ok(done)
    }

    /// Calls `f(self, name, inode, kind)` for each thing in folder `dir`
    /// until it says false, from its block `first` on, then those before;
    /// kind as entries have it, 0 when they do not say.
    fn each(&mut self, dir: &Inode, first: u32, f: &mut OnName<Self>) -> Result<(), Error> {
        if dir.flags & I_INLINE != 0 {
            // After the number of the folder above.
            if self.names(dir.block, dir.at + 4, dir.at + 60, f)? {
                self.names(dir.block, dir.more.0, dir.more.1, f)?;
            }
            return Ok(());
        }
        let bs = self.l.bs;
        let n = dir.size.div_ceil(bs as u64) as u32;
        for l in (first..n).chain(0..first.min(n)) {
            self.spend()?;
            self.near[dir.ino as usize % NEAR] = (dir.ino, l);
            let (b, _) = self.map(dir, l)?;
            if b == 0 {
                return Err(Error::Broken);
            }
            let k = self.load(b)?;
            if self.sums() && self.slots[k].sound != dir.ino {
                if !names_sound(self.bytes(k), dir.seed) {
                    return Err(Error::Broken);
                }
                self.slots[k].sound = dir.ino;
            }
            if !self.names(b, 0, bs as usize, f)? {
                break;
            }
        }
        Ok(())
    }

    /// As `each`, for the entries from `at` to `end` in block `b`; false if
    /// `f` said so.
    fn names(&mut self, b: u32, mut at: usize, end: usize, f: &mut OnName<Self>) -> Result<bool, Error> {
        let mut name = [0; NAME_MAX];
        while at < end {
            // `f` may have put something else in its slot.
            let k = self.load(b)?;
            let e = &self.bytes(k)[at..end];
            if e.len() < 8 {
                return Err(Error::Broken);
            }
            let (ino, len, n) = (u32_at(e, 0), u16_at(e, 4) as usize, e[6] as usize);
            let kind = if self.l.incompat & FILETYPE != 0 { e[7] } else { 0 };
            if len % 4 != 0 || len < 8 + n || len > e.len() {
                return Err(Error::Broken);
            }
            at += len;
            name[..n].copy_from_slice(&e[8..8 + n]);
            let name = &name[..n];
            if ino != 0 && !matches!(name, b"" | b"." | b"..") && !f(self, name, ino, kind)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Follows `path` from where `trail` is, through the links on the way.
    fn walk(&mut self, trail: &mut Trail, path: &[u8]) -> Result<Inode, Error> {
        // What is left of the path, at the end of `text`.
        let mut text = [0; ROOM];
        let mut from = ROOM.checked_sub(path.len()).ok_or(Error::NotFound)?;
        text[from..].copy_from_slice(path);
        let mut links = 0;
        let mut here = self.inode(trail.last())?;
        while let Some(skip) = text[from..].iter().position(|&c| c != b'/') {
            let start = from + skip;
            from = text[start..].iter().position(|&c| c == b'/').map_or(ROOM, |n| start + n);
            let part = &text[start..from];
            if !here.folder() {
                return Err(Error::NotAFolder);
            }
            trail.shut |= here.mode & 1 == 0;
            match part {
                b"." => continue,
                b".." => {
                    trail.n = (trail.n - 1).max(1);
                    here = self.inode(trail.last())?;
                    continue;
                }
                _ => {}
            }
            let mut found = None;
            let first = match self.near[here.ino as usize % NEAR] {
                (ino, l) if ino == here.ino => l,
                _ => 0,
            };
            self.each(&here, first, &mut |_, name, ino, _| {
                if name == part {
                    found = Some(ino);
                }
                Ok(found.is_none())
            })?;
            let next = self.inode(found.ok_or(Error::NotFound)?)?;
            if next.link() {
                links += 1;
                let n = next.size.min(ROOM as u64) as usize;
                if links > LINKS || n == 0 || n >= from {
                    return Err(Error::Broken);
                }
                // Its target goes before what is left.
                from -= 1;
                text[from] = b'/';
                from -= n;
                let to = &mut text[from..from + n];
                if next.flags & (I_EXTENTS | I_INLINE) == 0 && n < 60 {
                    to.copy_from_slice(&next.root[..n]);
                } else if self.content(&next, 0, to)? != n {
                    return Err(Error::Broken);
                }
                if text[from] == b'/' {
                    trail.n = 1;
                    here = self.inode(ROOT)?;
                }
                continue;
            }
            if next.folder() {
                trail.enter(next.ino)?;
            }
            here = next;
        }
        Ok(here)
    }

    fn look(&mut self, path: &str) -> Result<(Inode, Trail), Error> {
        self.work = WORK;
        if self.last_len.is_some_and(|n| self.last[..n] == *path.as_bytes()) {
            return Ok(self.last_found);
        }
        let mut trail = Trail::new();
        let i = self.walk(&mut trail, path.as_bytes())?;
        // Not a device, a pipe or a socket.
        if !i.folder() && !i.file() {
            return Err(Error::NotFound);
        }
        if path.len() <= PATH_MAX {
            self.last[..path.len()].copy_from_slice(path.as_bytes());
            self.last_len = Some(path.len());
            self.last_found = (i, trail);
        }
        Ok((i, trail))
    }

    /// What `path` (from the volume's root, `/` between names; "" for the
    /// root) is.
    pub fn find(&mut self, path: &str) -> Result<Entry, Error> {
        let (i, _) = self.look(path)?;
        Ok(Entry { folder: i.folder(), size: if i.folder() { 0 } else { i.size.min(u32::MAX as u64) as u32 } })
    }

    /// Whether anyone may read `path`, as Linux has it for who is neither
    /// its owner nor in its group.
    pub fn open_to_all(&mut self, path: &str) -> Result<bool, Error> {
        let (i, trail) = self.look(path)?;
        Ok(!trail.shut && i.mode & 4 != 0)
    }

    /// Calls `f(name, is_folder)` for each file and folder in folder
    /// `path`, and each link to one. Not named: what cannot be opened
    /// (devices, links to nothing), a link back to a folder on the way
    /// here, and names a path of arcane cannot hold.
    pub fn list(&mut self, path: &str, f: &mut dyn FnMut(&str, bool)) -> Result<(), Error> {
        let (dir, trail) = self.look(path)?;
        if !dir.folder() {
            return Err(Error::NotAFolder);
        }
        self.each(&dir, 0, &mut |v, name, ino, kind| {
            let Ok(text) = core::str::from_utf8(name) else { return Ok(true) };
            if text.contains(|c: char| c.is_control() || c == '/') {
                return Ok(true);
            }
            let (folder, ino) = match kind {
                1 => (false, ino),
                2 => (true, ino),
                // shortcut: after some thousand links to large folders, the
                // rest are named as files, until folders are found by hash.
                7 if v.work < WORK_LINKS => (false, ino),
                0 | 7 => match v.walk(&mut trail.clone(), name) {
                    Ok(i) if i.folder() || i.file() => (i.folder(), i.ino),
                    Err(Error::Io) => return Err(Error::Io),
                    _ => return Ok(true),
                },
                _ => return Ok(true),
            };
            if !folder || !trail.passed(ino) {
                f(text, folder);
            }
            Ok(true)
        })
    }

    /// Reads file `path` from `offset` into `buf`: the bytes read (0 at
    /// its end). None of a file over 4 GiB, whose end could not be asked for.
    pub fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, Error> {
        let (i, _) = self.look(path)?;
        if i.folder() {
            return Err(Error::IsAFolder);
        }
        if i.size > u32::MAX as u64 {
            return Err(Error::Broken);
        }
        self.content(&i, offset as u64, buf)
    }
}

/// Whether the checksum of folder block `b` is right: at its end, or, in a
/// block of the folder's hash tree, after the room for its entries. (Those
/// have one entry up to the end, where Linux may leave what was the end of
/// an ordinary block.)
fn names_sound(b: &[u8], seed: u32) -> bool {
    let bs = b.len();
    let at = match u16_at(b, 4) as usize {
        n if n == bs => 8,
        12 if u16_at(b, 16) as usize == bs - 12 => 32,
        _ => {
            let end = &b[bs - 12..];
            return end[..8] == [0, 0, 0, 0, 12, 0, 0, 0xDE] && crc(seed, &b[..bs - 12]) == u32_at(end, 8);
        }
    };
    let (most, n) = (u16_at(b, at) as usize, u16_at(b, at + 2) as usize);
    let sum = at + 8 * most;
    n <= most && sum + 8 <= bs && crc(crc(crc(seed, &b[..at + 8 * n]), &b[sum..sum + 4]), &[0; 4]) == u32_at(b, sum + 4)
}
