//! jfs — the jiro file system, version 2 (version 1 disks still mount).
//!
//! 512-byte sectors. Sector 0 is a text superblock; the file table follows
//! it (the superblock says how many sectors it has), then file data: each
//! file takes whole sectors, one after another. `/` is implicit; `/jiro`
//! always exists.
//!
//! The table is text, one line per entry, readable in jyu. In version 2 no
//! line crosses a sector: each table sector holds whole lines, then zero
//! bytes. A change to one entry rewrites the sector of its line (two
//! sectors when the line no longer fits and moves). A version 1 table is
//! one stream of lines in sectors 1-80, rewritten whole on each change;
//! version 1 disks keep the limits of version 1.
//!
//! A write never overwrites live data: new content goes to a free extent,
//! the disk is flushed, and then the table is written. There is no journal.
//! A power cut in the middle of a save leaves, at worst, a line in both its
//! old sector and its new one (the sectors that gain lines are written and
//! flushed before those that lose them), or a folder under its old name for
//! some of its things and its new name for others: `mount` puts right what
//! that leaves (`repair`). Adding to a file in place, and `put`, are only
//! on the disk for sure after the next save or `sync`.
//!
//! Two files may share their sectors (mkjfs stores a file and its copies,
//! such as a library and its other names, once): they then have the same
//! start and the same size. Sectors are free when no entry names them, so
//! deleting one of the two keeps the sectors of the other, and a file that
//! shares its sectors gets sectors of its own before it is changed in place.
//!
//! In memory, entries are kept sorted by path, with `/` before any other
//! byte: a lookup is a binary search, and a folder's things come right
//! after it, in name order.
#![no_std]

#[cfg(any(test, feature = "std"))]
extern crate std;

#[cfg(any(test, feature = "std"))]
pub mod mem;
mod table;

use core::cmp::Ordering;

pub const SECTOR: usize = 512;
pub const TABLE_START: u32 = 1;
/// Most sectors a table may have (4 MiB).
pub const MAX_TABLE_SECTORS: u32 = 8192;
pub const MAX_ENTRIES: usize = 8192;
pub const MAX_PATH: usize = 255;
pub const MAX_NAME: usize = 255;
pub const DEFAULT_SECTORS: u32 = 32768;
pub const ROOT: &str = "/jiro";

/// Version 1: a table of 80 sectors, at most 256 entries, paths of 128
/// bytes and names of 40, with no space.
pub const V1_TABLE_SECTORS: u32 = 80;
pub const V1_MAX_ENTRIES: usize = 256;
pub const V1_MAX_PATH: usize = 128;
pub const V1_MAX_NAME: usize = 40;

/// Dirty table sectors written in the order they changed; past this many,
/// they are written in sector order.
const DIRTY_LIST: usize = 8;
const NO_SLOT: u16 = u16::MAX;
/// Entries a table may hold past `MAX_ENTRIES`: the second lines a power
/// cut left (of a file, or of what was in a renamed folder), at mount.
const MAX_LINES: usize = MAX_ENTRIES + 1024;
/// Sectors a file must have to move to the middle of the free room when it
/// cannot grow where it is (1 MiB).
const BIG: u32 = 2048;
/// Sectors copied or read at once.
const RUN: usize = 8;

/// A bit for each table sector.
type Slots = [u64; MAX_TABLE_SECTORS as usize / 64];

fn has(slots: &Slots, s: u16) -> bool {
    slots[s as usize / 64] & (1 << (s % 64)) != 0
}

fn set(slots: &mut Slots, s: u16) {
    slots[s as usize / 64] |= 1 << (s % 64);
}

pub trait Disk {
    fn sectors(&self) -> u32;
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error>;
    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error>;
    /// Reads the sectors from `lba` that fill `buf` (a multiple of 512 bytes).
    fn read_many(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        for (k, s) in buf.as_chunks_mut().0.iter_mut().enumerate() {
            self.read(lba + k as u32, s)?;
        }
        Ok(())
    }
    /// Writes `buf` (a multiple of 512 bytes) to the sectors from `lba`.
    fn write_many(&mut self, lba: u32, buf: &[u8]) -> Result<(), Error> {
        for (k, s) in buf.as_chunks().0.iter().enumerate() {
            self.write(lba + k as u32, s)?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Io,
    NotJfs,
    BadTable,
    NotFound,
    NotAFolder,
    IsAFolder,
    Exists,
    BadName,
    TooLong,
    DiskFull,
    TableFull,
    NotEmpty,
    IntoItself,
    Protected,
}

/// `File` is 0: a table of zero bytes is an empty table (`Table::init`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    File = 0,
    Folder = 1,
    /// A symbolic link (version 2): its content is the path it names, as
    /// the Linux programs that made it wrote it. jiro's own tools see a
    /// small file; kiro's Linux layer follows it.
    Link = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub kind: Kind,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub sectors: u32,
    pub used: u32,
    pub files: u32,
    pub folders: u32,
}

/// What `Volume::scan` found: every sector of every file read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scan {
    pub files: u32,
    pub folders: u32,
    /// Sectors read (the table and the files' data).
    pub sectors: u32,
    /// Files with a sector that cannot be read.
    pub unreadable: u32,
}

#[derive(Clone, Copy)]
pub struct Entry {
    kind: Kind,
    len: u8,
    /// The table sector of its line (version 2), from the table's start.
    slot: u16,
    start: u32,
    size: u32,
    path: [u8; MAX_PATH],
}

impl Entry {
    const EMPTY: Entry = Entry { kind: Kind::File, len: 0, slot: NO_SLOT, start: 0, size: 0, path: [0; MAX_PATH] };

    fn new(kind: Kind, start: u32, size: u32, path: &str) -> Option<Entry> {
        if path.len() > MAX_PATH {
            return None;
        }
        let mut e = Entry { kind, len: path.len() as u8, slot: NO_SLOT, start, size, path: [0; MAX_PATH] };
        e.path[..path.len()].copy_from_slice(path.as_bytes());
        Some(e)
    }

    fn path(&self) -> &str {
        core::str::from_utf8(self.bytes()).unwrap_or("")
    }

    fn bytes(&self) -> &[u8] {
        &self.path[..self.len as usize]
    }

    fn set_path(&mut self, p: &[u8]) {
        self.path[..p.len()].copy_from_slice(p);
        self.len = p.len() as u8;
    }

    fn sectors(&self) -> u32 {
        match self.kind {
            Kind::File | Kind::Link => sectors_for(self.size),
            Kind::Folder => 0,
        }
    }

    fn line(&self) -> usize {
        table::line_len(self, self.len as usize)
    }
}

fn sectors_for(bytes: u32) -> u32 {
    bytes.div_ceil(SECTOR as u32)
}

