//! jfs — the arcane file system, version 2 (version 1 disks still mount).
//!
//! 512-byte sectors. Sector 0 is a text superblock; the file table follows
//! it (the superblock says how many sectors it has), then file data: each
//! file takes whole sectors, one after another. `/` is implicit; `/arcane`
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
//! On a volume past 2 TiB (version 3) files take whole units of 8 sectors or
//! more, and what a line says is the start is in units: its superblock says how
//! many sectors one has. Everything else is as in version 2, whose unit is one
//! sector.
//!
//! In memory, entries are kept sorted by path, with `/` before any other
//! byte: a lookup is a binary search, and a folder's things come right
//! after it, in name order. A table takes memory for the sectors it has
//! (`Table::bytes`): about 45 MiB for the largest, for 262,144 entries.
#![no_std]

#[cfg(any(test, feature = "std"))]
extern crate std;

#[cfg(any(test, feature = "std"))]
pub mod mem;
mod table;

use core::cmp::Ordering;

pub const SECTOR: usize = 512;
pub const TABLE_START: u32 = 1;
/// Most sectors a table may have (32 MiB).
pub const MAX_TABLE_SECTORS: u32 = NO_SLOT as u32;
/// Most entries a volume may have, on a table of 32,768 sectors or more
/// (`max_entries`).
pub const MAX_ENTRIES: usize = 262_144;
pub const MAX_PATH: usize = 255;
pub const MAX_NAME: usize = 255;
pub const DEFAULT_SECTORS: u32 = 32768;
pub const ROOT: &str = "/arcane";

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
/// Most sectors in a unit.
const MAX_UNIT: u32 = 1 << 19;
/// Entries a table may hold past `max_entries`: the second lines a power
/// cut left (of a file, or of what was in a renamed folder), at mount.
const SPARE: usize = 1024;
/// Sectors a file must have to move to the middle of the free room when it
/// cannot grow where it is (1 MiB).
const BIG: u32 = 2048;
/// Runs of free sectors one save tells the disk of.
const DISCARDS: usize = 256;
/// And the most sectors it is told of then: 4 GiB, as much as one file has.
const DISCARD_MOST: u32 = 1 << 23;
/// Bytes of the table read, or cleared, at once.
const BIG_RUN: usize = 128 * SECTOR;
/// How many run lengths `Table::free_from` knows.
const FITS: usize = 58;

/// The run length number `j` of `Table::free_from`: 1 to 32 sectors, then
/// 64, 128... 2^31.
fn run_len(j: usize) -> u32 {
    if j < 32 { j as u32 + 1 } else { 64 << (j - 32) }
}

/// Most entries on a table of `table` sectors: 8 for each, and what
/// version 2 allowed before (8192) on a small table that can hold them (no
/// line is shorter than 15 bytes).
pub fn max_entries(table: u32) -> usize {
    let t = table as usize;
    (t * 8).max((t * SECTOR / 15).min(8192)).min(MAX_ENTRIES)
}

/// A bit for each table sector: whether `s` is set.
fn has(slots: &[u64], s: u16) -> bool {
    slots[s as usize / 64] & (1 << (s % 64)) != 0
}

fn set(slots: &mut [u64], s: u16) {
    slots[s as usize / 64] |= 1 << (s % 64);
}

