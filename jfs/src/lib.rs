//! jfs — the jiro file system, version 1.
//!
//! 512-byte sectors. Sector 0 is a text superblock, sectors 1-80 a text file
//! table (one line per entry, readable in jyu), then file data: each file
//! takes whole sectors, one after another. `/` is implicit; `/jiro` always
//! exists.
//!
//! A write never overwrites live data: new content goes to a free extent and
//! then the table is rewritten. There is no journal.
#![no_std]

#[cfg(any(test, feature = "std"))]
extern crate std;

#[cfg(any(test, feature = "std"))]
pub mod mem;
mod table;

pub const SECTOR: usize = 512;
pub const TABLE_START: u32 = 1;
pub const TABLE_SECTORS: u32 = 80;
pub const DATA_START: u32 = TABLE_START + TABLE_SECTORS;
pub const MAX_ENTRIES: usize = 256;
pub const MAX_PATH: usize = 128;
pub const MAX_NAME: usize = 40;
pub const DEFAULT_SECTORS: u32 = 32768;
pub const ROOT: &str = "/jiro";

const SUPER: &[u8] = b"jfs 1\nsectors ";
const SUPER_END: &[u8] = b"\ntable 1 80\n";

pub trait Disk {
    fn sectors(&self) -> u32;
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error>;
    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error>;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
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
    start: u32,
    size: u32,
    len: u8,
    path: [u8; MAX_PATH],
}

impl Entry {
    const EMPTY: Entry = Entry { kind: Kind::File, start: 0, size: 0, len: 0, path: [0; MAX_PATH] };

    fn new(kind: Kind, start: u32, size: u32, path: &str) -> Option<Entry> {
        if path.len() > MAX_PATH {
            return None;
        }
        let mut e = Entry { kind, start, size, len: path.len() as u8, path: [0; MAX_PATH] };
        e.path[..path.len()].copy_from_slice(path.as_bytes());
        Some(e)
    }

    fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.len as usize]).unwrap_or("")
    }

    fn sectors(&self) -> u32 {
        match self.kind {
            Kind::File => sectors_for(self.size),
            Kind::Folder => 0,
        }
    }
}

fn sectors_for(bytes: u32) -> u32 {
    bytes.div_ceil(SECTOR as u32)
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

/// Names: 1-40 bytes of printable ASCII, no space or `/`, not `.` or `..`.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_NAME
        && n != "."
        && n != ".."
        && n.bytes().all(|b| (0x21..0x7F).contains(&b) && b != b'/')
}

/// The entries of a volume. Big (about 36 KiB): kiro keeps it in a static.
pub struct Table {
    entries: [Entry; MAX_ENTRIES],
    count: usize,
}

impl Table {
    pub const fn new() -> Table {
        Table { entries: [Entry::EMPTY; MAX_ENTRIES], count: 0 }
    }

    /// Makes an empty table at `t` without one on the stack (a table is
    /// big: kiro keeps some in memory it allocates).
    ///
    /// # Safety
    /// `t` is valid for writes and aligned for a `Table`.
    pub unsafe fn init(t: *mut Table) {
        // SAFETY: the caller's promise; each field is written once.
        unsafe {
            let e = core::ptr::addr_of_mut!((*t).entries) as *mut Entry;
            for i in 0..MAX_ENTRIES {
                e.add(i).write(Entry::EMPTY);
            }
            core::ptr::addr_of_mut!((*t).count).write(0);
        }
    }

    fn all(&self) -> &[Entry] {
        &self.entries[..self.count]
    }

    fn find(&self, path: &str) -> Option<usize> {
        self.all().iter().position(|e| e.path() == path)
    }

    fn push(&mut self, e: Entry) -> Result<(), Error> {
        if self.count == MAX_ENTRIES {
            return Err(Error::TableFull);
        }
        self.entries[self.count] = e;
        self.count += 1;
        Ok(())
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
}

impl<'t, D: Disk> Volume<'t, D> {
    /// Makes an empty jfs on `disk` (only `/jiro`).
    pub fn format(mut disk: D, t: &'t mut Table) -> Result<Self, Error> {
        let sectors = disk.sectors();
        if sectors <= DATA_START {
            return Err(Error::DiskFull);
        }
        let mut sb = [0u8; SECTOR];
        let mut n = 0;
        for part in [SUPER, table_number(sectors, &mut [0; 10]), SUPER_END] {
            sb[n..n + part.len()].copy_from_slice(part);
            n += part.len();
        }
        disk.write(0, &sb)?;
        t.count = 0;
        t.push(Entry::new(Kind::Folder, 0, 0, ROOT).unwrap())?;
        let mut v = Volume { disk, t, sectors };
        v.save()?;
        Ok(v)
    }