/// The order of paths: byte by byte, `/` before any other byte, so that
/// what a folder holds comes right after it.
fn cmp_path(a: &[u8], b: &[u8]) -> Ordering {
    let key = |b: u8| if b == b'/' { 0 } else { b };
    for (&x, &y) in a.iter().zip(b) {
        match key(x).cmp(&key(y)) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    a.len().cmp(&b.len())
}

/// True if `p` is inside the folder `f` (at any depth).
fn under(p: &[u8], f: &[u8]) -> bool {
    if f == b"/" {
        return p.len() > 1 && p[0] == b'/';
    }
    p.len() > f.len() && p.starts_with(f) && p[f.len()] == b'/'
}

/// The parent of a normalized absolute path (`/jiro/home` -> `/jiro`, `/jiro` -> `/`).
pub fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

/// The last name of a path.
pub fn name(path: &str) -> &str {
    path.rfind('/').map_or(path, |i| &path[i + 1..])
}

/// Names: 1-255 bytes of printable characters (space included), no `/`,
/// not `.` or `..`.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_NAME
        && n != "."
        && n != ".."
        && n.chars().all(|c| !c.is_control() && c != '/')
}

/// Names of version 1: 1-40 bytes of ASCII, and no space.
fn valid_name_v1(n: &str) -> bool {
    n.len() <= V1_MAX_NAME && valid_name(n) && n.is_ascii() && !n.contains(' ')
}

/// The table sectors `Volume::format` gives a disk of `sectors`: 1/128 of
/// it, at least 80 and at most 4096 (about 6 lines fit in a sector).
pub fn default_table(sectors: u32) -> u32 {
    (sectors / 128).clamp(V1_TABLE_SECTORS, MAX_TABLE_SECTORS / 2)
}

/// The entries of a volume. Big (about 2.5 MiB): kiro keeps it in memory
/// it allocates, never on a stack.
pub struct Table {
    entries: [Entry; MAX_LINES],
    count: usize,
    /// Every entry, sorted by path (`cmp_path`).
    by_path: [u16; MAX_LINES],
    /// The files that own sectors, sorted by start.
    by_start: [u16; MAX_LINES],
    extents: usize,
    /// Bytes of lines in each table sector (version 2).
    used: [u16; MAX_TABLE_SECTORS as usize],
    /// Table sectors to write: a bit each, and the first few in order.
    dirty: Slots,
    dirty_list: [u16; DIRTY_LIST],
    dirty_count: usize,
    /// Of these, the ones a line came to from another sector: written
    /// first. `moved` if there is one.
    gains: Slots,
    moved: bool,
    /// Room for one entry number per entry, while a change is worked out.
    scratch: [u16; MAX_LINES],
}

impl Table {
    pub const fn new() -> Table {
        Table {
            entries: [Entry::EMPTY; MAX_LINES],
            count: 0,
            by_path: [0; MAX_LINES],
            by_start: [0; MAX_LINES],
            extents: 0,
            used: [0; MAX_TABLE_SECTORS as usize],
            dirty: [0; MAX_TABLE_SECTORS as usize / 64],
            dirty_list: [0; DIRTY_LIST],
            dirty_count: 0,
            gains: [0; MAX_TABLE_SECTORS as usize / 64],
            moved: false,
            scratch: [0; MAX_LINES],
        }
    }

    /// Makes an empty table at `t` without one on the stack (kiro keeps
    /// tables in memory it allocates).
    ///
    /// # Safety
    /// `t` is valid for writes and aligned for a `Table`.
    pub unsafe fn init(t: *mut Table) {
        // SAFETY: the caller's promise. Zero bytes are a valid empty table:
        // every field is a number, and `Kind::File` is 0.
        unsafe { core::ptr::write_bytes(t, 0, 1) };
    }

    /// An empty table on the heap.
    #[cfg(any(test, feature = "std"))]
    pub fn boxed() -> std::boxed::Box<Table> {
        let layout = core::alloc::Layout::new::<Table>();
        // SAFETY: the layout is not empty; zero bytes are an empty table
        // (`init`); the box frees it with the same layout.
        unsafe {
            let p = std::alloc::alloc_zeroed(layout) as *mut Table;
            if p.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            std::boxed::Box::from_raw(p)
        }
    }

    fn clear(&mut self) {
        self.count = 0;
        self.extents = 0;
        self.used.fill(0);
        self.clean();
    }

    /// Nothing to write.
    fn clean(&mut self) {
        self.dirty.fill(0);
        self.dirty_count = 0;
        self.gains.fill(0);
        self.moved = false;
    }

    fn all(&self) -> &[Entry] {
        &self.entries[..self.count]
    }

    /// The entry at `pos` in path order.
    fn at(&self, pos: usize) -> &Entry {
        &self.entries[self.by_path[pos] as usize]
    }

