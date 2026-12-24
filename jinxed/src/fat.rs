//! FAT16 and FAT32: the file systems USB sticks come with. A stick holds
//! one on the whole of it, or in a partition of an MBR or GPT table; the
//! first one jinxed knows is used. Long names (VFAT) are read and written,
//! names are matched without case. Nothing is trusted: a sector, a
//! cluster or a chain that points outside the volume, or loops, is an
//! error, never a panic or a read or write elsewhere. Writing is in
//! `write`.

#[cfg(test)]
mod tests;
mod exfat;
mod write;

pub use exfat::Exfat;
pub use write::{date_time, Change};

pub const SECTOR: usize = 512;
/// Longest name kept, in UTF-8 bytes (longer ones are not listed).
pub const NAME_MAX: usize = 255;
/// Most bytes a folder may span: 65536 entries, FAT's own limit.
const FOLDER_MAX: u32 = 65536 * 32;
/// Longest path kept for the last thing found.
const PATH_MAX: usize = 255;

/// Where the sectors come from: `buf` is one or more whole ones, from
/// `lba` on.
#[allow(clippy::result_unit_err)]
pub trait Sectors {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()>;
    fn write(&mut self, lba: u32, buf: &[u8]) -> Result<(), ()>;
    /// How many there are.
    fn count(&self) -> u32;
    /// The size of the disk's own blocks (`wide::shift`), which its
    /// partition table counts in.
    fn shift(&self) -> u8 {
        0
    }
    /// A change is done, or failed, but for giving back what is not used,
    /// which may take as long again: a limit on its time starts anew.
    fn renew(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Io,
    /// No FAT16 or FAT32 file system jinxed can read.
    NotFat,
    NotFound,
    NotAFolder,
    IsAFolder,
    /// The file system says something impossible.
    Broken,
    Exists,
    NotEmpty,
    /// No free cluster, or no room in FAT16's root folder.
    Full,
    /// A name FAT cannot hold.
    BadName,
    IntoItself,
    /// A write past the end of the file (`put`).
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fat16,
    Fat32,
}

/// A file or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub folder: bool,
    pub size: u32,
    /// Its first cluster; 0 for the root folder (and an empty file).
    cluster: u32,
}

/// Where the file system is, from its boot sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub kind: Kind,
    /// Sectors a cluster.
    spc: u32,
    fat: u32,
    /// FAT16's root folder: its first sector and how many.
    root: u32,
    root_sectors: u32,
    /// FAT32's root folder.
    root_cluster: u32,
    data: u32,
    /// Clusters 2 to `clusters + 1` exist.
    clusters: u32,
    /// The FATs: how many, and the sectors of each.
    fats: u32,
    fat_size: u32,
    /// FAT32's FSInfo sector.
    fsinfo: Option<u32>,
}