    /// Reads the superblock and the table of `disk`.
    pub fn mount(mut disk: D, t: &'t mut Table) -> Result<Self, Error> {
        let mut buf = [0u8; SECTOR];
        disk.read(0, &mut buf)?;
        let sectors = parse_super(&buf).ok_or(Error::NotJfs)?;
        if sectors > disk.sectors() || sectors <= DATA_START {
            return Err(Error::NotJfs);
        }
        t.count = 0;
        let mut line = [0u8; table::MAX_LINE];
        let mut len = 0;
        'sectors: for lba in TABLE_START..DATA_START {
            disk.read(lba, &mut buf)?;
            for &b in buf.iter() {
                match b {
                    0 if len == 0 => break 'sectors,
                    0 => return Err(Error::BadTable),
                    b'\n' => {
                        t.push(table::parse_line(&line[..len])?).map_err(|_| Error::BadTable)?;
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
        let v = Volume { disk, t, sectors };
        v.check()?;
        Ok(v)
    }

    /// Every path is valid and unique, has a folder as parent, and every
    /// file lies in the data area.
    fn check(&self) -> Result<(), Error> {
        let all = self.t.all();
        if all.first().map(|e| e.path()) != Some(ROOT) || all[0].kind != Kind::Folder {
            return Err(Error::BadTable);
        }
        for (i, e) in all.iter().enumerate() {
            let p = e.path();
            let well_formed = p.starts_with(ROOT)
                && (p == ROOT || p.as_bytes()[ROOT.len()] == b'/')
                && p[1..].split('/').all(valid_name);
            if !well_formed || all[..i].iter().any(|o| o.path() == p) {
                return Err(Error::BadTable);
            }
            if p != ROOT && !matches!(self.t.find(parent(p)).map(|j| all[j].kind), Some(Kind::Folder)) {
                return Err(Error::BadTable);
            }
            // An empty file or a folder owns no sectors and says start 0; a
            // file's sectors lie in the data area and are its alone.
            let secs = e.sectors();
            if secs == 0 && e.start != 0 {
                return Err(Error::BadTable);
            }
            if secs > 0 && (e.start < DATA_START || e.start as u64 + secs as u64 > self.sectors as u64) {
                return Err(Error::BadTable);
            }
            let (s, end) = (e.start as u64, e.start as u64 + secs as u64);
            let overlaps = all[..i].iter().any(|o| {
                let os = o.start as u64;
                secs > 0 && o.sectors() > 0 && s < os + o.sectors() as u64 && os < end
            });
            if overlaps {
                return Err(Error::BadTable);
            }
        }
        Ok(())
    }

    pub fn disk(&mut self) -> &mut D {
        &mut self.disk
    }

    pub fn info(&self, path: &str) -> Result<Info, Error> {
        if path == "/" {
            return Ok(Info { kind: Kind::Folder, size: 0 });
        }
        let i = self.lookup(path)?;
        let e = &self.t.entries[i];
        Ok(Info { kind: e.kind, size: e.size })
    }

    /// Calls `f(name, kind)` for each entry of `folder`, in creation order.
    pub fn list(&self, folder: &str, mut f: impl FnMut(&str, Kind)) -> Result<(), Error> {
        if self.info(folder)?.kind != Kind::Folder {
            return Err(Error::NotAFolder);
        }
        for e in self.t.all() {
            if parent(e.path()) == folder && e.path() != "/" {
                f(name(e.path()), e.kind);
            }
        }
        Ok(())
    }

    /// Names in `folder` as `&str`s borrowed from the volume, for completion.
    pub fn names<'a>(&'a self, folder: &str, out: &mut [(&'a str, Kind)]) -> Result<usize, Error> {
        if self.info(folder)?.kind != Kind::Folder {
            return Err(Error::NotAFolder);
        }
        let mut n = 0;
        for e in self.t.all() {
            if n < out.len() && parent(e.path()) == folder {
                out[n] = (name(e.path()), e.kind);
                n += 1;
            }
        }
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
            self.disk.read(e.start + (at / SECTOR) as u32, &mut sector)?;
            let within = at % SECTOR;
            let k = (SECTOR - within).min(n - done);
            buf[done..done + k].copy_from_slice(&sector[within..within + k]);
            done += k;
        }
        Ok(n)
    }

    /// Checks the volume: the table again (as at mount), then every sector
    /// of every file, read from the disk. `bad(path)` is called for each
    /// file that cannot be read whole.
    pub fn scan(&mut self, mut bad: impl FnMut(&str)) -> Result<Scan, Error> {
        self.check()?;
        let mut scan = Scan { files: 0, folders: 0, sectors: DATA_START, unreadable: 0 };
        let mut buf = [0u8; SECTOR];
        for lba in 0..DATA_START {
            self.disk.read(lba, &mut buf)?;
        }
        for i in 0..self.t.count {
            let e = self.t.entries[i];
            if e.kind == Kind::Folder {
                scan.folders += 1;
                continue;
            }
            scan.files += 1;
            let secs = e.sectors();
            if (0..secs).any(|k| self.disk.read(e.start + k, &mut buf).is_err()) {
                scan.unreadable += 1;
                bad(e.path());
            }
            scan.sectors += secs;
        }
        Ok(scan)
    }

    pub fn usage(&self) -> Usage {
        let all = self.t.all();
        Usage {
            sectors: self.sectors,
            used: (DATA_START as u64 + all.iter().map(|e| e.sectors() as u64).sum::<u64>())
                .min(self.sectors as u64) as u32,
            files: all.iter().filter(|e| e.kind == Kind::File).count() as u32,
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
        let start = self.alloc(sectors_for(size), None)?;
        self.write_at(start, 0, data)?;
        match found {
            Some(i) => {
                self.t.entries[i].start = start;
                self.t.entries[i].size = size;
            }
            None => self.t.push(Entry::new(Kind::File, start, size, path).ok_or(Error::TooLong)?)?,
        }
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
        let start = self.alloc(sectors_for(size), None)?;
        self.t.push(Entry::new(Kind::File, start, size, path).ok_or(Error::TooLong)?)?;
        self.save()
    }

    /// Writes `data` at `offset` of the file `path`, inside its size. The
    /// table does not change.
    pub fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), Error> {
        let e = self.t.entries[self.lookup(path)?];
        if e.kind == Kind::Folder {
            return Err(Error::IsAFolder);
        }
        if offset as u64 + data.len() as u64 > e.size as u64 {
            return Err(Error::TooLong);
        }
        self.write_at(e.start, offset, data)
    }

    /// Adds `data` at the end of a file (made if missing).
    pub fn append(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let Some(i) = self.find_existing(path)? else { return self.write(path, data) };
        let e = self.t.entries[i];
        if e.kind == Kind::Folder {
            return Err(Error::IsAFolder);
        }
        let new_size = u32::try_from(e.size as u64 + data.len() as u64).map_err(|_| Error::DiskFull)?;
        let (old_secs, new_secs) = (e.sectors(), sectors_for(new_size));
        let in_place = e.start != 0 && self.is_free(e.start + old_secs, new_secs - old_secs, Some(i));
        let start = if in_place {
            e.start
        } else {
            let to = self.alloc(new_secs, None)?;
            let mut s = [0u8; SECTOR];
            for k in 0..old_secs {
                self.disk.read(e.start + k, &mut s)?;
                self.disk.write(to + k, &s)?;
            }
            to
        };
        self.write_at(start, e.size, data)?;
        self.t.entries[i].start = start;
        self.t.entries[i].size = new_size;
        self.save()
    }

    pub fn make_folder(&mut self, path: &str) -> Result<(), Error> {
        if self.find_existing(path)?.is_some() {
            return Err(Error::Exists);
        }
        self.check_new(path)?;
        self.t.push(Entry::new(Kind::Folder, 0, 0, path).ok_or(Error::TooLong)?)?;
        self.save()
    }

    /// Deletes a file or an empty folder.
    pub fn delete(&mut self, path: &str) -> Result<(), Error> {
        if path == "/" || path == ROOT {
            return Err(Error::Protected);
        }
        let i = self.lookup(path)?;
        if self.t.all().iter().any(|e| parent(e.path()) == path) {
            return Err(Error::NotEmpty);
        }
        self.t.entries.copy_within(i + 1..self.t.count, i);
        self.t.count -= 1;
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
        if to.len() > from.len() && to.starts_with(from) && to.as_bytes()[from.len()] == b'/' {
            return Err(Error::IntoItself);
        }
        self.check_new(to)?;
        let moves = |e: &Entry| {
            let p = e.path();
            p == from || (p.starts_with(from) && p.as_bytes()[from.len()] == b'/')
        };
        let count = self.t.count;
        for e in &self.t.entries[..count] {
            if moves(e) && e.path().len() - from.len() + to.len() > MAX_PATH {
                return Err(Error::TooLong);
            }
        }
        for k in 0..count {
            let e = self.t.entries[k];
            if moves(&e) {
                let rest = &e.path()[from.len()..];
                let mut buf = [0u8; MAX_PATH];
                buf[..to.len()].copy_from_slice(to.as_bytes());
                buf[to.len()..to.len() + rest.len()].copy_from_slice(rest.as_bytes());
                let len = to.len() + rest.len();
                self.t.entries[k].path = buf;
                self.t.entries[k].len = len as u8;
            }
        }
        self.save()
    }

    // ---- inside ----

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
        if !valid_name(name(path)) {
            return Err(Error::BadName);
        }
        if !path.starts_with("/jiro/") {
            return Err(Error::Protected);
        }
        if path.len() > MAX_PATH {
            return Err(Error::TooLong);
        }
        if self.t.count == MAX_ENTRIES {
            return Err(Error::TableFull);
        }
        Ok(())
    }

    /// True if sectors `[start, start + n)` are on the disk and used by no
    /// file other than `except`.
    fn is_free(&self, start: u32, n: u32, except: Option<usize>) -> bool {
        let end = start as u64 + n as u64;
        if end > self.sectors as u64 || (n > 0 && start < DATA_START) {
            return false;
        }
        self.t.all().iter().enumerate().all(|(k, e)| {
            let (s, len) = (e.start as u64, e.sectors() as u64);
            Some(k) == except || len == 0 || n == 0 || s + len <= start as u64 || end <= s
        })
    }

    /// First free run of `n` sectors (0 for an empty file).
    fn alloc(&self, n: u32, except: Option<usize>) -> Result<u32, Error> {
        if n == 0 {
            return Ok(0);
        }
        let mut ext = [(0u32, 0u32); MAX_ENTRIES];
        let mut m = 0;
        for (k, e) in self.t.all().iter().enumerate() {
            if Some(k) != except && e.sectors() > 0 {
                ext[m] = (e.start, e.sectors());
                m += 1;
            }
        }
        let ext = &mut ext[..m];
        // Insertion sort: at most 256 extents, and much smaller code than
        // the standard sort (kiro must fit in 64 KiB).
        for i in 1..ext.len() {
            let mut j = i;
            while j > 0 && ext[j - 1] > ext[j] {
                ext.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut at = DATA_START as u64;
        for &(s, len) in ext.iter() {
            if s as u64 >= at + n as u64 {
                return Ok(at as u32);
            }
            at = at.max(s as u64 + len as u64);
        }
        if at + n as u64 <= self.sectors as u64 {
            Ok(at as u32)
        } else {
            Err(Error::DiskFull)
        }
    }

    /// Writes `data` at byte `offset` of the extent starting at `start`.
    fn write_at(&mut self, start: u32, offset: u32, data: &[u8]) -> Result<(), Error> {
        let mut sector = [0u8; SECTOR];
        let mut done = 0;
        while done < data.len() {
            let at = offset as usize + done;
            let lba = start + (at / SECTOR) as u32;
            let within = at % SECTOR;
            let k = (SECTOR - within).min(data.len() - done);
            if within != 0 || k != SECTOR {
                if within != 0 {
                    self.disk.read(lba, &mut sector)?;
                } else {
                    sector = [0; SECTOR];
                }
            }
            sector[within..within + k].copy_from_slice(&data[done..done + k]);
            self.disk.write(lba, &sector)?;
            done += k;
        }
        Ok(())
    }

    /// Rewrites the table (text, ended by a zero byte) and flushes the disk.
    fn save(&mut self) -> Result<(), Error> {
        let mut buf = [0u8; SECTOR];
        let mut pos = 0;
        let mut lba = TABLE_START;
        let disk = &mut self.disk;
        let mut put = |bytes: &[u8]| -> Result<(), Error> {
            for &b in bytes {
                buf[pos] = b;
                pos += 1;
                if pos == SECTOR {
                    if lba + 1 >= DATA_START {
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
        disk.write(lba, &buf)?;
        disk.flush()
    }
}

fn table_number(n: u32, buf: &mut [u8; 10]) -> &[u8] {
    let mut i = buf.len();
    let mut n = n;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &buf[i..];
        }
    }
}

fn parse_super(s: &[u8; SECTOR]) -> Option<u32> {
    let rest = s.strip_prefix(SUPER)?;
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 10 || !rest[digits..].starts_with(SUPER_END) {
        return None;
    }
    core::str::from_utf8(&rest[..digits]).ok()?.parse().ok()
}

#[cfg(test)]
mod tests;