    /// Where `path` is in path order, or where it would go.
    fn rank(&self, path: &[u8]) -> Result<usize, usize> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match cmp_path(self.at(mid).bytes(), path) {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => return Ok(mid),
            }
        }
        Err(lo)
    }

    fn find(&self, path: &str) -> Option<usize> {
        self.rank(path.as_bytes()).ok().map(|pos| self.by_path[pos] as usize)
    }

    /// The first position after `pos` (a folder, or `from` for `/`) that is
    /// not inside the folder `f`.
    fn subtree_end(&self, from: usize, f: &[u8]) -> usize {
        let (mut lo, mut hi) = (from, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if under(self.at(mid).bytes(), f) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Calls `f(entry)` for each entry right inside `folder`, in name order.
    fn children<'a>(&'a self, folder: &str, mut f: impl FnMut(&'a Entry)) {
        let fb = folder.as_bytes();
        let mut pos = match self.rank(fb) {
            Ok(p) => p + 1,
            Err(p) => p,
        };
        while pos < self.count && under(self.at(pos).bytes(), fb) {
            let e = self.at(pos);
            let rest = &e.bytes()[if fb == b"/" { 1 } else { fb.len() + 1 }..];
            if rest.contains(&b'/') {
                // Only under a missing folder (not in a checked table).
                pos += 1;
                continue;
            }
            f(e);
            pos = if e.kind == Kind::Folder { self.subtree_end(pos + 1, e.bytes()) } else { pos + 1 };
        }
    }

    /// Where entry `i` is among the extents.
    fn extent_pos(&self, i: usize) -> Option<usize> {
        let start = self.entries[i].start;
        let (mut lo, mut hi) = (0, self.extents);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.entries[self.by_start[mid] as usize].start < start {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        (lo..self.extents)
            .take_while(|&k| self.entries[self.by_start[k] as usize].start == start)
            .find(|&k| self.by_start[k] as usize == i)
    }

    /// True if another entry owns the sectors of entry `i`.
    fn shared(&self, i: usize) -> bool {
        let e = &self.entries[i];
        e.sectors() > 0
            && self.extent_pos(i).is_some_and(|k| {
                let same = |j: usize| self.entries[self.by_start[j] as usize].start == e.start;
                (k > 0 && same(k - 1)) || (k + 1 < self.extents && same(k + 1))
            })
    }

    fn link_extent(&mut self, i: usize) {
        if self.entries[i].sectors() == 0 {
            return;
        }
        let start = self.entries[i].start;
        let at = self.by_start[..self.extents]
            .partition_point(|&j| self.entries[j as usize].start <= start);
        self.by_start.copy_within(at..self.extents, at + 1);
        self.by_start[at] = i as u16;
        self.extents += 1;
    }

    fn unlink_extent(&mut self, i: usize) {
        if let Some(k) = self.extent_pos(i) {
            self.by_start.copy_within(k + 1..self.extents, k);
            self.extents -= 1;
        }
    }

    fn mark(&mut self, slot: u16) {
        if !has(&self.dirty, slot) {
            set(&mut self.dirty, slot);
            if self.dirty_count < DIRTY_LIST {
                self.dirty_list[self.dirty_count] = slot;
            }
            self.dirty_count += 1;
        }
    }

    /// The line in sector `from` (or in none) goes to sector `to`.
    fn mark_move(&mut self, from: u16, to: u16) {
        if from != NO_SLOT {
            self.mark(from);
        }
        self.mark(to);
        if from != NO_SLOT && from != to {
            set(&mut self.gains, to);
            self.moved = true;
        }
    }

    /// Takes entry `i`'s line out of its sector.
    fn unplace(&mut self, i: usize) {
        let e = self.entries[i];
        if e.slot != NO_SLOT {
            self.used[e.slot as usize] -= e.line() as u16;
            self.mark(e.slot);
        }
    }

    /// Puts entry `i`'s line in its sector if it fits, else in the first
    /// sector with room, of the `table` sectors.
    fn place(&mut self, i: usize, table: u32) -> Result<(), Error> {
        let e = self.entries[i];
        let n = e.line();
        let slot = match e.slot {
            s if s != NO_SLOT && self.used[s as usize] as usize + n <= SECTOR => s,
            // Both its lines must fit at mount, if power is lost.
            _ if self.count == MAX_LINES => return Err(Error::TableFull),
            _ => self.room(n, table, &[0; MAX_TABLE_SECTORS as usize / 64]).ok_or(Error::TableFull)?,
        };
        self.entries[i].slot = slot;
        self.used[slot as usize] += n as u16;
        self.mark_move(e.slot, slot);
        Ok(())
    }

    /// The first table sector with `n` bytes left, none of `but`.
    fn room(&self, n: usize, table: u32, but: &Slots) -> Option<u16> {
        let fits = |(s, &u): (usize, &u16)| u as usize + n <= SECTOR && !has(but, s as u16);
        self.used[..table as usize].iter().enumerate().position(fits).map(|s| s as u16)
    }

    /// Entry `count`, already in place, is a new one, at `pos` in path order.
    fn enter(&mut self, pos: usize) {
        let i = self.count;
        self.count += 1;
        self.by_path.copy_within(pos..i, pos + 1);
        self.by_path[pos] = i as u16;
        self.link_extent(i);
    }
}

impl Default for Table {
    fn default() -> Self {
        Table::new()
    }
}

pub struct Volume<'t, D: Disk> {
    disk: D,
    t: &'t mut Table,
    sectors: u32,
    version: u8,
    /// Sectors of the table.
    table: u32,
    /// Data was written that the next table lines name: it must be on the
    /// disk before them.
    data_dirty: bool,
    /// Something is not on the disk for sure until `sync`.
    unsynced: bool,
    /// The disk refused a save: its table may still name sectors that are
    /// free here.
    failed: bool,
}

impl<'t, D: Disk> Volume<'t, D> {
    /// Makes an empty jfs on `disk` (only `/jiro`), with a table of
    /// `default_table` sectors.
    pub fn format(disk: D, t: &'t mut Table) -> Result<Self, Error> {
        let table = default_table(disk.sectors());
        Self::format_with(disk, t, table)
    }

    /// Makes an empty jfs on `disk` with a table of `table` sectors.
    pub fn format_with(mut disk: D, t: &'t mut Table, table: u32) -> Result<Self, Error> {
        let sectors = disk.sectors();
        if table == 0 || table > MAX_TABLE_SECTORS {
            return Err(Error::TableFull);
        }
        if sectors <= TABLE_START + table {
            return Err(Error::DiskFull);
        }
        let mut sb = [0u8; SECTOR];
        let mut n = 0;
        let mut put = |part: &[u8]| {
            sb[n..n + part.len()].copy_from_slice(part);
            n += part.len();
        };
        put(b"jfs 2\nsectors ");
        put(table::decimal(sectors, &mut [0; 10]));
        put(b"\ntable 1 ");
        put(table::decimal(table, &mut [0; 10]));
        put(b"\n");
        let zero = [0u8; SECTOR];
        for lba in TABLE_START..TABLE_START + table {
            disk.write(lba, &zero)?;
        }
        disk.write(0, &sb)?;
        t.clear();
        let mut v = Volume { disk, t, sectors, version: 2, table, data_dirty: false, unsynced: false, failed: false };
        v.add(Entry::new(Kind::Folder, 0, 0, ROOT).unwrap())?;
        v.save()?;
        Ok(v)
    }

    /// Reads the superblock and the table of `disk`.
    pub fn mount(mut disk: D, t: &'t mut Table) -> Result<Self, Error> {
        let mut buf = [0u8; SECTOR];
        disk.read(0, &mut buf)?;
        let (version, sectors, table) = parse_super(&buf).ok_or(Error::NotJfs)?;
        if sectors > disk.sectors() || sectors <= TABLE_START + table {
            return Err(Error::NotJfs);
        }
        t.clear();
        let mut v = Volume { disk, t, sectors, version, table, data_dirty: false, unsynced: false, failed: false };
        match version {
            1 => v.load_v1()?,
            _ => v.load_v2()?,
        }
        v.index();
        if version == 2 {
            v.repair()?;
        }
        v.check()?;
        if v.t.dirty_count > 0 {
            // If the disk refuses it, the next save writes it.
            let _ = v.save();
        }
        Ok(v)
    }

    /// One stream of lines, ended by a zero byte.
    fn load_v1(&mut self) -> Result<(), Error> {
        let mut buf = [0u8; SECTOR];
        let mut line = [0u8; table::MAX_LINE];
        let mut len = 0;
        for lba in TABLE_START..TABLE_START + self.table {
            self.disk.read(lba, &mut buf)?;
            for &b in buf.iter() {
                match b {
                    0 if len == 0 => return Ok(()),
                    0 => return Err(Error::BadTable),
                    b'\n' => {
                        self.push(table::parse_line(&line[..len])?, NO_SLOT)?;
                        len = 0;
                    }
                    _ if len == line.len() => return Err(Error::BadTable),
                    _ => {
                        line[len] = b;
                        len += 1;
                    }
                }
            }
        }
        Err(Error::BadTable)
    }

    /// Whole lines in each sector, then zero bytes.
    // shortcut: a table sector that cannot be read refuses the whole disk
    // (its files' sectors would look free), until there is a read-only mount.
    fn load_v2(&mut self) -> Result<(), Error> {
        let mut run = [0u8; RUN * SECTOR];
        for s in 0..self.table {
            let k = s as usize % RUN;
            if k == 0 {
                let n = RUN.min((self.table - s) as usize);
                self.disk.read_many(TABLE_START + s, &mut run[..n * SECTOR])?;
            }
            let buf = &run[k * SECTOR..(k + 1) * SECTOR];
            let end = buf.iter().position(|&b| b == 0).unwrap_or(SECTOR);
            if buf[end..].iter().any(|&b| b != 0) || (end > 0 && buf[end - 1] != b'\n') {
                return Err(Error::BadTable);
            }
            if end == 0 {
                continue;
            }
            for line in buf[..end - 1].split(|&b| b == b'\n') {
                let e = table::parse_line(line)?;
                // Counted as written again (numbers without leading
                // zeros): never more than the sector holds.
                self.t.used[s as usize] += e.line() as u16;
                self.push(e, s as u16)?;
            }
        }
        Ok(())
    }

    fn push(&mut self, mut e: Entry, slot: u16) -> Result<(), Error> {
        if self.t.count == if self.version == 1 { MAX_ENTRIES } else { MAX_LINES } {
            return Err(Error::BadTable);
        }
        e.slot = slot;
        self.t.entries[self.t.count] = e;
        self.t.count += 1;
        Ok(())
    }

    /// Sorts the loaded entries by path and the extents by start.
    fn index(&mut self) {
        let t = &mut *self.t;
        let n = t.count;
        for i in 0..n {
            t.by_path[i] = i as u16;
        }
        let entries = &t.entries;
        t.by_path[..n].sort_unstable_by(|&a, &b| cmp_path(entries[a as usize].bytes(), entries[b as usize].bytes()));
        let mut m = 0;
        for (i, e) in entries[..n].iter().enumerate() {
            if e.sectors() > 0 {
                t.by_start[m] = i as u16;
                m += 1;
            }
        }
        t.by_start[..m].sort_unstable_by_key(|&i| entries[i as usize].start);
        t.extents = m;
    }

    /// Puts right what a power cut in the middle of a save leaves in a
    /// version 2 table; `check` refuses any other damage. Of two lines with
    /// the same path (one moved to another sector) the larger file stays:
    /// both were whole. A folder with no line (its rename was cut) is made
    /// again.
    fn repair(&mut self) -> Result<(), Error> {
        let folder = |e: &Entry| e.kind == Kind::Folder;
        let mut pos = 1;
        while pos < self.t.count {
            let (a, b) = (self.t.at(pos - 1), self.t.at(pos));
            if a.bytes() != b.bytes() || folder(a) != folder(b) {
                pos += 1;
                continue;
            }
            let drop = if b.size > a.size { pos - 1 } else { pos };
            self.remove(self.t.by_path[drop] as usize, drop);
        }
        let mut pos = 0;
        while pos < self.t.count {
            let e = *self.t.at(pos);
            let p = parent(e.path());
            if !self.well_formed(e.path()) || e.path() == ROOT || p == ROOT || self.t.find(p).is_some() {
                pos += 1;
                continue;
            }
            let i = self.t.count;
            if i == MAX_LINES {
                return Err(Error::BadTable);
            }
            self.t.entries[i] = Entry::new(Kind::Folder, 0, 0, p).ok_or(Error::BadTable)?;
            // With no room for its line it is made again at each mount.
            let _ = self.t.place(i, self.table);
            // Right before what it holds; its own parent is looked at next.
            self.t.enter(pos);
        }
        Ok(())
    }

    /// `/jiro`, or a path of valid names under it.
    fn well_formed(&self, p: &str) -> bool {
        let v1 = self.version == 1;
        p.len() <= self.max_path()
            && p.starts_with(ROOT)
            && (p == ROOT || p.as_bytes()[ROOT.len()] == b'/')
            && p[1..].split('/').all(|n| if v1 { valid_name_v1(n) } else { valid_name(n) })
    }

    /// Every path is valid and unique, has a folder as parent, and every
    /// file lies in the data area, in sectors no other file has (but a file
    /// of the same start and size, in version 2).
    fn check(&self) -> Result<(), Error> {
        let t = &*self.t;
        match t.find(ROOT) {
            Some(i) if t.entries[i].kind == Kind::Folder => {}
            _ => return Err(Error::BadTable),
        }
        for pos in 0..t.count {
            let e = t.at(pos);
            let p = e.path();
            if !self.well_formed(p) || (pos > 0 && t.at(pos - 1).bytes() == e.bytes()) {
                return Err(Error::BadTable);
            }
            if p != ROOT && !matches!(t.find(parent(p)).map(|j| t.entries[j].kind), Some(Kind::Folder)) {
                return Err(Error::BadTable);
            }
            // An empty file or a folder owns no sectors and says start 0; a
            // file's sectors lie in the data area.
            let secs = e.sectors();
            if secs == 0 && e.start != 0 {
                return Err(Error::BadTable);
            }
            if secs > 0 && (e.start < self.data_start() || e.start as u64 + secs as u64 > self.sectors as u64) {
                return Err(Error::BadTable);
            }
        }
        for k in 1..t.extents {
            let a = &t.entries[t.by_start[k - 1] as usize];
            let b = &t.entries[t.by_start[k] as usize];
            let shares = self.version == 2 && a.start == b.start && a.size == b.size;
            if !shares && b.start < a.start + a.sectors() {
                return Err(Error::BadTable);
            }
        }
        Ok(())
    }

    pub fn disk(&mut self) -> &mut D {
        &mut self.disk
    }

    /// Puts what was added to files and written inside them on the disk for
    /// sure (every other change does it at once).
    pub fn sync(&mut self) -> Result<(), Error> {
        if self.unsynced {
            self.save()?;
        }
        Ok(())
    }

    /// True if `sync` has something to do.
    pub fn unsynced(&self) -> bool {
        self.unsynced
    }

    /// 1 or 2.
    pub fn version(&self) -> u8 {
        self.version
    }

    /// The first sector after the table.
    pub fn data_start(&self) -> u32 {
        TABLE_START + self.table
    }

    pub fn info(&self, path: &str) -> Result<Info, Error> {
        if path == "/" {
            return Ok(Info { kind: Kind::Folder, size: 0 });
        }
        let i = self.lookup(path)?;
        let e = &self.t.entries[i];
        Ok(Info { kind: e.kind, size: e.size })
    }

    /// Calls `f(name, kind)` for each entry of `folder`, in name order.
    pub fn list(&self, folder: &str, mut f: impl FnMut(&str, Kind)) -> Result<(), Error> {
        if self.info(folder)?.kind != Kind::Folder {
            return Err(Error::NotAFolder);
        }
        self.t.children(folder, |e| f(name(e.path()), e.kind));
        Ok(())
    }

    /// Names in `folder` as `&str`s borrowed from the volume, for completion.
    pub fn names<'a>(&'a self, folder: &str, out: &mut [(&'a str, Kind)]) -> Result<usize, Error> {
        if self.info(folder)?.kind != Kind::Folder {
            return Err(Error::NotAFolder);
        }
        let mut n = 0;
        self.t.children(folder, |e| {
            if n < out.len() {
                out[n] = (name(e.path()), e.kind);
                n += 1;
            }
        });
        Ok(n)
    }

    /// Reads from `offset` into `buf`; returns the bytes read (0 at the end).
    pub fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, Error> {
        let e = self.t.entries[self.lookup(path)?];
        if e.kind == Kind::Folder {
            return Err(Error::IsAFolder);
        }
        if offset >= e.size {
            return Ok(0);
        }
        let n = buf.len().min((e.size - offset) as usize);
        let mut sector = [0u8; SECTOR];
        let mut done = 0;
        while done < n {
            let at = offset as usize + done;
            let (lba, within) = (e.start + (at / SECTOR) as u32, at % SECTOR);
            let whole = (n - done) / SECTOR * SECTOR;
            if within == 0 && whole > 0 {
                self.disk.read_many(lba, &mut buf[done..done + whole])?;
                done += whole;
                continue;
            }
            self.disk.read(lba, &mut sector)?;
            let k = (SECTOR - within).min(n - done);
            buf[done..done + k].copy_from_slice(&sector[within..within + k]);
            done += k;
        }
        Ok(n)
    }

    /// Checks the volume: the table again (as at mount), then every sector
    /// of every file, read from the disk (shared sectors once). `bad(path)`
    /// is called for each file that cannot be read whole.
    pub fn scan(&mut self, mut bad: impl FnMut(&str)) -> Result<Scan, Error> {
        self.check()?;
        let data = self.data_start();
        let mut scan = Scan { files: 0, folders: 0, sectors: data, unreadable: 0 };
        let mut buf = [0u8; SECTOR];
        for lba in 0..data {
            self.disk.read(lba, &mut buf)?;
        }
        let (t, disk) = (&*self.t, &mut self.disk);
        let mut last: Option<(u32, bool)> = None;
        for &i in &t.by_start[..t.extents] {
            let e = &t.entries[i as usize];
            let ok = match last {
                Some((start, ok)) if start == e.start => ok,
                _ => {
                    scan.sectors += e.sectors();
                    (0..e.sectors()).all(|k| disk.read(e.start + k, &mut buf).is_ok())
                }
            };
            last = Some((e.start, ok));
            if !ok {
                scan.unreadable += 1;
                bad(e.path());
            }
        }
        let all = t.all();
        scan.files = all.iter().filter(|e| e.kind != Kind::Folder).count() as u32;
        scan.folders = all.len() as u32 - scan.files;
        Ok(scan)
    }

    /// Shared sectors are counted once.
    pub fn usage(&self) -> Usage {
        let t = &*self.t;
        let mut data = 0u64;
        let mut last = None;
        for &i in &t.by_start[..t.extents] {
            let e = &t.entries[i as usize];
            if last != Some(e.start) {
                data += e.sectors() as u64;
                last = Some(e.start);
            }
        }
        let all = t.all();
        Usage {
            sectors: self.sectors,
            used: (self.data_start() as u64 + data).min(self.sectors as u64) as u32,
            files: all.iter().filter(|e| e.kind != Kind::Folder).count() as u32,
            folders: all.iter().filter(|e| e.kind == Kind::Folder).count() as u32,
        }
    }

    /// Creates or replaces a file.
    pub fn write(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let size = u32::try_from(data.len()).map_err(|_| Error::DiskFull)?;
        let found = self.find_existing(path)?;
        if let Some(i) = found {
            if self.t.entries[i].kind == Kind::Folder {
                return Err(Error::IsAFolder);
            }
        } else {
            self.check_new(path)?;
        }
        let start = self.alloc(sectors_for(size))?;
        self.write_at(start, 0, data, false)?;
        match found {
            Some(i) => {
                self.set_extent(i, start, size)?;
                // A link written over becomes a file ("link" and "file"
                // lines are as long).
                self.t.entries[i].kind = Kind::File;
            }
            None => self.add(Entry::new(Kind::File, start, size, path).ok_or(Error::TooLong)?)?,
        }
        self.save()
    }

    /// Makes the new link `path`, naming `target` (version 2 only).
    pub fn make_link(&mut self, path: &str, target: &[u8]) -> Result<(), Error> {
        if self.version == 1 {
            return Err(Error::Protected);
        }
        if target.is_empty() || target.len() > MAX_PATH {
            return Err(Error::BadName);
        }
        if self.find_existing(path)?.is_some() {
            return Err(Error::Exists);
        }
        self.check_new(path)?;
        let size = target.len() as u32;
        let start = self.alloc(sectors_for(size))?;
        self.write_at(start, 0, target, false)?;
        self.add(Entry::new(Kind::Link, start, size, path).ok_or(Error::TooLong)?)?;
        self.save()
    }

    /// Makes the new file `path`, `size` bytes long, with one table save;
    /// `put` then fills it. Until it does, the file holds whatever its
    /// sectors held: for copying a large file whole (the installer).
    pub fn reserve(&mut self, path: &str, size: u32) -> Result<(), Error> {
        if self.find_existing(path)?.is_some() {
            return Err(Error::Exists);
        }
        self.check_new(path)?;
        let start = self.alloc(sectors_for(size))?;
        self.add(Entry::new(Kind::File, start, size, path).ok_or(Error::TooLong)?)?;
        self.save()
    }

    /// Makes the new file `path` with the content of the file `existing`,
    /// in the same sectors (version 2 only): for mkjfs, which stores each
    /// content once.
    pub fn share(&mut self, path: &str, existing: &str) -> Result<(), Error> {
        let e = self.t.entries[self.lookup(existing)?];
        if e.kind == Kind::Folder {
            return Err(Error::IsAFolder);
        }
        if self.version == 1 {
            return Err(Error::Protected);
        }
        if self.find_existing(path)?.is_some() {
            return Err(Error::Exists);
        }
        self.check_new(path)?;
        // The two lines must name the same sectors, whichever is written.
        self.sync()?;
        self.add(Entry::new(Kind::File, e.start, e.size, path).ok_or(Error::TooLong)?)?;
        self.save()
    }

    /// Writes `data` at `offset` of the file `path`, inside its size. The
    /// table does not change, unless the file shared its sectors.
    pub fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), Error> {
        let i = self.lookup(path)?;
        let e = self.t.entries[i];
        if e.kind == Kind::Folder {
            return Err(Error::IsAFolder);
        }
        if offset as u64 + data.len() as u64 > e.size as u64 {
            return Err(Error::TooLong);
        }
        let start = self.own(i)?;
        self.unsynced = true;
        self.write_at(start, offset, data, true)
    }

    /// Adds `data` at the end of a file (made if missing). A file that
    /// grows where it is waits for `sync`, or the next save.
    pub fn append(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let Some(i) = self.find_existing(path)? else { return self.write(path, data) };
        let e = self.t.entries[i];
        if e.kind == Kind::Folder {
            return Err(Error::IsAFolder);
        }
        let new_size = u32::try_from(e.size as u64 + data.len() as u64).map_err(|_| Error::DiskFull)?;
        self.settle()?;
        let (old_secs, new_secs) = (e.sectors(), sectors_for(new_size));
        let in_place =
            e.start != 0 && !self.t.shared(i) && self.is_free(e.start + old_secs, new_secs - old_secs, i);
        let start = if in_place {
            e.start
        } else {
            let to = if old_secs >= BIG { self.alloc_middle(new_secs)? } else { self.alloc(new_secs)? };
            self.copy_sectors(e.start, to, old_secs)?;
            to
        };
        self.write_at(start, e.size, data, false)?;
        self.set_extent(i, start, new_size)?;
        // The sectors a file leaves are free, and may be written, only once
        // the table on the disk says so; and two moved lines waiting could
        // each have to be written before the other (`save_v2`).
        if in_place && self.version == 2 && self.t.entries[i].slot == e.slot {
            self.unsynced = true;
            return Ok(());
        }
        self.save()
    }

    pub fn make_folder(&mut self, path: &str) -> Result<(), Error> {
        if self.find_existing(path)?.is_some() {
            return Err(Error::Exists);
        }
        self.check_new(path)?;
        self.add(Entry::new(Kind::Folder, 0, 0, path).ok_or(Error::TooLong)?)?;
        self.save()
    }

    /// Deletes a file or an empty folder.
    pub fn delete(&mut self, path: &str) -> Result<(), Error> {
        if path == "/" || path == ROOT {
            return Err(Error::Protected);
        }
        let i = self.lookup(path)?;
        let pos = self.t.rank(path.as_bytes()).map_err(|_| Error::NotFound)?;
        if pos + 1 < self.t.count && under(self.t.at(pos + 1).bytes(), path.as_bytes()) {
            return Err(Error::NotEmpty);
        }
        self.remove(i, pos);
        self.save()
    }

    /// Moves or renames a file or a folder (with what it holds).
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        if from == "/" || from == ROOT {
            return Err(Error::Protected);
        }
        self.lookup(from)?;
        if to == "/" || self.find_existing(to)?.is_some() {
            return Err(Error::Exists);
        }
        if under(to.as_bytes(), from.as_bytes()) {
            return Err(Error::IntoItself);
        }
        self.check_new_name(to)?;
        // The old line and the new one must name the same sectors.
        self.sync()?;
        let first = self.t.rank(from.as_bytes()).map_err(|_| Error::NotFound)?;
        let end = self.t.subtree_end(first + 1, from.as_bytes());
        let max_path = self.max_path();
        for pos in first..end {
            if self.t.at(pos).len as usize - from.len() + to.len() > max_path {
                return Err(Error::TooLong);
            }
        }
        if self.version == 2 {
            self.plan_rename(first, end, to.len() as isize - from.len() as isize)?;
        }
        for pos in first..end {
            let i = self.t.by_path[pos] as usize;
            let e = self.t.entries[i];
            let rest = &e.bytes()[from.len()..];
            let mut buf = [0u8; MAX_PATH];
            buf[..to.len()].copy_from_slice(to.as_bytes());
            buf[to.len()..to.len() + rest.len()].copy_from_slice(rest);
            self.t.entries[i].set_path(&buf[..to.len() + rest.len()]);
            if self.version == 2 {
                let slot = self.t.scratch[i];
                self.t.mark_move(e.slot, slot);
                self.t.entries[i].slot = slot;
            }
        }
        let t = &mut *self.t;
        let entries = &t.entries;
        t.by_path[..t.count].sort_unstable_by(|&a, &b| cmp_path(entries[a as usize].bytes(), entries[b as usize].bytes()));
        self.save()
    }

    /// Moves `from` to `to`, in place of what is there. For files, a power
    /// cut leaves the old `to` or the new one, never none.
    pub fn replace(&mut self, from: &str, to: &str) -> Result<(), Error> {
        let e = self.t.entries[self.lookup(from)?];
        let i = self.lookup(to)?;
        if from == to {
            return Ok(());
        }
        if under(to.as_bytes(), from.as_bytes()) {
            return Err(Error::IntoItself);
        }
        // shortcut: a power cut between the two loses the old `to` (version
        // 1, where files share no sectors, and an empty folder).
        if self.version == 1 || e.kind == Kind::Folder || self.t.entries[i].kind == Kind::Folder {
            self.delete(to)?;
            return self.rename(from, to);
        }
        // Both names for the new content, then only one.
        self.sync()?;
        self.set_extent(i, e.start, e.size)?;
        self.t.entries[i].kind = e.kind;
        self.save()?;
        self.delete(from)
    }

    // ---- inside ----

    fn max_path(&self) -> usize {
        if self.version == 1 {
            V1_MAX_PATH
        } else {
            MAX_PATH
        }
    }

    /// Finds a table sector for each line of a rename (positions `first`
    /// to `end`, each `grow` bytes longer) into `scratch`, or changes
    /// nothing and says the table is full. No line goes to a sector another
    /// one leaves: that sector would have to be written both before and
    /// after the others (`save_v2`).
    fn plan_rename(&mut self, first: usize, end: usize, grow: isize) -> Result<(), Error> {
        let t = &mut *self.t;
        let new_len = |e: &Entry| table::line_len(e, (e.len as isize + grow) as usize) as u16;
        for pos in first..end {
            let e = *t.at(pos);
            if e.slot != NO_SLOT {
                t.used[e.slot as usize] -= e.line() as u16;
            }
        }
        let mut left: Slots = [0; MAX_TABLE_SECTORS as usize / 64];
        // Entries `mount` may find more, if power is lost: second lines of
        // files, and folders to make again.
        let mut more = 0;
        for pos in first..end {
            let i = t.by_path[pos] as usize;
            let e = t.entries[i];
            let stays = e.slot != NO_SLOT && t.used[e.slot as usize] + new_len(&e) <= SECTOR as u16;
            t.scratch[i] = if stays { e.slot } else { NO_SLOT };
            if stays {
                t.used[e.slot as usize] += new_len(&e);
            } else if e.slot != NO_SLOT {
                set(&mut left, e.slot);
            }
            more += !stays as usize + (e.kind == Kind::Folder) as usize;
        }
        let mut fits = t.count + more <= MAX_LINES;
        for pos in first..end {
            let i = t.by_path[pos] as usize;
            if !fits || t.scratch[i] != NO_SLOT {
                continue;
            }
            let n = new_len(&t.entries[i]);
            match t.room(n as usize, self.table, &left) {
                Some(s) => {
                    t.scratch[i] = s;
                    t.used[s as usize] += n;
                }
                None => fits = false,
            }
        }
        if fits {
            return Ok(());
        }
        for pos in first..end {
            let i = t.by_path[pos] as usize;
            if t.scratch[i] != NO_SLOT {
                t.used[t.scratch[i] as usize] -= new_len(&t.entries[i]);
            }
        }
        for pos in first..end {
            let e = *t.at(pos);
            if e.slot != NO_SLOT {
                t.used[e.slot as usize] += e.line() as u16;
            }
        }
        Err(Error::TableFull)
    }

    /// Adds an entry, with a place for its line.
    fn add(&mut self, e: Entry) -> Result<(), Error> {
        let max = if self.version == 1 { V1_MAX_ENTRIES } else { MAX_ENTRIES };
        if self.t.count >= max {
            return Err(Error::TableFull);
        }
        let pos = match self.t.rank(e.bytes()) {
            Ok(_) => return Err(Error::Exists),
            Err(p) => p,
        };
        let i = self.t.count;
        self.t.entries[i] = e;
        self.t.entries[i].slot = NO_SLOT;
        if self.version == 2 {
            self.t.place(i, self.table)?;
        }
        self.t.enter(pos);
        Ok(())
    }

    /// Removes entry `i`, at `pos` in path order.
    fn remove(&mut self, i: usize, pos: usize) {
        let t = &mut *self.t;
        t.unplace(i);
        t.unlink_extent(i);
        t.by_path.copy_within(pos + 1..t.count, pos);
        let last = t.count - 1;
        if i != last {
            t.entries[i] = t.entries[last];
            for k in t.by_path[..last].iter_mut().chain(t.by_start[..t.extents].iter_mut()) {
                if *k as usize == last {
                    *k = i as u16;
                }
            }
        }
        t.count = last;
    }

    /// Gives entry `i` the sectors from `start` and the size `size`.
    fn set_extent(&mut self, i: usize, start: u32, size: u32) -> Result<(), Error> {
        let old = self.t.entries[i];
        let v2 = self.version == 2;
        if v2 {
            self.t.unplace(i);
        }
        self.t.unlink_extent(i);
        self.t.entries[i].start = start;
        self.t.entries[i].size = size;
        let placed = if v2 { self.t.place(i, self.table) } else { Ok(()) };
        if placed.is_err() {
            // Back as it was: its old line fits where it was.
            self.t.entries[i] = old;
            self.t.place(i, self.table)?;
        }
        self.t.link_extent(i);
        placed
    }

    /// The start of entry `i`'s sectors, first copied to sectors of its
    /// own if another file shares them.
    fn own(&mut self, i: usize) -> Result<u32, Error> {
        let e = self.t.entries[i];
        if !self.t.shared(i) {
            return Ok(e.start);
        }
        let to = self.alloc(e.sectors())?;
        self.copy_sectors(e.start, to, e.sectors())?;
        self.set_extent(i, to, e.size)?;
        self.save()?;
        Ok(to)
    }

    fn copy_sectors(&mut self, from: u32, to: u32, n: u32) -> Result<(), Error> {
        self.data_dirty |= n > 0;
        let mut s = [0u8; RUN * SECTOR];
        for k in (0..n).step_by(RUN) {
            let s = &mut s[..(n - k).min(RUN as u32) as usize * SECTOR];
            self.disk.read_many(from + k, s)?;
            self.disk.write_many(to + k, s)?;
        }
        Ok(())
    }

    /// The entry at `path`, or why there is none.
    fn lookup(&self, path: &str) -> Result<usize, Error> {
        self.find_existing(path)?.ok_or(Error::NotFound)
    }

    /// `Some(index)` if `path` exists, `None` if it does not but its parent
    /// is a folder, an error if the parent is missing or a file.
    fn find_existing(&self, path: &str) -> Result<Option<usize>, Error> {
        if path.len() > MAX_PATH {
            return Err(Error::TooLong);
        }
        if let Some(i) = self.t.find(path) {
            return Ok(Some(i));
        }
        self.check_parent(path)?;
        Ok(None)
    }

    fn check_parent(&self, path: &str) -> Result<(), Error> {
        let p = parent(path);
        if p == "/" {
            return Ok(());
        }
        match self.t.find(p) {
            Some(i) if self.t.entries[i].kind == Kind::Folder => Ok(()),
            Some(_) => Err(Error::NotAFolder),
            None => {
                self.check_parent(p)?;
                Err(Error::NotFound)
            }
        }
    }

    /// A new path must be under /jiro, have a valid name and room in the table.
    fn check_new(&self, path: &str) -> Result<(), Error> {
        self.check_new_name(path)?;
        let max = if self.version == 1 { V1_MAX_ENTRIES } else { MAX_ENTRIES };
        if self.t.count >= max {
            return Err(Error::TableFull);
        }
        Ok(())
    }

    fn check_new_name(&self, path: &str) -> Result<(), Error> {
        let n = name(path);
        if !(if self.version == 1 { valid_name_v1(n) } else { valid_name(n) }) {
            return Err(Error::BadName);
        }
        if !path.starts_with("/jiro/") {
            return Err(Error::Protected);
        }
        if path.len() > self.max_path() {
            return Err(Error::TooLong);
        }
        Ok(())
    }

    /// True if sectors `[start, start + n)` are on the disk and used by no
    /// file other than entry `except`.
    fn is_free(&self, start: u32, n: u32, except: usize) -> bool {
        let end = start as u64 + n as u64;
        if end > self.sectors as u64 || (n > 0 && start < self.data_start()) {
            return false;
        }
        let t = &*self.t;
        n == 0
            || t.by_start[..t.extents].iter().all(|&k| {
                let e = &t.entries[k as usize];
                let (s, len) = (e.start as u64, e.sectors() as u64);
                k as usize == except || s + len <= start as u64 || end <= s
            })
    }

    /// Before free sectors are written: a save the disk refused is done.
    fn settle(&mut self) -> Result<(), Error> {
        if self.failed {
            self.save()?;
        }
        Ok(())
    }

    /// First free run of `n` sectors (0 for an empty file).
    fn alloc(&mut self, n: u32) -> Result<u32, Error> {
        self.settle()?;
        if n == 0 {
            return Ok(0);
        }
        let t = &*self.t;
        let mut at = self.data_start() as u64;
        for &k in &t.by_start[..t.extents] {
            let e = &t.entries[k as usize];
            if e.start as u64 >= at + n as u64 {
                return Ok(at as u32);
            }
            at = at.max(e.start as u64 + e.sectors() as u64);
        }
        if at + n as u64 <= self.sectors as u64 {
            Ok(at as u32)
        } else {
            Err(Error::DiskFull)
        }
    }

    /// `n` sectors in the middle of the largest free run, for a big file
    /// that grows: right after the last file, it would stand in the way of
    /// that one and be copied again soon.
    fn alloc_middle(&self, n: u32) -> Result<u32, Error> {
        let t = &*self.t;
        let mut at = self.data_start();
        let (mut start, mut len) = (0, 0);
        let files = t.by_start[..t.extents].iter().map(|&k| &t.entries[k as usize]);
        for (s, end) in files.map(|e| (e.start, e.start + e.sectors())).chain([(self.sectors, self.sectors)]) {
            if s.saturating_sub(at) > len {
                (start, len) = (at, s - at);
            }
            at = at.max(end);
        }
        if len < n {
            return Err(Error::DiskFull);
        }
        Ok(start + (len - n) / 2)
    }

    /// Writes `data` at byte `offset` of the extent starting at `start`.
    /// A sector written in part keeps what it held before `offset`, and
    /// after the end of `data` too if `keep` (else that is zero: past the
    /// end of the file).
    fn write_at(&mut self, start: u32, offset: u32, data: &[u8], keep: bool) -> Result<(), Error> {
        // What `put` writes (`keep`) belongs to no table line to come.
        self.data_dirty |= !keep && !data.is_empty();
        let mut sector = [0u8; SECTOR];
        let mut done = 0;
        while done < data.len() {
            let at = offset as usize + done;
            let lba = start + (at / SECTOR) as u32;
            let within = at % SECTOR;
            let whole = (data.len() - done) / SECTOR * SECTOR;
            if within == 0 && whole > 0 {
                self.disk.write_many(lba, &data[done..done + whole])?;
                done += whole;
                continue;
            }
            let k = (SECTOR - within).min(data.len() - done);
            if within != 0 || keep {
                self.disk.read(lba, &mut sector)?;
            } else {
                sector = [0; SECTOR];
            }
            sector[within..within + k].copy_from_slice(&data[done..done + k]);
            self.disk.write(lba, &sector)?;
            done += k;
        }
        Ok(())
    }

    /// Writes what changed in the table, after the data it names, and
    /// flushes the disk (which may write sectors in any order until then).
    fn save(&mut self) -> Result<(), Error> {
        (self.unsynced, self.failed) = (true, true);
        if self.data_dirty {
            self.disk.flush()?;
            self.data_dirty = false;
        }
        match self.version {
            1 => self.save_v1()?,
            _ => self.save_v2()?,
        }
        self.disk.flush()?;
        (self.unsynced, self.failed) = (false, false);
        Ok(())
    }

    /// Rewrites the whole table (text, ended by a zero byte).
    fn save_v1(&mut self) -> Result<(), Error> {
        let mut buf = [0u8; SECTOR];
        let mut pos = 0;
        let mut lba = TABLE_START;
        let end = self.data_start();
        let disk = &mut self.disk;
        let mut put = |bytes: &[u8]| -> Result<(), Error> {
            for &b in bytes {
                buf[pos] = b;
                pos += 1;
                if pos == SECTOR {
                    if lba + 1 >= end {
                        return Err(Error::TableFull);
                    }
                    disk.write(lba, &buf)?;
                    lba += 1;
                    pos = 0;
                    buf = [0; SECTOR];
                }
            }
            Ok(())
        };
        for e in self.t.all() {
            table::write_line(e, &mut put)?;
        }
        // The rest of this sector stays zero: that ends the table.
        drop(put);
        disk.write(lba, &buf)
    }

    /// Writes the table sectors that changed: first those a line came to
    /// from another sector, flushed, so that a power cut leaves the line
    /// twice (`repair`) and never nowhere. The first few that changed are
    /// written in the order they changed, more in sector order.
    fn save_v2(&mut self) -> Result<(), Error> {
        let (disk, t) = (&mut self.disk, &mut *self.t);
        let (count, n) = (t.dirty_count, t.count);
        if count > DIRTY_LIST {
            for i in 0..n {
                t.scratch[i] = i as u16;
            }
            let entries = &t.entries;
            t.scratch[..n].sort_unstable_by_key(|&i| entries[i as usize].slot);
        }
        for gains in [true, false] {
            if gains && !t.moved {
                continue;
            }
            if count <= DIRTY_LIST {
                for &s in t.dirty_list[..count].iter().filter(|&&s| has(&t.gains, s) == gains) {
                    write_slot(disk, t, s, (0..n).filter(|&i| t.entries[i].slot == s))?;
                }
            } else {
                let mut at = 0;
                for s in 0..self.table as u16 {
                    let from = at;
                    while at < n && t.entries[t.scratch[at] as usize].slot == s {
                        at += 1;
                    }
                    if has(&t.dirty, s) && has(&t.gains, s) == gains {
                        write_slot(disk, t, s, t.scratch[from..at].iter().map(|&i| i as usize))?;
                    }
                }
            }
            if gains {
                disk.flush()?;
            }
        }
        t.clean();
        Ok(())
    }
}