fn u16_at(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The layout the boot sector `s` describes, for a volume of `count`
/// sectors from sector `start` of the disk.
pub fn layout(s: &[u8; SECTOR], start: u32, count: u32) -> Result<Layout, Error> {
    if s[510] != 0x55 || s[511] != 0xAA || !matches!(s[0], 0xEB | 0xE9) {
        return Err(Error::NotFat);
    }
    // The volume's own sectors, up to 4096 bytes, that it counts in.
    let k = crate::storage::wide::shift(u16_at(s, 11)).ok_or(Error::NotFat)?;
    let spc = (s[13] as u32) << k;
    let (reserved, fats, root_entries) = (u16_at(s, 14), s[16] as u32, u16_at(s, 17));
    if !spc.is_power_of_two() || reserved == 0 || !(1..=2).contains(&fats) {
        return Err(Error::NotFat);
    }
    let fat_size = match u16_at(s, 22) {
        0 => u32_at(s, 36),
        n => n,
    };
    let total = match u16_at(s, 19) {
        0 => u32_at(s, 32),
        n => n,
    };
    if fat_size == 0 || total > count >> k || fat_size > count >> k {
        return Err(Error::NotFat);
    }
    let (reserved, fat_size, total) = (reserved << k, fat_size << k, total << k);
    let root_sectors = (root_entries * 32).div_ceil((SECTOR as u32) << k) << k;
    let data = reserved as u64 + fats as u64 * fat_size as u64 + root_sectors as u64;
    if data >= total as u64 {
        return Err(Error::NotFat);
    }
    let clusters = (total - data as u32) / spc;
    let kind = match clusters {
        // FAT12, on floppies: not kept.
        0..4085 => return Err(Error::NotFat),
        4085..65525 if root_entries > 0 => Kind::Fat16,
        65525.. if root_entries == 0 && u16_at(s, 22) == 0 => Kind::Fat32,
        _ => return Err(Error::NotFat),
    };
    // A FAT too small for its clusters: only the ones it holds are used.
    let per = if kind == Kind::Fat16 { 2 } else { 4 };
    let held = (fat_size as u64 * SECTOR as u64 / per).saturating_sub(2);
    let clusters = clusters.min(held.min(u32::MAX as u64) as u32);
    // FAT32's cluster numbers have 28 bits, and the last ones mean "bad"
    // and "end".
    let clusters = clusters.min(0x0FFF_FFF5);
    let l = Layout {
        kind,
        spc,
        fat: start + reserved,
        root: start + reserved + fats * fat_size,
        root_sectors,
        root_cluster: u32_at(s, 44),
        data: start + data as u32,
        clusters,
        fats,
        fat_size,
        fsinfo: match (kind, u16_at(s, 48)) {
            (Kind::Fat32, n) if n > 0 && n << k < reserved => Some(start + (n << k)),
            _ => None,
        },
    };
    if kind == Kind::Fat32 && !l.valid(l.root_cluster) {
        return Err(Error::NotFat);
    }
    Ok(l)
}

impl Layout {
    fn valid(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.clusters
    }

    fn sector(&self, c: u32) -> u32 {
        self.data + (c - 2) * self.spc
    }
}

/// MBR partition types of FAT16 and FAT32.
const MBR_FAT: [u8; 5] = [0x04, 0x06, 0x0B, 0x0C, 0x0E];
/// GPT's Microsoft basic data partition, as stored.
const BASIC_DATA: [u8; 16] = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
/// GPT entries looked at.
const GPT_ENTRIES: u32 = 128;

/// Where the file system is on the disk: (first sector, sectors). `whole`:
/// `s0`, the first sector, is its own; `types`: its MBR partition types.
fn find<S: Sectors>(disk: &mut S, s0: &[u8; SECTOR], whole: bool, types: &[u8]) -> Result<(u32, u32), Error> {
    let count = disk.count();
    if whole {
        return Ok((0, count));
    }
    if s0[510] != 0x55 || s0[511] != 0xAA {
        return Err(Error::NotFat);
    }
    let k = disk.shift();
    let inside = |start: u64, n: u64| start > 0 && n > 0 && (start + n) << k <= count as u64;
    for i in 0..4 {
        let e = &s0[446 + 16 * i..462 + 16 * i];
        let (start, n) = (u32_at(e, 8), u32_at(e, 12));
        if e[4] == 0xEE {
            return gpt(disk);
        }
        if types.contains(&e[4]) && inside(start as u64, n as u64) {
            return Ok((start << k, n << k));
        }
    }
    Err(Error::NotFat)
}

fn gpt<S: Sectors>(disk: &mut S) -> Result<(u32, u32), Error> {
    let k = disk.shift();
    let count = disk.count() as u64 >> k;
    let mut s = [0; SECTOR];
    disk.read(1 << k, &mut s).map_err(|_| Error::Io)?;
    if &s[..8] != b"EFI PART" {
        return Err(Error::NotFat);
    }
    let at = u32_at(&s, 72) as u64 | (u32_at(&s, 76) as u64) << 32;
    let (n, size) = (u32_at(&s, 80), u32_at(&s, 84));
    if !(128..=SECTOR as u32).contains(&size) || !size.is_power_of_two() || at < 2 || at >= count {
        return Err(Error::NotFat);
    }
    let per = SECTOR as u32 / size;
    for i in 0..n.min(GPT_ENTRIES) {
        if i % per == 0 {
            let lba = (at << k) + (i / per) as u64;
            if lba >= count << k {
                break;
            }
            disk.read(lba as u32, &mut s).map_err(|_| Error::Io)?;
        }
        let e = &s[((i % per) * size) as usize..];
        let first = u32_at(e, 32) as u64 | (u32_at(e, 36) as u64) << 32;
        let last = u32_at(e, 40) as u64 | (u32_at(e, 44) as u64) << 32;
        if e[..16] == BASIC_DATA && first > 0 && last >= first && last < count {
            return Ok(((first as u32) << k, ((last - first + 1) as u32) << k));
        }
    }
    Err(Error::NotFat)
}

/// A folder's 32-byte entry, as read.
struct Raw<'a>(&'a [u8]);