pub trait Disk {
    fn sectors(&self) -> u64;
    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error>;
    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error>;
    /// Reads the sectors from `lba` that fill `buf` (a multiple of 512 bytes).
    fn read_many(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Error> {
        for (k, s) in buf.as_chunks_mut().0.iter_mut().enumerate() {
            self.read(lba + k as u64, s)?;
        }
        Ok(())
    }
    /// Writes `buf` (a multiple of 512 bytes) to the sectors from `lba`.
    fn write_many(&mut self, lba: u64, buf: &[u8]) -> Result<(), Error> {
        for (k, s) in buf.as_chunks().0.iter().enumerate() {
            self.write(lba + k as u64, s)?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
    /// The size of the disk's own blocks, `512 << block_shift` bytes, which
    /// its partition table counts in.
    fn block_shift(&self) -> u8 {
        0
    }
    /// What the `n` sectors from `lba` on hold is no longer of use: the disk
    /// may forget it. Only a hint: nothing says whether it did.
    fn discard(&mut self, _lba: u64, _n: u32) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Io,
    NotJfs,
    BadTable,
    /// A disk of jiro, arcane's name before: all its files are under `/jiro`.
    OldRoot,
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
    /// the Linux programs that made it wrote it. arcane's own tools see a
    /// small file; jinxed's Linux layer follows it.
    Link = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub kind: Kind,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub sectors: u64,
    pub used: u64,
    pub files: u32,
    pub folders: u32,
}

/// What `Volume::scan` found: every sector of every file read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scan {
    pub files: u32,
    pub folders: u32,
    /// Sectors read (the table and the files' data).
    pub sectors: u64,
    /// Files with a sector that cannot be read.
    pub unreadable: u32,
}

#[derive(Clone, Copy)]
pub struct Entry {
    /// The first of its units.
    start: u32,
    size: u32,
    /// Where its path is in `Table::paths`.
    path: u32,
    /// The next entry with its line in the same table sector, plus 1.
    next: u32,
    /// The table sector of its line (version 2), from the table's start.
    slot: u16,
    /// The table sector its line goes to, while a rename is worked out.
    to: u16,
    len: u8,
    kind: Kind,
}

impl Entry {
    /// An entry with no path yet (`Table::push` gives it one).
    fn new(kind: Kind, start: u32, size: u32) -> Entry {
        Entry { start, size, path: 0, next: 0, slot: NO_SLOT, to: NO_SLOT, len: 0, kind }
    }

    /// The units it owns, each of `unit` sectors.
    fn units(&self, unit: u32) -> u32 {
        match self.kind {
            Kind::File | Kind::Link => units_for(self.size, unit),
            Kind::Folder => 0,
        }
    }

    fn line(&self) -> usize {
        table::line_len(self, self.len as usize)
    }
}

fn units_for(bytes: u32, unit: u32) -> u32 {
    bytes.div_ceil(unit * SECTOR as u32)
}

/// The sectors in a unit of a volume of `sectors`: so that every unit has a
/// number of 32 bits.
fn unit_for(sectors: u64) -> u32 {
    match sectors {
        0..=0xFFFF_FFFF => 1,
        // A disk of 1 EiB or more, if there is one, is used in part.
        n => n.div_ceil(u32::MAX as u64).next_power_of_two().clamp(8, MAX_UNIT as u64) as u32,
    }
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

/// The parent of a normalized absolute path (`/arcane/home` -> `/arcane`, `/arcane` -> `/`).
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
/// it, at least 80 (about 5 lines fit in a sector).
pub fn default_table(sectors: u64) -> u32 {
    (sectors / 128).clamp(V1_TABLE_SECTORS as u64, MAX_TABLE_SECTORS as u64) as u32
}

/// The table sectors of the jfs on `disk`, to make a `Table` for it.
pub fn table_sectors(disk: &mut impl Disk) -> Result<u32, Error> {
    let mut buf = [0u8; SECTOR];
    disk.read(0, &mut buf)?;
    parse_super(&buf).map(|s| s.table).ok_or(Error::NotJfs)
}

/// The entries of a volume, in memory of `Table::bytes`: big, so jinxed
/// allocates it, never on a stack.
pub struct Table {
    entries: &'static mut [Entry],
    count: usize,
    /// Sectors in a unit, which files take whole.
    unit: u32,
    /// Every entry, sorted by path (`cmp_path`).
    by_path: &'static mut [u32],
    /// The files that own units, sorted by start.
    by_start: &'static mut [u32],
    extents: usize,
    /// No run of `run_len(j)` free units starts before `free_from[j]`.
    free_from: [u32; FITS],
    /// The units files left since the last save, from the first of each
    /// pair to before the second; how many pairs.
    left: [(u32, u32); DISCARDS],
    lefts: usize,
    /// The paths, in any order; those of entries that are gone or renamed
    /// stay until the room is needed (`pack`).
    paths: &'static mut [u8],
    paths_end: usize,
    /// For each table sector, the first entry with its line there, plus 1
    /// (version 2), then along `Entry::next`.
    first: &'static mut [u32],
    /// Bytes of lines in each table sector (version 2).
    used: &'static mut [u16],
    /// Table sectors to write: a bit each, and the first few in order.
    dirty: &'static mut [u64],
    dirty_list: [u16; DIRTY_LIST],
    dirty_count: usize,
    /// Of these, the ones a line came to from another sector: written
    /// first. `moved` if there is one.
    gains: &'static mut [u64],
    /// And those a line left for another sector: none comes to them until
    /// the next save, or each would have to be written before the other.
    losses: &'static mut [u64],
    moved: bool,
    /// Room for one entry number per entry (`pack`).
    scratch: &'static mut [u32],
    run: &'static mut [u8],
}

/// The items of each kind of slice in a `Table` for `table` sectors: lines,
/// table sectors, words of bits, bytes of paths.
const fn room_for(lines: usize, table: u32) -> [usize; 4] {
    let t = table as usize;
    // All paths are in lines of the table, but for those `repair` adds; an
    // eighth more, so that `pack` always gains something.
    [lines, t, t.div_ceil(64), (t + t / 8) * SECTOR + SPARE * MAX_PATH]
}

impl Table {
    /// The bytes of memory `init` needs for a table of `table` sectors.
    pub fn bytes(table: u32) -> usize {
        let [lines, slots, words, paths] = room_for(max_entries(table) + SPARE, table);
        size_of::<Table>() + 3 * 8 * words + lines * (size_of::<Entry>() + 3 * 4) + slots * (4 + 2) + paths + BIG_RUN
    }

    /// Makes an empty table at `at`, for volumes with at most `table` (1 to
    /// `MAX_TABLE_SECTORS`) table sectors.
    ///
    /// # Safety
    /// `at` starts `Table::bytes(table)` zero bytes, aligned to 8, that
    /// nothing else uses while the table is in use.
    pub unsafe fn init(at: *mut u8, table: u32) -> &'static mut Table {
        /// The next `n` items.
        ///
        /// # Safety
        /// `at` starts that many, in memory only the slice uses, and zero
        /// bytes are a valid `T`.
        unsafe fn take<T>(at: &mut *mut u8, n: usize) -> &'static mut [T] {
            // SAFETY: the caller's promise.
            unsafe {
                let s = core::slice::from_raw_parts_mut(at.cast::<T>(), n);
                *at = at.add(n * size_of::<T>());
                s
            }
        }
        let [lines, slots, words, paths] = room_for(max_entries(table) + SPARE, table);
        // SAFETY: the parts follow one another in the caller's memory, as
        // `bytes` counts them, from the largest alignment to the smallest;
        // they are numbers, and `Kind::File` is 0.
        unsafe {
            let mut p = at.add(size_of::<Table>());
            at.cast::<Table>().write(Table {
                dirty: take(&mut p, words),
                gains: take(&mut p, words),
                losses: take(&mut p, words),
                entries: take(&mut p, lines),
                by_path: take(&mut p, lines),
                by_start: take(&mut p, lines),
                scratch: take(&mut p, lines),
                first: take(&mut p, slots),
                used: take(&mut p, slots),
                paths: take(&mut p, paths),
                run: take(&mut p, BIG_RUN),
                count: 0,
                unit: 1,
                extents: 0,
                free_from: [0; FITS],
                left: [(0, 0); DISCARDS],
                lefts: 0,
                paths_end: 0,
                dirty_list: [0; DIRTY_LIST],
                dirty_count: 0,
                moved: false,
            });
            &mut *at.cast::<Table>()
        }
    }

    /// An empty table on the heap, never freed.
    #[cfg(any(test, feature = "std"))]
    pub fn leaked(table: u32) -> &'static mut Table {
        let layout = core::alloc::Layout::from_size_align(Table::bytes(table), 8).unwrap();
        // SAFETY: the layout is not empty, and the memory zero and new.
        unsafe {
            let p = std::alloc::alloc_zeroed(layout);
            if p.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Table::init(p, table)
        }
    }

    fn clear(&mut self) {
        self.count = 0;
        self.extents = 0;
        self.free_from.fill(0);
        self.lefts = 0;
        self.paths_end = 0;
        self.first.fill(0);
        self.used.fill(0);
        self.clean();
    }

    /// Nothing to write.
    fn clean(&mut self) {
        self.dirty.fill(0);
        self.dirty_count = 0;
        self.gains.fill(0);
        self.losses.fill(0);
        self.moved = false;
    }

    fn all(&self) -> &[Entry] {
        &self.entries[..self.count]
    }