/// Writes table sector `s` with the lines of `entries`.
fn write_slot<D: Disk>(disk: &mut D, t: &Table, s: u16, entries: impl Iterator<Item = usize>) -> Result<(), Error> {
    let mut buf = [0u8; SECTOR];
    let mut pos = 0;
    for i in entries {
        let mut put = |bytes: &[u8]| -> Result<(), Error> {
            let to = buf.get_mut(pos..pos + bytes.len()).ok_or(Error::TableFull)?;
            to.copy_from_slice(bytes);
            pos += bytes.len();
            Ok(())
        };
        table::write_line(&t.entries[i], &mut put)?;
    }
    disk.write(TABLE_START + s as u32, &buf)
}

/// `jfs <version>\nsectors <n>\ntable 1 <table sectors>\n`: the version,
/// the sectors and the table sectors.
fn parse_super(s: &[u8; SECTOR]) -> Option<(u8, u32, u32)> {
    let version = match s.get(..6)? {
        b"jfs 1\n" => 1,
        b"jfs 2\n" => 2,
        _ => return None,
    };
    let mut rest = s[6..].strip_prefix(b"sectors ")?;
    let sectors = number(&mut rest, b'\n')?;
    let mut rest = rest.strip_prefix(b"table 1 ")?;
    let table = number(&mut rest, b'\n')?;
    let ok = match version {
        1 => table == V1_TABLE_SECTORS,
        _ => (1..=MAX_TABLE_SECTORS).contains(&table),
    };
    ok.then_some((version, sectors, table))
}

/// A decimal number ended by `end`; `rest` moves past both.
fn number(rest: &mut &[u8], end: u8) -> Option<u32> {
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 10 || rest.get(digits) != Some(&end) {
        return None;
    }
    let n = core::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
    *rest = &rest[digits + 1..];
    Some(n)
}

#[cfg(test)]
mod tests;