impl Raw<'_> {
    fn attr(&self) -> u8 {
        self.0[11]
    }

    fn is_long(&self) -> bool {
        self.attr() & 0x3F == 0x0F
    }

    fn checksum(&self) -> u8 {
        self.0[..11].iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
    }
}

/// A long name, built from its entries (last part first).
struct Long {
    units: [u16; 260],
    /// The part expected next (1-based), 0 when complete; None when there
    /// is no long name being read.
    next: Option<u8>,
    sum: u8,
}

impl Long {
    fn new() -> Long {
        Long { units: [0; 260], next: None, sum: 0 }
    }

    fn add(&mut self, e: &Raw) {
        let (ord, part) = (e.0[0], e.0[0] & 0x1F);
        if ord & 0x40 != 0 {
            if !(1..=20).contains(&part) {
                self.next = None;
                return;
            }
            self.units = [0; 260];
            self.next = Some(part);
            self.sum = e.0[13];
        }
        match self.next {
            Some(n) if n == part && n > 0 && e.0[13] == self.sum => {
                let at = (n as usize - 1) * 13;
                let spans = [(1, 5), (14, 6), (28, 2)];
                let mut k = at;
                for (off, len) in spans {
                    for j in 0..len {
                        self.units[k] = u16_at(e.0, off + 2 * j) as u16;
                        k += 1;
                    }
                }
                self.next = Some(n - 1);
            }
            _ => self.next = None,
        }
    }

    /// The name, in UTF-8 into `out`, if it belongs to the short entry
    /// `e` and fits.
    fn name(&self, e: &Raw, out: &mut [u8; NAME_MAX]) -> Option<usize> {
        if self.next != Some(0) || self.sum != e.checksum() {
            return None;
        }
        let end = self.units.iter().position(|&u| u == 0 || u == 0xFFFF).unwrap_or(self.units.len());
        utf8(&self.units[..end], out)
    }
}

/// A name in UTF-16, in UTF-8 into `out`: its length, if there is one and
/// it fits.
fn utf8(units: &[u16], out: &mut [u8; NAME_MAX]) -> Option<usize> {
    let mut n = 0;
    for c in char::decode_utf16(units.iter().copied()) {
        let c = c.unwrap_or('?');
        let c = if c.is_control() || c == '/' { '?' } else { c };
        let w = c.len_utf8();
        if n + w > NAME_MAX {
            return None;
        }
        c.encode_utf8(&mut out[n..]);
        n += w;
    }
    (n > 0).then_some(n)
}

/// The 8.3 name of `e` ("NAME.EXT"), lowercased where its flags say so.
fn short(e: &Raw, out: &mut [u8; NAME_MAX]) -> usize {
    let mut n = 0;
    let lower = e.0[12];
    let mut put = |b: u8, low: bool| {
        let b = if !(0x20..0x80).contains(&b) || b == b'/' { b'?' } else { b };
        out[n] = if low { b.to_ascii_lowercase() } else { b };
        n += 1;
    };
    let base = &e.0[..8];
    let base_len = base.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    for (i, &b) in base[..base_len].iter().enumerate() {
        put(if i == 0 && b == 0x05 { 0xE5 } else { b }, lower & 0x08 != 0);
    }
    let ext = &e.0[8..11];
    let ext_len = ext.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    if ext_len > 0 {
        put(b'.', false);
        for &b in &ext[..ext_len] {
            put(b, lower & 0x10 != 0);
        }
    }
    n
}