    /// The path of entry `i`.
    fn path(&self, i: usize) -> &str {
        core::str::from_utf8(self.bytes_of(i)).unwrap_or("")
    }

    fn bytes_of(&self, i: usize) -> &[u8] {
        path_of(self.paths, &self.entries[i])
    }

    /// Gives entry `i` the path `p`.
    fn set_path(&mut self, i: usize, p: &[u8]) -> Result<(), Error> {
        if self.paths_end + p.len() > self.paths.len() {
            self.pack();
        }
        let to = self.paths.get_mut(self.paths_end..self.paths_end + p.len()).ok_or(Error::TableFull)?;
        to.copy_from_slice(p);
        (self.entries[i].path, self.entries[i].len) = (self.paths_end as u32, p.len() as u8);
        self.paths_end += p.len();
        Ok(())
    }

    /// Puts the paths in use one after another.
    fn pack(&mut self) {
        let (n, entries) = (self.count, &mut self.entries);
        for i in 0..n {
            self.scratch[i] = i as u32;
        }
        self.scratch[..n].sort_unstable_by_key(|&i| entries[i as usize].path);
        let mut end = 0;
        for &i in &self.scratch[..n] {
            let e = &mut entries[i as usize];
            let from = e.path as usize;
            self.paths.copy_within(from..from + e.len as usize, end);
            e.path = end as u32;
            end += e.len as usize;
        }
        self.paths_end = end;
    }

    /// Puts `e` with the path `p` after the entries, not counted yet: its
    /// number.
    fn push(&mut self, e: Entry, p: &[u8]) -> Result<usize, Error> {
        let i = self.count;
        *self.entries.get_mut(i).ok_or(Error::TableFull)? = e;
        self.set_path(i, p)?;
        Ok(i)
    }

    /// The number of the entry at `pos` in path order.
    fn at(&self, pos: usize) -> usize {
        self.by_path[pos] as usize
    }

    /// Where `path` is in path order, or where it would go.
    fn rank(&self, path: &[u8]) -> Result<usize, usize> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match cmp_path(self.bytes_of(self.at(mid)), path) {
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
            if under(self.bytes_of(self.at(mid)), f) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Calls `f(name, kind)` for each entry right inside `folder`, in name
    /// order.
    fn children<'a>(&'a self, folder: &str, mut f: impl FnMut(&'a str, Kind)) {
        let fb = folder.as_bytes();
        let mut pos = match self.rank(fb) {
            Ok(p) => p + 1,
            Err(p) => p,
        };
        while pos < self.count && under(self.bytes_of(self.at(pos)), fb) {
            let i = self.at(pos);
            let (p, kind) = (self.bytes_of(i), self.entries[i].kind);
            let rest = &p[if fb == b"/" { 1 } else { fb.len() + 1 }..];
            if rest.contains(&b'/') {
                // Only under a missing folder (not in a checked table).
                pos += 1;
                continue;
            }
            f(name(self.path(i)), kind);
            pos = if kind == Kind::Folder { self.subtree_end(pos + 1, p) } else { pos + 1 };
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
        e.units(self.unit) > 0
            && self.extent_pos(i).is_some_and(|k| {
                let same = |j: usize| self.entries[self.by_start[j] as usize].start == e.start;
                (k > 0 && same(k - 1)) || (k + 1 < self.extents && same(k + 1))
            })
    }

    fn link_extent(&mut self, i: usize) {
        if self.entries[i].units(self.unit) == 0 {
            return;
        }
        let start = self.entries[i].start;
        let at = self.by_start[..self.extents]
            .partition_point(|&j| self.entries[j as usize].start <= start);
        self.by_start.copy_within(at..self.extents, at + 1);
        self.by_start[at] = i as u32;
        self.extents += 1;
    }

    fn unlink_extent(&mut self, i: usize) {
        if let Some(k) = self.extent_pos(i) {
            self.by_start.copy_within(k + 1..self.extents, k);
            self.extents -= 1;
            // The free run starts where the file before it ends.
            let from = if k > 0 { self.end_of(k - 1) } else { 0 };
            for f in &mut self.free_from {
                *f = (*f).min(from);
            }
        }
    }

    /// A file left the units from `from` to before `to`, for `discard_left`.
    fn leave(&mut self, from: u32, to: u32) {
        if from >= to {
            return;
        }
        match self.left[..self.lefts].last_mut() {
            Some(l) if l.1 == from => l.1 = to,
            Some(l) if l.0 == to => l.0 = from,
            _ if self.lefts < DISCARDS => {
                self.left[self.lefts] = (from, to);
                self.lefts += 1;
            }
            _ => {}
        }
    }

    /// The unit after extent `k`.
    fn end_of(&self, k: usize) -> u32 {
        let e = &self.entries[self.by_start[k] as usize];
        // A damaged table may name any sector until `check`.
        e.start.saturating_add(e.units(self.unit))
    }

    fn mark(&mut self, slot: u16) {
        if !has(self.dirty, slot) {
            set(self.dirty, slot);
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
            set(self.gains, to);
            set(self.losses, from);
            self.moved = true;
        }
    }

    /// Entry `i`'s line is in its sector, after those there.
    fn hang(&mut self, i: usize) {
        let slot = self.entries[i].slot as usize;
        self.entries[i].next = 0;
        let mut last = self.first[slot];
        if last == 0 {
            self.first[slot] = i as u32 + 1;
            return;
        }
        while self.entries[last as usize - 1].next != 0 {
            last = self.entries[last as usize - 1].next;
        }
        self.entries[last as usize - 1].next = i as u32 + 1;
    }

    /// In the sector `slot`, what follows entry `i` or names it names `to`
    /// instead (an entry plus 1, or 0).
    fn relink(&mut self, slot: u16, i: usize, to: u32) {
        if slot == NO_SLOT {
            return;
        }
        let mut at = self.first[slot as usize];
        if at == i as u32 + 1 {
            self.first[slot as usize] = to;
            return;
        }
        while at != 0 {
            let e = &mut self.entries[at as usize - 1];
            if e.next == i as u32 + 1 {
                e.next = to;
                return;
            }
            at = e.next;
        }
    }

    /// Takes entry `i`'s line out of its sector.
    fn unplace(&mut self, i: usize) {
        let e = self.entries[i];
        if e.slot != NO_SLOT {
            self.used[e.slot as usize] -= e.line() as u16;
            self.relink(e.slot, i, e.next);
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
            _ if self.count == max_entries(table) + SPARE => return Err(Error::TableFull),
            _ => self.room(n, table).ok_or(Error::TableFull)?,
        };
        self.entries[i].slot = slot;
        self.hang(i);
        self.used[slot as usize] += n as u16;
        self.mark_move(e.slot, slot);
        Ok(())
    }

    /// The first table sector with `n` bytes left, none of `losses`.
    fn room(&self, n: usize, table: u32) -> Option<u16> {
        let fits = |(s, &u): (usize, &u16)| u as usize + n <= SECTOR && !has(self.losses, s as u16);
        self.used[..table as usize].iter().enumerate().position(fits).map(|s| s as u16)
    }

    /// Entry `count`, already in place, is a new one, at `pos` in path order.
    fn enter(&mut self, pos: usize) {
        let i = self.count;
        self.count += 1;
        self.by_path.copy_within(pos..i, pos + 1);
        self.by_path[pos] = i as u32;
        self.link_extent(i);
    }

    /// Where entry `i` is in path order.
    fn path_pos(&self, i: usize) -> Option<usize> {
        let p = self.bytes_of(i);
        let mut pos = self.rank(p).ok()?;
        // Of two with the same path (`repair`), the first.
        while pos > 0 && self.bytes_of(self.at(pos - 1)) == p {
            pos -= 1;
        }
        (pos..self.count).find(|&k| self.at(k) == i)
    }
}

fn path_of<'a>(paths: &'a [u8], e: &Entry) -> &'a [u8] {
    &paths[e.path as usize..e.path as usize + e.len as usize]
}