/// Where an entry of a folder is: its sector and its offset in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    lba: u32,
    off: u16,
}

/// Entries one thing may take: 20 for its long name, and its own.
const SLOTS_MAX: usize = 21;

/// A FAT volume on `S`.
pub struct Fat<S> {
    disk: S,
    l: Layout,
    /// The FAT sector last read.
    cached: Option<u32>,
    cache: [u8; SECTOR],
    /// The last path found, and what it is: a file read a piece at a time
    /// is not looked for again each time.
    last: [u8; PATH_MAX],
    last_len: Option<usize>,
    last_entry: Entry,
    /// Where the last read ended: (first cluster, cluster index, cluster),
    /// so that the next one goes on from there, not from the start.
    cursor: Option<(u32, u32, u32)>,
    /// Where to look for a free cluster first.
    hint: u32,
    /// The date and time new and changed entries get.
    stamp: (u16, u16),
    /// FSInfo's counts were said to be unknown: changes make them wrong.
    told: bool,
    /// The last file added to: (first cluster, size, last cluster).
    tail: Option<(u32, u32, u32)>,
    /// Links followed, for the tests.
    #[cfg(test)]
    links: u32,
}

impl<S: Sectors> Fat<S> {
    /// Finds the file system on `disk`.
    pub fn mount(mut disk: S) -> Result<Fat<S>, (S, Error)> {
        let mut s0 = [0; SECTOR];
        if disk.read(0, &mut s0).is_err() {
            return Err((disk, Error::Io));
        }
        let count = disk.count();
        let found = find(&mut disk, &s0, layout(&s0, 0, count).is_ok(), &MBR_FAT).and_then(|(start, n)| {
            let mut s = [0; SECTOR];
            disk.read(start, &mut s).map_err(|_| Error::Io)?;
            layout(&s, start, n)
        });
        match found {
            Ok(l) => Ok(Fat {
                disk,
                l,
                cached: None,
                cache: [0; SECTOR],
                last: [0; PATH_MAX],
                last_len: None,
                last_entry: Entry { folder: true, size: 0, cluster: 0 },
                cursor: None,
                hint: 2,
                stamp: write::date_time(2026, 1, 1, 0, 0, 0),
                told: false,
                tail: None,
                #[cfg(test)]
                links: 0,
            }),
            Err(e) => Err((disk, e)),
        }
    }

    pub fn kind(&self) -> Kind {
        self.l.kind
    }

    pub fn disk(&self) -> &S {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut S {
        &mut self.disk
    }

    /// The cluster after `c` in its chain; None at its end.
    fn next(&mut self, c: u32) -> Result<Option<u32>, Error> {
        #[cfg(test)]
        {
            self.links += 1;
        }
        if !self.l.valid(c) {
            return Err(Error::Broken);
        }
        let per = if self.l.kind == Kind::Fat16 { 2 } else { 4 };
        let at = c as u64 * per;
        let lba = self.l.fat + (at / SECTOR as u64) as u32;
        if self.cached != Some(lba) {
            self.cached = None;
            self.disk.read(lba, &mut self.cache).map_err(|_| Error::Io)?;
            self.cached = Some(lba);
        }
        let o = (at % SECTOR as u64) as usize;
        let (v, end) = match self.l.kind {
            Kind::Fat16 => (u16_at(&self.cache, o), 0xFFF8),
            Kind::Fat32 => (u32_at(&self.cache, o) & 0x0FFF_FFFF, 0x0FFF_FFF8),
        };
        if v >= end {
            return Ok(None);
        }
        // Past the volume, free, or onto itself. (A longer loop ends with
        // the file's size, or with the volume's clusters for a folder.)
        if !self.l.valid(v) || v == c {
            return Err(Error::Broken);
        }
        Ok(Some(v))
    }

    fn root(&self) -> Entry {
        Entry { folder: true, size: 0, cluster: 0 }
    }

    /// Calls `f(sector)` for each sector of folder `dir` until it says to
    /// stop.
    fn sectors(&mut self, dir: Entry, f: &mut dyn FnMut(&mut S, u32) -> Result<bool, Error>) -> Result<(), Error> {
        if dir.cluster == 0 && self.l.kind == Kind::Fat16 {
            for lba in self.l.root..self.l.root + self.l.root_sectors {
                if !f(&mut self.disk, lba)? {
                    break;
                }
            }
            return Ok(());
        }
        let mut c = if dir.cluster == 0 { self.l.root_cluster } else { dir.cluster };
        // A chain longer than a folder may be loops, or is not a folder.
        let most = (FOLDER_MAX / (self.l.spc * SECTOR as u32)).max(1).min(self.l.clusters);
        for _ in 0..most {
            if !self.l.valid(c) {
                return Err(Error::Broken);
            }
            let first = self.l.sector(c);
            for lba in first..first + self.l.spc {
                if !f(&mut self.disk, lba)? {
                    return Ok(());
                }
            }
            match self.next(c)? {
                Some(n) => c = n,
                None => return Ok(()),
            }
        }
        Err(Error::Broken)
    }

    /// Calls `f(name, entry)` for each thing in folder `dir` until it
    /// says to stop.
    fn each(&mut self, dir: Entry, f: &mut dyn FnMut(&str, Entry) -> bool) -> Result<(), Error> {
        self.walk(dir, &mut |name, e, _| f(name, e))
    }

    /// As `each`, with where its entries are: its long name's, then its
    /// own (last).
    fn walk(&mut self, dir: Entry, f: &mut dyn FnMut(&str, Entry, &[Slot]) -> bool) -> Result<(), Error> {
        let kind = self.l.kind;
        let mut long = Long::new();
        let mut name = [0u8; NAME_MAX];
        let mut s = [0u8; SECTOR];
        let mut at = [Slot { lba: 0, off: 0 }; SLOTS_MAX];
        let mut n = 0;
        self.sectors(dir, &mut |disk, lba| {
            disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            for (i, raw) in s.chunks_exact(32).enumerate() {
                let e = Raw(raw);
                let here = Slot { lba, off: (i * 32) as u16 };
                match raw[0] {
                    0 => return Ok(false),
                    0xE5 => {
                        long.next = None;
                        n = 0;
                        continue;
                    }
                    _ => {}
                }
                if e.is_long() {
                    if raw[0] & 0x40 != 0 {
                        n = 0;
                    }
                    long.add(&e);
                    if long.next.is_some() && n < SLOTS_MAX - 1 {
                        at[n] = here;
                        n += 1;
                    } else {
                        n = 0;
                    }
                    continue;
                }
                let lfn = long.name(&e, &mut name);
                long.next = None;
                let k = if lfn.is_some() { n } else { 0 };
                n = 0;
                at[k] = here;
                // Volume labels, and the folder's own "." and "..".
                if e.attr() & 0x08 != 0 || raw[0] == b'.' {
                    continue;
                }
                let n = lfn.unwrap_or_else(|| short(&e, &mut name));
                let Ok(text) = core::str::from_utf8(&name[..n]) else { continue };
                // No name, or one a path cannot hold.
                if matches!(text, "" | "." | "..") {
                    continue;
                }
                let hi = if kind == Kind::Fat32 { u16_at(raw, 20) << 16 } else { 0 };
                let folder = e.attr() & 0x10 != 0;
                let entry = Entry { folder, size: if folder { 0 } else { u32_at(raw, 28) }, cluster: hi | u16_at(raw, 26) };
                if !f(text, entry, &at[..=k]) {
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }

    /// What `path` (from the volume's root, `/` between names; "" for the
    /// root) is.
    pub fn find(&mut self, path: &str) -> Result<Entry, Error> {
        if self.last_len.is_some_and(|n| self.last[..n] == *path.as_bytes()) {
            return Ok(self.last_entry);
        }
        let e = self.look(path)?;
        if path.len() <= PATH_MAX {
            self.last[..path.len()].copy_from_slice(path.as_bytes());
            self.last_len = Some(path.len());
            self.last_entry = e;
        }
        Ok(e)
    }

    fn look(&mut self, path: &str) -> Result<Entry, Error> {
        let mut at = self.root();
        // The folders on the way: one may not hold another of them (a
        // loop, through which a change could reach outside the folder
        // named).
        let mut above = [0u32; PATH_MAX / 2 + 1];
        let mut depth = 0;
        let root = if self.l.kind == Kind::Fat32 { self.l.root_cluster } else { 0 };
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if !at.folder {
                return Err(Error::NotAFolder);
            }
            let mut found = None;
            self.each(at, &mut |name, e| {
                if name.eq_ignore_ascii_case(part) {
                    found = Some(e);
                    return false;
                }
                true
            })?;
            at = found.ok_or(Error::NotFound)?;
            // A folder at cluster 0 is the root: only ".." may say so.
            if at.folder && (at.cluster == 0 || at.cluster == root || above[..depth].contains(&at.cluster)) {
                return Err(Error::Broken);
            }
            if at.folder && depth < above.len() {
                above[depth] = at.cluster;
                depth += 1;
            }
        }
        Ok(at)
    }

    /// Calls `f(name, is_folder)` for each thing in folder `path`.
    pub fn list(&mut self, path: &str, f: &mut dyn FnMut(&str, bool)) -> Result<(), Error> {
        let dir = self.find(path)?;
        if !dir.folder {
            return Err(Error::NotAFolder);
        }
        self.each(dir, &mut |name, e| {
            f(name, e.folder);
            true
        })
    }

    /// Reads file `path` from `offset` into `buf`: the bytes read (0 at
    /// its end).
    pub fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, Error> {
        let e = self.find(path)?;
        if e.folder {
            return Err(Error::IsAFolder);
        }
        let bytes = self.l.spc * SECTOR as u32;
        // Larger than the volume: its chain can only loop, and reading it
        // to its end would keep arcane for hours.
        if e.size as u64 > self.l.clusters as u64 * bytes as u64 {
            return Err(Error::Broken);
        }
        if offset >= e.size || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min((e.size - offset) as usize);
        let index = offset / bytes;
        // From where the last read of this file ended, if not past it.
        let (mut c, mut at) = match self.cursor {
            Some((first, i, c)) if first == e.cluster && i <= index => (c, i),
            _ => (e.cluster, 0),
        };
        while at < index {
            c = self.next(c)?.ok_or(Error::Broken)?;
            at += 1;
        }
        let mut pos = offset;
        let mut done = 0;
        let mut s = [0u8; SECTOR];
        while done < want {
            if !self.l.valid(c) {
                return Err(Error::Broken);
            }
            let in_cluster = pos % bytes;
            let lba = self.l.sector(c) + in_cluster / SECTOR as u32;
            let o = (pos % SECTOR as u32) as usize;
            let left = want - done;
            let n = if o == 0 && left >= SECTOR {
                // Whole sectors go to `buf` at once, with those of the
                // clusters after this one while they follow it on the disk.
                let mut run = (bytes - in_cluster) as usize;
                while run + SECTOR <= left && self.next(c)? == Some(c + 1) {
                    c += 1;
                    at += 1;
                    run += bytes as usize;
                }
                let n = run.min(left) / SECTOR * SECTOR;
                self.disk.read(lba, &mut buf[done..done + n]).map_err(|_| Error::Io)?;
                n
            } else {
                self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
                let n = (SECTOR - o).min(left);
                buf[done..done + n].copy_from_slice(&s[o..o + n]);
                n
            };
            done += n;
            pos += n as u32;
            if done < want && pos.is_multiple_of(bytes) {
                c = self.next(c)?.ok_or(Error::Broken)?;
                at += 1;
            }
        }
        self.cursor = Some((e.cluster, at, c));
        Ok(done)
    }
}