pub struct Volume<'t, D: Disk> {
    disk: D,
    t: &'t mut Table,
    /// How many units it has.
    units: u32,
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
    /// Makes an empty jfs on `disk` (only `/arcane`), with a table of
    /// `default_table` sectors, or as many as `t` can hold.
    pub fn format(disk: D, t: &'t mut Table) -> Result<Self, Error> {
        let table = default_table(disk.sectors()).min(t.used.len() as u32);
        Self::format_with(disk, t, table)
    }

    /// Makes an empty jfs on `disk` with a table of `table` sectors.
    pub fn format_with(disk: D, t: &'t mut Table, table: u32) -> Result<Self, Error> {
        let unit = unit_for(disk.sectors());
        Self::format_units(disk, t, table, unit)
    }

    /// As `format_with`, with units of `unit` sectors.
    fn format_units(disk: D, t: &'t mut Table, table: u32, unit: u32) -> Result<Self, Error> {
        if table == 0 || table as usize > t.used.len() {
            return Err(Error::TableFull);
        }
        let units = (disk.sectors() / unit as u64).min(u32::MAX as u64) as u32;
        if units <= data_start(table, unit) {
            return Err(Error::DiskFull);
        }
        t.clear();
        t.unit = unit;
        let mut v = Volume { disk, t, units, version: 2, table, data_dirty: false, unsynced: false, failed: false };
        v.blank(0, table)?;
        v.disk.write(0, &super_block(units, table, unit))?;
        v.add(Entry::new(Kind::Folder, 0, 0), ROOT)?;
        v.save()?;
        Ok(v)
    }

    /// Clears table sectors `from` to `to`.
    fn blank(&mut self, from: u32, to: u32) -> Result<(), Error> {
        self.t.run.fill(0);
        for s in (from..to).step_by(BIG_RUN / SECTOR) {
            let n = (to - s).min((BIG_RUN / SECTOR) as u32) as usize;
            self.disk.write_many((TABLE_START + s) as u64, &self.t.run[..n * SECTOR])?;
        }
        Ok(())
    }

    /// Makes the table larger, to `table` sectors (version 2): what is in
    /// its way moves to free sectors. An older arcane cannot read a disk with
    /// more than 8192. At any power cut, and on any error, the disk has its
    /// old table or the new one, both good.
    pub fn grow(&mut self, table: u32) -> Result<(), Error> {
        if self.version == 1 || table <= self.table {
            return Ok(());
        }
        let end = data_start(table, self.t.unit);
        if table as usize > self.t.used.len() {
            return Err(Error::TableFull);
        }
        if end >= self.units {
            return Err(Error::DiskFull);
        }
        self.sync()?;
        let cleared = self.clear_way(end);
        self.t.free_from.fill(0);
        self.save()?;
        cleared?;
        self.blank(self.table, table)?;
        self.disk.flush()?;
        let done = self.disk.write(0, &super_block(self.units, table, self.t.unit)).and_then(|_| self.disk.flush());
        if done.is_err() {
            // The disk may say either: no file goes where the table may be.
            self.units = 0;
            return done;
        }
        self.table = table;
        Ok(())
    }

    /// Moves the files that start before unit `end` after it.
    fn clear_way(&mut self, end: u32) -> Result<(), Error> {
        // Lines a power cut may leave twice, at most `SPARE`.
        let mut twice = 0;
        while self.t.extents > 0 {
            let e = self.t.entries[self.t.by_start[0] as usize];
            if e.start >= end {
                break;
            }
            // Never to sectors just left: the disk's table names them still.
            self.t.free_from.iter_mut().for_each(|f| *f = (*f).max(end));
            let n = e.units(self.t.unit);
            let to = self.alloc(n)?;
            self.copy_units(e.start, to, n)?;
            // With all the names that share them.
            while self.t.extents > 0 && self.t.entries[self.t.by_start[0] as usize].start == e.start {
                let i = self.t.by_start[0] as usize;
                // No line leaves a sector that waits to be written for one
                // that came (`losses`).
                if twice == SPARE || has(self.t.gains, self.t.entries[i].slot) {
                    self.save()?;
                    twice = 0;
                }
                twice += 1;
                self.set_extent(i, to, e.size)?;
            }
        }
        Ok(())
    }

    /// Reads the superblock and the table of `disk`.
    pub fn mount(mut disk: D, t: &'t mut Table) -> Result<Self, Error> {
        let mut buf = [0u8; SECTOR];
        disk.read(0, &mut buf)?;
        let Super { version, units, table, unit } = parse_super(&buf).ok_or(Error::NotJfs)?;
        if units as u64 * unit as u64 > disk.sectors() || units <= data_start(table, unit) {
            return Err(Error::NotJfs);
        }
        if table as usize > t.used.len() {
            return Err(Error::TableFull);
        }
        t.clear();
        t.unit = unit;
        let mut v = Volume { disk, t, units, version, table, data_dirty: false, unsynced: false, failed: false };
        match version {
            1 => v.load_v1()?,
            _ => {
                let run = core::mem::take(&mut v.t.run);
                let loaded = v.load_v2(run);
                v.t.run = run;
                loaded?
            }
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
            self.disk.read(lba as u64, &mut buf)?;
            for &b in buf.iter() {
                match b {
                    0 if len == 0 => return Ok(()),
                    0 => return Err(Error::BadTable),
                    b'\n' => {
                        let (e, path) = table::parse_line(&line[..len])?;
                        self.push(e, path)?;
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
    fn load_v2(&mut self, run: &mut [u8]) -> Result<(), Error> {
        for s in 0..self.table {
            let k = s as usize % (BIG_RUN / SECTOR);
            if k == 0 {
                let n = (BIG_RUN / SECTOR).min((self.table - s) as usize);
                self.disk.read_many((TABLE_START + s) as u64, &mut run[..n * SECTOR])?;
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
                let (mut e, path) = table::parse_line(line)?;
                e.slot = s as u16;
                // Counted as written again (numbers without leading
                // zeros): never more than the sector holds.
                let i = self.push(e, path)?;
                self.t.used[s as usize] += self.t.entries[i].line() as u16;
                self.t.hang(i);
            }
        }
        Ok(())
    }

    fn push(&mut self, e: Entry, path: &str) -> Result<usize, Error> {
        if self.t.count == max_entries(self.table) + SPARE {
            return Err(Error::BadTable);
        }
        let i = self.t.push(e, path.as_bytes()).map_err(|_| Error::BadTable)?;
        self.t.count += 1;
        Ok(i)
    }

    /// Sorts the loaded entries by path and the extents by start.
    fn index(&mut self) {
        let t = &mut *self.t;
        let n = t.count;
        let mut m = 0;
        for i in 0..n {
            t.by_path[i] = i as u32;
            if t.entries[i].units(t.unit) > 0 {
                t.by_start[m] = i as u32;
                m += 1;
            }
        }
        let (entries, paths) = (&*t.entries, &*t.paths);
        let path = |i: u32| path_of(paths, &entries[i as usize]);
        t.by_path[..n].sort_unstable_by(|&a, &b| cmp_path(path(a), path(b)));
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
        let count = self.t.count;
        let mut pos = 1;
        while pos < self.t.count {
            let (i, j) = (self.t.at(pos - 1), self.t.at(pos));
            let (a, b) = (&self.t.entries[i], &self.t.entries[j]);
            if self.t.bytes_of(i) != self.t.bytes_of(j) || folder(a) != folder(b) {
                pos += 1;
                continue;
            }
            let (drop, pos) = if b.size > a.size { (i, pos - 1) } else { (j, pos) };
            // No power cut leaves so many.
            if count - self.t.count == SPARE {
                return Err(Error::BadTable);
            }
            self.remove(drop, pos);
        }
        let mut pos = 0;
        // The parent of the last one, which most have too.
        let (mut last, mut len) = ([0u8; MAX_PATH], 0);
        while pos < self.t.count {
            let path = self.t.path(self.t.at(pos));
            let p = parent(path);
            if p.as_bytes() == &last[..len] || !self.well_formed(path) || path == ROOT || p == ROOT || self.t.find(p).is_some() {
                len = p.len();
                last[..len].copy_from_slice(p.as_bytes());
                pos += 1;
                continue;
            }
            if self.t.count == max_entries(self.table) + SPARE {
                return Err(Error::BadTable);
            }
            len = p.len();
            last[..len].copy_from_slice(p.as_bytes());
            let i = self.t.push(Entry::new(Kind::Folder, 0, 0), &last[..len])?;
            len = 0;
            // With no room for its line it is made again at each mount.
            let _ = self.t.place(i, self.table);
            // Right before what it holds; its own parent is looked at next.
            self.t.enter(pos);
        }
        Ok(())
    }

    /// `/arcane`, or a path of valid names under it.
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
            None if t.find("/jiro").is_some_and(|i| t.entries[i].kind == Kind::Folder) => return Err(Error::OldRoot),
            _ => return Err(Error::BadTable),
        }
        // The last folder found: most have it as parent too.
        let mut folder = ROOT;
        for pos in 0..t.count {
            let e = &t.entries[t.at(pos)];
            let p = t.path(t.at(pos));
            if !self.well_formed(p) || (pos > 0 && t.path(t.at(pos - 1)) == p) {
                return Err(Error::BadTable);
            }
            if p != ROOT && parent(p) != folder {
                folder = parent(p);
                if !matches!(t.find(folder).map(|j| t.entries[j].kind), Some(Kind::Folder)) {
                    return Err(Error::BadTable);
                }
            }
            // An empty file or a folder owns no sectors and says start 0; a
            // file's sectors lie in the data area.
            let n = e.units(t.unit);
            if n == 0 && e.start != 0 {
                return Err(Error::BadTable);
            }
            if n > 0 && (e.start < self.first() || e.start as u64 + n as u64 > self.units as u64) {
                return Err(Error::BadTable);
            }
        }
        for k in 1..t.extents {
            let a = &t.entries[t.by_start[k - 1] as usize];
            let b = &t.entries[t.by_start[k] as usize];
            let shares = self.version == 2 && a.start == b.start && a.size == b.size;
            if !shares && b.start < a.start + a.units(t.unit) {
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

    /// The first sector after the table (and what is left of its unit).
    pub fn data_start(&self) -> u64 {
        self.sector(self.first())
    }

    /// The first unit files may have.
    fn first(&self) -> u32 {
        data_start(self.table, self.t.unit)
    }

    /// The first sector of unit `n`.
    fn sector(&self, n: u32) -> u64 {
        n as u64 * self.t.unit as u64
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
    pub fn list(&self, folder: &str, f: impl FnMut(&str, Kind)) -> Result<(), Error> {
        if self.info(folder)?.kind != Kind::Folder {
            return Err(Error::NotAFolder);
        }
        self.t.children(folder, f);
        Ok(())
    }

    /// Names in `folder` as `&str`s borrowed from the volume, for completion.
    pub fn names<'a>(&'a self, folder: &str, out: &mut [(&'a str, Kind)]) -> Result<usize, Error> {
        if self.info(folder)?.kind != Kind::Folder {
            return Err(Error::NotAFolder);
        }
        let mut n = 0;
        self.t.children(folder, |name, kind| {
            if n < out.len() {
                out[n] = (name, kind);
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
            let (lba, within) = (self.sector(e.start) + (at / SECTOR) as u64, at % SECTOR);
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
                    let (from, n) = (e.start as u64 * t.unit as u64, units_for(e.size, 1) as u64);
                    scan.sectors += n;
                    (from..from + n).all(|lba| disk.read(lba, &mut buf).is_ok())
                }
            };
            last = Some((e.start, ok));
            if !ok {
                scan.unreadable += 1;
                bad(t.path(i as usize));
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
                data += e.units(t.unit) as u64;
                last = Some(e.start);
            }
        }
        let all = t.all();
        Usage {
            sectors: self.sector(self.units),
            used: (self.first() as u64 + data).min(self.units as u64) * t.unit as u64,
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
        let start = self.alloc(units_for(size, self.t.unit))?;
        self.write_at(start, 0, data, false)?;
        match found {
            Some(i) => {
                self.set_extent(i, start, size)?;
                // A link written over becomes a file ("link" and "file"
                // lines are as long).
                self.t.entries[i].kind = Kind::File;
            }
            None => self.add(Entry::new(Kind::File, start, size), path)?,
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
        let start = self.alloc(units_for(size, self.t.unit))?;
        self.write_at(start, 0, target, false)?;
        self.add(Entry::new(Kind::Link, start, size), path)?;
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
        let start = self.alloc(units_for(size, self.t.unit))?;
        self.add(Entry::new(Kind::File, start, size), path)?;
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
        self.add(Entry::new(Kind::File, e.start, e.size), path)?;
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
        let (old, new) = (e.units(self.t.unit), units_for(new_size, self.t.unit));
        let in_place =
            e.start != 0 && !self.t.shared(i) && self.is_free(e.start + old, new - old, i);
        let start = if in_place {
            e.start
        } else {
            let to = if old >= BIG / self.t.unit { self.alloc_middle(new)? } else { self.alloc(new)? };
            self.copy_units(e.start, to, old)?;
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

    /// Cuts the file at `path` to its first `size` bytes; one no longer
    /// than that stays as it is.
    pub fn shrink(&mut self, path: &str, size: u32) -> Result<(), Error> {
        let i = self.lookup(path)?;
        let e = self.t.entries[i];
        if e.kind != Kind::File {
            return Err(Error::IsAFolder);
        }
        if size >= e.size {
            return Ok(());
        }
        let n = units_for(size, self.t.unit);
        let start = if n > 0 && self.t.shared(i) {
            let to = self.alloc(n)?;
            self.copy_units(e.start, to, n)?;
            to
        } else {
            self.settle()?;
            if n > 0 { e.start } else { 0 }
        };
        self.set_extent(i, start, size)?;
        self.save()
    }

    pub fn make_folder(&mut self, path: &str) -> Result<(), Error> {
        if self.find_existing(path)?.is_some() {
            return Err(Error::Exists);
        }
        self.check_new(path)?;
        self.add(Entry::new(Kind::Folder, 0, 0), path)?;
        self.save()
    }

    /// Deletes a file or an empty folder.
    pub fn delete(&mut self, path: &str) -> Result<(), Error> {
        if path == "/" || path == ROOT {
            return Err(Error::Protected);
        }
        let i = self.lookup(path)?;
        let pos = self.t.rank(path.as_bytes()).map_err(|_| Error::NotFound)?;
        if pos + 1 < self.t.count && under(self.t.bytes_of(self.t.at(pos + 1)), path.as_bytes()) {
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
            if self.t.entries[self.t.at(pos)].len as usize - from.len() + to.len() > max_path {
                return Err(Error::TooLong);
            }
        }
        // The longer paths fit, whichever is written first.
        let more = (end - first) * to.len().saturating_sub(from.len()) + MAX_PATH;
        if self.t.paths_end + more > self.t.paths.len() {
            self.t.pack();
            if self.t.paths_end + more > self.t.paths.len() {
                return Err(Error::TableFull);
            }
        }
        if self.version == 2 {
            self.plan_rename(first, end, to.len() as isize - from.len() as isize)?;
        }
        let new = self.t.rank(to.as_bytes()).unwrap_or_else(|p| p);
        for pos in first..end {
            let i = self.t.at(pos);
            let rest = &self.t.bytes_of(i)[from.len()..];
            let n = to.len() + rest.len();
            let mut buf = [0u8; MAX_PATH];
            buf[..to.len()].copy_from_slice(to.as_bytes());
            buf[to.len()..n].copy_from_slice(rest);
            self.t.set_path(i, &buf[..n])?;
            if self.version == 2 {
                let e = self.t.entries[i];
                self.t.relink(e.slot, i, e.next);
                self.t.mark_move(e.slot, e.to);
                self.t.entries[i].slot = e.to;
                self.t.hang(i);
            }
        }
        // They are still in order, all together: before or after the others.
        if new <= first {
            self.t.by_path[new..end].rotate_right(end - first);
        } else {
            self.t.by_path[first..new].rotate_left(end - first);
        }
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
    /// to `end`, each `grow` bytes longer) into its `to`, or changes
    /// nothing and says the table is full. No line goes to a sector another
    /// one leaves: that sector would have to be written both before and
    /// after the others (`save_v2`).
    fn plan_rename(&mut self, first: usize, end: usize, grow: isize) -> Result<(), Error> {
        let t = &mut *self.t;
        let new_len = |e: &Entry| table::line_len(e, (e.len as isize + grow) as usize) as u16;
        // What the paths may take at mount, if power is lost: all lines,
        // old and new, and the folders to make again.
        let mut paths = MAX_PATH + t.used.iter().map(|&u| u as usize).sum::<usize>();
        for pos in first..end {
            let e = t.entries[t.at(pos)];
            if e.slot != NO_SLOT {
                t.used[e.slot as usize] -= e.line() as u16;
            }
        }
        // Entries `mount` may find more, if power is lost: second lines of
        // files, and folders to make again.
        let mut more = 0;
        for pos in first..end {
            let i = t.at(pos);
            let e = t.entries[i];
            let stays = e.slot != NO_SLOT && t.used[e.slot as usize] + new_len(&e) <= SECTOR as u16;
            t.entries[i].to = if stays { e.slot } else { NO_SLOT };
            if stays {
                t.used[e.slot as usize] += new_len(&e);
            } else if e.slot != NO_SLOT {
                set(t.losses, e.slot);
            }
            more += !stays as usize + (e.kind == Kind::Folder) as usize;
            paths += if stays { grow.max(0) as usize } else { new_len(&e) as usize };
            if e.kind == Kind::Folder {
                paths += new_len(&e).max(e.line() as u16) as usize;
            }
        }
        let lines = max_entries(self.table) + SPARE;
        let mut fits = t.count + more <= lines && paths <= room_for(lines, self.table)[3];
        for pos in first..end {
            let i = t.at(pos);
            if !fits || t.entries[i].to != NO_SLOT {
                continue;
            }
            let n = new_len(&t.entries[i]);
            match t.room(n as usize, self.table) {
                Some(s) => {
                    t.entries[i].to = s;
                    t.used[s as usize] += n;
                }
                None => fits = false,
            }
        }
        if fits {
            return Ok(());
        }
        // `losses` too: nothing waits to be written (`rename` synced).
        t.losses.fill(0);
        for pos in first..end {
            let e = t.entries[t.at(pos)];
            if e.to != NO_SLOT {
                t.used[e.to as usize] -= new_len(&e);
            }
            if e.slot != NO_SLOT {
                t.used[e.slot as usize] += e.line() as u16;
            }
        }
        Err(Error::TableFull)
    }

    /// Adds an entry, with a place for its line.
    fn add(&mut self, e: Entry, path: &str) -> Result<(), Error> {
        if path.len() > MAX_PATH {
            return Err(Error::TooLong);
        }
        if self.t.count >= self.max_entries() {
            return Err(Error::TableFull);
        }
        let pos = match self.t.rank(path.as_bytes()) {
            Ok(_) => return Err(Error::Exists),
            Err(p) => p,
        };
        let i = self.t.push(e, path.as_bytes())?;
        if self.version == 2 {
            self.t.place(i, self.table)?;
        }
        self.t.enter(pos);
        Ok(())
    }

    /// Most files and folders this volume may have.
    pub fn max_entries(&self) -> usize {
        if self.version == 1 { V1_MAX_ENTRIES } else { max_entries(self.table) }
    }

    /// Removes entry `i`, at `pos` in path order.
    fn remove(&mut self, i: usize, pos: usize) {
        let t = &mut *self.t;
        t.unplace(i);
        t.unlink_extent(i);
        let e = t.entries[i];
        t.leave(e.start, e.start + e.units(t.unit));
        t.by_path.copy_within(pos + 1..t.count, pos);
        t.count -= 1;
        // The last entry takes its number.
        let last = t.count;
        if i != last {
            if let Some(k) = t.path_pos(last) {
                t.by_path[k] = i as u32;
            }
            if let Some(k) = t.extent_pos(last) {
                t.by_start[k] = i as u32;
            }
            t.relink(t.entries[last].slot, last, i as u32 + 1);
            t.entries[i] = t.entries[last];
        }
    }

    /// Gives entry `i` the units from `start` and the size `size`.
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
        } else {
            // One that grew where it is left none.
            let unit = self.t.unit;
            let kept = if start == old.start { self.t.entries[i].units(unit) } else { 0 };
            self.t.leave(old.start + kept, old.start + old.units(unit));
        }
        self.t.link_extent(i);
        placed
    }

    /// The start of entry `i`'s units, first copied to units of its
    /// own if another file shares them.
    fn own(&mut self, i: usize) -> Result<u32, Error> {
        let e = self.t.entries[i];
        if !self.t.shared(i) {
            return Ok(e.start);
        }
        let n = e.units(self.t.unit);
        let to = self.alloc(n)?;
        self.copy_units(e.start, to, n)?;
        self.set_extent(i, to, e.size)?;
        self.save()?;
        Ok(to)
    }

    fn copy_units(&mut self, from: u32, to: u32, n: u32) -> Result<(), Error> {
        self.data_dirty |= n > 0;
        // shortcut: all of a file in one go, nothing else runs meanwhile;
        // in parts between the calls once files of GiB are common.
        const STEP: usize = BIG_RUN / SECTOR;
        let (from, to, n) = (self.sector(from), self.sector(to), self.sector(n));
        for k in (0..n).step_by(STEP) {
            let s = &mut self.t.run[..(n - k).min(STEP as u64) as usize * SECTOR];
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

    /// A new path must be under /arcane, have a valid name and room in the table.
    fn check_new(&self, path: &str) -> Result<(), Error> {
        self.check_new_name(path)?;
        if self.t.count >= self.max_entries() {
            return Err(Error::TableFull);
        }
        Ok(())
    }

    fn check_new_name(&self, path: &str) -> Result<(), Error> {
        let n = name(path);
        if !(if self.version == 1 { valid_name_v1(n) } else { valid_name(n) }) {
            return Err(Error::BadName);
        }
        if !path.starts_with("/arcane/") {
            return Err(Error::Protected);
        }
        if path.len() > self.max_path() {
            return Err(Error::TooLong);
        }
        Ok(())
    }

    /// True if units `[start, start + n)` are on the disk and used by no
    /// file other than entry `except`.
    fn is_free(&self, start: u32, n: u32, except: usize) -> bool {
        let end = start as u64 + n as u64;
        if end > self.units as u64 || (n > 0 && start < self.first()) {
            return false;
        }
        // The last file that starts before `end` is also the last to end.
        let t = &*self.t;
        let before = t.by_start[..t.extents].partition_point(|&k| (t.entries[k as usize].start as u64) < end);
        let last = (0..before).rev().find(|&k| t.by_start[k] as usize != except);
        n == 0 || last.is_none_or(|k| t.end_of(k) <= start)
    }

    /// Before free sectors are written: a save the disk refused is done.
    fn settle(&mut self) -> Result<(), Error> {
        if self.failed {
            self.save()?;
        }
        Ok(())
    }

    /// First free run of `n` units (0 for an empty file).
    fn alloc(&mut self, n: u32) -> Result<u32, Error> {
        self.settle()?;
        if n == 0 {
            return Ok(0);
        }
        let first = self.first();
        let t = &mut *self.t;
        let mut at = (0..FITS).filter(|&j| run_len(j) <= n).map(|j| t.free_from[j]).fold(first, u32::max) as u64;
        let from = t.by_start[..t.extents].partition_point(|&k| (t.entries[k as usize].start as u64) < at);
        for k in from.saturating_sub(1)..t.extents {
            if t.entries[t.by_start[k] as usize].start as u64 >= at + n as u64 {
                break;
            }
            at = at.max(t.end_of(k) as u64);
        }
        if at + n as u64 > self.units as u64 {
            return Err(Error::DiskFull);
        }
        for j in (0..FITS).filter(|&j| run_len(j) >= n) {
            t.free_from[j] = t.free_from[j].max(at as u32);
        }
        Ok(at as u32)
    }

    /// `n` units in the middle of the largest free run, for a big file
    /// that grows: right after the last file, it would stand in the way of
    /// that one and be copied again soon.
    fn alloc_middle(&self, n: u32) -> Result<u32, Error> {
        if self.units == 0 {
            // A table that could not grow (`grow`).
            return Err(Error::DiskFull);
        }
        let t = &*self.t;
        let mut at = self.first();
        let (mut start, mut len) = (0, 0);
        let files = t.by_start[..t.extents].iter().map(|&k| &t.entries[k as usize]);
        for (s, end) in files.map(|e| (e.start, e.start + e.units(t.unit))).chain([(self.units, self.units)]) {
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

    /// Writes `data` at byte `offset` of the extent starting at unit `start`.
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
            let lba = self.sector(start) + (at / SECTOR) as u64;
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
        self.discard_left();
        Ok(())
    }

    /// Tells the disk which sectors files left, now that its table names
    /// them no more: those no file has.
    ///
    /// shortcut: `DISCARDS` runs and `DISCARD_MOST` sectors a save, so that
    /// deleting a lot holds nothing up; the disk is never told of the others:
    /// tell it of all free sectors now and then when SSDs get slow from it.
    fn discard_left(&mut self) {
        let (first, units, unit) = (self.first(), self.units, self.t.unit);
        let lefts = core::mem::take(&mut self.t.lefts);
        let mut room = DISCARD_MOST / unit;
        let t = &*self.t;
        for &(lo, hi) in &t.left[..lefts] {
            let (mut at, hi) = (lo.max(first), hi.min(units));
            // Another name may have them still.
            let from = t.by_start[..t.extents].partition_point(|&k| t.entries[k as usize].start < at);
            let mut k = from.saturating_sub(1);
            while at < hi && room > 0 {
                let held = k < t.extents;
                let start = if held { t.entries[t.by_start[k] as usize].start.min(hi) } else { hi };
                if start > at {
                    let n = (start - at).min(room);
                    self.disk.discard(at as u64 * unit as u64, n * unit);
                    room -= n;
                }
                at = at.max(if held { t.end_of(k) } else { hi });
                k += 1;
            }
        }
    }

    /// Rewrites the whole table (text, ended by a zero byte).
    fn save_v1(&mut self) -> Result<(), Error> {
        let mut buf = [0u8; SECTOR];
        let mut pos = 0;
        let mut lba = TABLE_START as u64;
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
        for (i, e) in self.t.all().iter().enumerate() {
            table::write_line(e, self.t.path(i), &mut put)?;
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
        for gains in [true, false] {
            if gains && !t.moved {
                continue;
            }
            if t.dirty_count <= DIRTY_LIST {
                for &s in t.dirty_list[..t.dirty_count].iter().filter(|&&s| has(t.gains, s) == gains) {
                    write_slot(disk, t, s)?;
                }
            } else {
                for s in (0..self.table as u16).filter(|&s| has(t.dirty, s) && has(t.gains, s) == gains) {
                    write_slot(disk, t, s)?;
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

/// Writes table sector `s` with its lines.
fn write_slot<D: Disk>(disk: &mut D, t: &Table, s: u16) -> Result<(), Error> {
    let mut buf = [0u8; SECTOR];
    let mut pos = 0;
    let mut at = t.first[s as usize] as usize;
    while at != 0 {
        let i = at - 1;
        let mut put = |bytes: &[u8]| -> Result<(), Error> {
            let to = buf.get_mut(pos..pos + bytes.len()).ok_or(Error::TableFull)?;
            to.copy_from_slice(bytes);
            pos += bytes.len();
            Ok(())
        };
        table::write_line(&t.entries[i], t.path(i), &mut put)?;
        at = t.entries[i].next as usize;
    }
    disk.write((TABLE_START + s as u32) as u64, &buf)
}

/// The first unit after a table of `table` sectors.
fn data_start(table: u32, unit: u32) -> u32 {
    (TABLE_START + table).div_ceil(unit)
}

/// The superblock of a version 2 disk, or of a version 3 one, of `units` of
/// `unit` sectors.
fn super_block(units: u32, table: u32, unit: u32) -> [u8; SECTOR] {
    let mut sb = [0u8; SECTOR];
    let mut n = 0;
    let mut put = |part: &[u8]| {
        sb[n..n + part.len()].copy_from_slice(part);
        n += part.len();
    };
    put(if unit == 1 { b"jfs 2\nsectors " } else { b"jfs 3\nunits " });
    put(table::decimal(units, &mut [0; 10]));
    put(b"\ntable 1 ");
    put(table::decimal(table, &mut [0; 10]));
    put(b"\n");
    if unit > 1 {
        put(b"unit ");
        put(table::decimal(unit, &mut [0; 10]));
        put(b"\n");
    }
    sb
}

/// What a superblock says; version 3 counts as 2, with units.
struct Super {
    version: u8,
    units: u32,
    /// Sectors of the table.
    table: u32,
    unit: u32,
}

/// `jfs <version>\nsectors <n>\ntable 1 <table sectors>\n`, or in version 3
/// `units <n>` and then `unit <sectors>\n`.
fn parse_super(s: &[u8; SECTOR]) -> Option<Super> {
    let version = match s.get(..6)? {
        b"jfs 1\n" => 1,
        b"jfs 2\n" => 2,
        b"jfs 3\n" => 3,
        _ => return None,
    };
    let mut rest = s[6..].strip_prefix(if version == 3 { &b"units "[..] } else { b"sectors " })?;
    let units = number(&mut rest, b'\n')?;
    let mut rest = rest.strip_prefix(b"table 1 ")?;
    let table = number(&mut rest, b'\n')?;
    let unit = match version {
        3 => number(&mut rest.strip_prefix(b"unit ")?, b'\n').filter(|u| u.is_power_of_two() && (8..=MAX_UNIT).contains(u))?,
        _ => 1,
    };
    let ok = match version {
        1 => table == V1_TABLE_SECTORS,
        _ => (1..=MAX_TABLE_SECTORS).contains(&table),
    };
    ok.then_some(Super { version: version.min(2), units, table, unit })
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
