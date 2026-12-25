//! Writing to a FAT volume: files made, replaced, added to and changed in
//! place, folders made, things deleted and renamed. Both FATs are kept
//! the same. A change writes the data first, then the FAT, then the
//! folder entry, and frees what is no longer used last, so that a stick
//! taken out in the middle loses at worst some free space (which a check
//! of the stick finds), never another file's data. FAT32's FSInfo counts
//! are marked unknown at the first change, as they then go out of date.

use super::*;

/// A FAT date and time, as entries hold them (2 s steps, from 1980).
pub fn date_time(year: u32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> (u16, u16) {
    let y = year.clamp(1980, 2107) - 1980;
    let date = (y << 9 | month.clamp(1, 12) << 5 | day.clamp(1, 31)) as u16;
    let time = (hour.min(23) << 11 | min.min(59) << 5 | (sec.min(59) / 2)) as u16;
    (date, time)
}

/// A change, by path from the volume's root.
#[derive(Clone, Copy, Debug)]
pub enum Change<'a> {
    /// Makes or replaces a file.
    Write(&'a str, &'a [u8]),
    /// Adds at the end of a file (made if missing).
    Append(&'a str, &'a [u8]),
    /// Writes inside a file.
    Put(&'a str, u32, &'a [u8]),
    Folder(&'a str),
    /// Deletes a file or an empty folder.
    Delete(&'a str),
    Rename(&'a str, &'a str),
}

impl<'a> Change<'a> {
    /// The path changed (for a rename, the one renamed).
    pub fn path(&self) -> &'a str {
        match *self {
            Change::Write(p, _) | Change::Append(p, _) | Change::Put(p, ..) | Change::Folder(p) | Change::Delete(p) | Change::Rename(p, _) => p,
        }
    }
}

pub(super) const ATTR_FOLDER: u8 = 0x10;
pub(super) const ATTR_FILE: u8 = 0x20;
/// Characters a long name may not hold (and none below a space).
const NOT_IN_NAMES: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
/// Short names tried for one long name ("NAME~1" to "NAME~99").
const ALIASES: u32 = 99;

/// Whether FAT can hold `name` as a long name.
pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && !name.ends_with(['.', ' '])
        && name.encode_utf16().count() <= 255
        // U+FFFF ends a long name on the stick: it would be cut there.
        && !name.chars().any(|c| (c as u32) < 0x20 || c == '\u{FFFF}' || NOT_IN_NAMES.contains(&c))
}

/// Characters a short name may hold, but letters and digits.
fn short_char(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit() || b"!#$%&'()-@^_`{}~".contains(&b)
}

/// `name` as an 8.3 name, if it is one, with the flags that say its base
/// or extension is all small letters (as Windows and Linux write them).
fn exact_short(name: &str) -> Option<([u8; 11], u8)> {
    let (base, ext) = match name.split_once('.') {
        Some((b, e)) => (b, e),
        None => (name, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || (name.contains('.') && ext.is_empty()) {
        return None;
    }
    let mut out = [b' '; 11];
    let mut flags = 0;
    for (part, at, flag) in [(base, 0, 0x08), (ext, 8, 0x10)] {
        let lower = part.bytes().any(|b| b.is_ascii_lowercase());
        let upper = part.bytes().any(|b| b.is_ascii_uppercase());
        if lower && upper {
            return None;
        }
        for (i, b) in part.bytes().enumerate() {
            let b = b.to_ascii_uppercase();
            if !short_char(b) {
                return None;
            }
            out[at + i] = b;
        }
        if lower {
            flags |= flag;
        }
    }
    if out[0] == 0xE5 {
        return None;
    }
    Some((out, flags))
}

/// The short name for long name `name` with tail `~n`.
fn alias(name: &str, n: u32) -> [u8; 11] {
    let mut out = [b' '; 11];
    let (base, ext) = match name.rsplit_once('.') {
        Some((b, e)) if !b.is_empty() => (b, e),
        _ => (name, ""),
    };
    let clean = |b: u8| {
        let b = b.to_ascii_uppercase();
        if short_char(b) {
            Some(b)
        } else if b == b' ' || b == b'.' {
            None
        } else {
            Some(b'_')
        }
    };
    let mut tail = [0u8; 8];
    let mut t = 0;
    let mut digits = [0u8; 10];
    let mut k = digits.len();
    let mut m = n;
    loop {
        k -= 1;
        digits[k] = b'0' + (m % 10) as u8;
        m /= 10;
        if m == 0 {
            break;
        }
    }
    tail[t] = b'~';
    t += 1;
    for &d in &digits[k..] {
        tail[t] = d;
        t += 1;
    }
    let room = 8 - t;
    let mut i = 0;
    for b in base.bytes().filter_map(clean).take(room) {
        out[i] = b;
        i += 1;
    }
    if i == 0 {
        out[0] = b'_';
        i = 1;
    }
    out[i..i + t].copy_from_slice(&tail[..t]);
    for (j, b) in ext.bytes().filter_map(clean).take(3).enumerate() {
        out[8 + j] = b;
    }
    out
}

/// The checksum of short name `s`, which its long name's entries hold.
fn checksum(s: &[u8; 11]) -> u8 {
    s.iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// The long name entries of `name` for short name `short`, last part
/// first (as they lie in the folder): how many.
fn long_entries(name: &str, short: &[u8; 11], out: &mut [[u8; 32]; SLOTS_MAX]) -> usize {
    let mut units = [0xFFFFu16; 260];
    let mut len = 0;
    for u in name.encode_utf16() {
        units[len] = u;
        len += 1;
    }
    if len % 13 != 0 {
        units[len] = 0;
    }
    let parts = len.div_ceil(13);
    let sum = checksum(short);
    for p in 0..parts {
        let ord = (p + 1) as u8 | if p + 1 == parts { 0x40 } else { 0 };
        let e = &mut out[parts - 1 - p];
        *e = [0; 32];
        e[0] = ord;
        e[11] = 0x0F;
        e[13] = sum;
        let mut k = p * 13;
        for (off, n) in [(1, 5), (14, 6), (28, 2)] {
            for j in 0..n {
                e[off + 2 * j..off + 2 * j + 2].copy_from_slice(&units[k].to_le_bytes());
                k += 1;
            }
        }
    }
    parts
}

pub(super) fn put16(e: &mut [u8], at: usize, v: u32) {
    e[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
}

pub(super) fn put32(e: &mut [u8], at: usize, v: u32) {
    e[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

impl<S: Sectors> Fat<S> {
    /// The date and time new and changed entries get.
    pub fn set_time(&mut self, stamp: (u16, u16)) {
        self.stamp = stamp;
    }

    pub fn change(&mut self, c: Change) -> Result<(), Error> {
        // What was found or read before may no longer be so.
        self.last_len = None;
        self.cursor = None;
        self.tell()?;
        // Where the last file added to ends, kept only from one addition
        // to the next.
        let tail = self.tail.take();
        let r = match c {
            Change::Write(p, data) => self.write(p, data),
            Change::Append(p, data) => self.append(p, data, tail),
            Change::Put(p, at, data) => self.put(p, at, data),
            Change::Folder(p) => self.make_folder(p),
            Change::Delete(p) => self.delete(p),
            Change::Rename(from, to) => self.rename(from, to),
        };
        self.last_len = None;
        self.cursor = None;
        r
    }

    /// Free clusters, for the tests.
    #[cfg(test)]
    pub(super) fn free_count(&mut self) -> u32 {
        (2..self.l.clusters + 2).filter(|&c| self.value(c) == Ok(0)).count() as u32
    }

    /// Marks FSInfo's free count unknown, and looks for free clusters from
    /// where it says to, once.
    fn tell(&mut self) -> Result<(), Error> {
        let Some(lba) = self.l.fsinfo.filter(|_| !self.told) else { return Ok(()) };
        self.told = true;
        let mut s = [0; SECTOR];
        self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
        if u32_at(&s, 0) != 0x4161_5252 || u32_at(&s, 484) != 0x6141_7272 {
            return Ok(());
        }
        // The next free cluster is only where to start, and stays: from the
        // start of a large, full stick the search takes too long.
        let hint = u32_at(&s, 492);
        if self.l.valid(hint) {
            self.hint = hint;
        }
        put32(&mut s, 488, u32::MAX);
        self.disk.write(lba, &s).map_err(|_| Error::Io)
    }

    /// Changes sector `lba` with `f`.
    fn edit(&mut self, lba: u64, f: impl FnOnce(&mut [u8; SECTOR])) -> Result<(), Error> {
        let mut s = [0; SECTOR];
        self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
        f(&mut s);
        self.disk.write(lba, &s).map_err(|_| Error::Io)
    }

    /// FAT entry `c`: its sector in the first FAT and its offset, loaded.
    fn load(&mut self, c: u32) -> Result<(u32, usize), Error> {
        if !self.l.valid(c) {
            return Err(Error::Broken);
        }
        let per = if self.l.kind == Kind::Fat16 { 2 } else { 4 };
        let at = c as u64 * per;
        let rel = (at / SECTOR as u64) as u32;
        let lba = self.l.fat + rel as u64;
        if self.cached != Some(lba) {
            self.cached = None;
            self.disk.read(lba, &mut self.cache).map_err(|_| Error::Io)?;
            self.cached = Some(lba);
        }
        Ok((rel, (at % SECTOR as u64) as usize))
    }

    /// Entries in a sector of the FAT.
    fn per_sector(&self) -> u32 {
        if self.l.kind == Kind::Fat16 { 256 } else { 128 }
    }

    /// What FAT entry `c` holds, as is.
    pub(super) fn value(&mut self, c: u32) -> Result<u32, Error> {
        let (_, o) = self.load(c)?;
        Ok(match self.l.kind {
            Kind::Fat16 => u16_at(&self.cache, o),
            Kind::Fat32 => u32_at(&self.cache, o) & 0x0FFF_FFFF,
        })
    }

    /// Sets FAT entry `c` to `v`, in every FAT.
    fn set(&mut self, c: u32, v: u32) -> Result<(), Error> {
        let rel = self.poke(c, v)?;
        self.store(rel)
    }

    /// Sets FAT entry `c` to `v` in `cache` only: `store` must write the
    /// sector returned before another is loaded.
    fn poke(&mut self, c: u32, v: u32) -> Result<u32, Error> {
        let (rel, o) = self.load(c)?;
        match self.l.kind {
            Kind::Fat16 => put16(&mut self.cache, o, v),
            Kind::Fat32 => {
                let keep = u32_at(&self.cache, o) & 0xF000_0000;
                put32(&mut self.cache, o, keep | (v & 0x0FFF_FFFF));
            }
        }
        Ok(rel)
    }

    /// Writes `cache`, sector `rel` of a FAT, to every FAT.
    fn store(&mut self, rel: u32) -> Result<(), Error> {
        for i in 0..self.l.fats {
            let lba = self.l.fat + i as u64 * self.l.fat_size as u64 + rel as u64;
            if self.disk.write(lba, &self.cache).is_err() {
                self.cached = None;
                return Err(Error::Io);
            }
        }
        Ok(())
    }

    fn end(&self) -> u32 {
        match self.l.kind {
            Kind::Fat16 => 0xFFFF,
            Kind::Fat32 => 0x0FFF_FFFF,
        }
    }

    /// A free cluster, now the end of a chain of one.
    fn alloc(&mut self) -> Result<u32, Error> {
        self.alloc_run(1).map(|(c, _)| c)
    }

    /// Free clusters one after the other, `most` at most, now a chain: the
    /// first, and how many. (Those whose entries share a FAT sector, which
    /// is then written once.)
    fn alloc_run(&mut self, most: u32) -> Result<(u32, u32), Error> {
        let n = self.l.clusters;
        let start = if self.l.valid(self.hint) { self.hint - 2 } else { 0 };
        for i in 0..n {
            let c = 2 + (start + i) % n;
            // The next try goes on from here: one look may not be enough
            // for the whole FAT.
            if self.value(c).inspect_err(|_| self.hint = c)? != 0 {
                continue;
            }
            let per = self.per_sector();
            let mut k = 1;
            while k < most && !(c + k).is_multiple_of(per) && self.l.valid(c + k) && self.value(c + k)? == 0 {
                k += 1;
            }
            for j in c..c + k - 1 {
                self.poke(j, j + 1)?;
            }
            self.set(c + k - 1, self.end())?;
            self.hint = c + k;
            return Ok((c, k));
        }
        Err(Error::Full)
    }

    /// Frees the chain from `first`, as far as it goes as a chain, and
    /// `most` clusters at most.
    fn free_chain(&mut self, first: u32, most: u32) -> Result<(), Error> {
        // Also after a change that failed for its time.
        self.disk.renew();
        let per = self.per_sector();
        let mut c = first;
        // The FAT sector whose freed entries are not written yet.
        let mut held: Option<u32> = None;
        for _ in 0..most.min(self.l.clusters) {
            if !self.l.valid(c) {
                break;
            }
            if let Some(rel) = held.filter(|&rel| rel != c / per) {
                held = None;
                self.store(rel)?;
            }
            let v = self.value(c)?;
            if v == 0 {
                break;
            }
            held = Some(self.poke(c, 0)?);
            if !self.l.valid(v) || v == c {
                break;
            }
            c = v;
        }
        held.map_or(Ok(()), |rel| self.store(rel))
    }

    /// The first sector of cluster `c`, which must be on the volume.
    fn at(&self, c: u32) -> Result<u64, Error> {
        if !self.l.valid(c) {
            return Err(Error::Broken);
        }
        Ok(self.l.sector(c))
    }

    /// Checks file `e`'s chain before it is changed: that each of its
    /// clusters is on the volume and used, as many as its size needs, so
    /// that none is given out again while it still holds the file. Its
    /// last cluster and how many it has (0 for an empty file).
    fn file_chain(&mut self, e: Entry) -> Result<(u32, u32), Error> {
        if e.cluster == 0 {
            return if e.size == 0 { Ok((0, 0)) } else { Err(Error::Broken) };
        }
        if !self.l.valid(e.cluster) || (self.l.kind == Kind::Fat32 && e.cluster == self.l.root_cluster) {
            return Err(Error::Broken);
        }
        let count = e.size.div_ceil(self.cluster_bytes()).max(1);
        let mut last = e.cluster;
        for _ in 1..count {
            last = self.next(last)?.ok_or(Error::Broken)?;
        }
        if self.value(last)? == 0 {
            return Err(Error::Broken);
        }
        Ok((last, count))
    }

    /// Checks folder `e` before it is changed: on the volume, not the root.
    fn folder_ok(&self, e: Entry) -> Result<(), Error> {
        if !self.l.valid(e.cluster) || (self.l.kind == Kind::Fat32 && e.cluster == self.l.root_cluster) {
            return Err(Error::Broken);
        }
        Ok(())
    }

    fn cluster_bytes(&self) -> u32 {
        self.l.spc * SECTOR as u32
    }

    /// Writes `data` into a new chain, linked after `after` if given: its
    /// first and last clusters (0 for no data). Nothing is kept if it
    /// fails.
    fn write_chain(&mut self, data: &[u8], after: Option<u32>) -> Result<(u32, u32), Error> {
        if data.is_empty() {
            return Ok((0, 0));
        }
        let mut first = 0;
        let mut prev = 0;
        let r = self.fill_chain(data, &mut first, &mut prev);
        if let Err(e) = r {
            if first != 0 {
                let _ = self.free_chain(first, u32::MAX);
            }
            return Err(e);
        }
        if let Some(last) = after {
            if let Err(e) = self.set(last, first) {
                self.cut(last, first);
                return Err(e);
            }
        }
        Ok((first, prev))
    }

    /// Takes back what was linked after `last`, from `first` on. Clusters
    /// the chain may still name are never given out again.
    fn cut(&mut self, last: u32, first: u32) {
        self.disk.renew();
        if self.set(last, self.end()).is_ok() {
            let _ = self.free_chain(first, u32::MAX);
        }
    }

    fn fill_chain(&mut self, data: &[u8], first: &mut u32, prev: &mut u32) -> Result<(), Error> {
        let bytes = self.cluster_bytes() as usize;
        let mut rest = data;
        while !rest.is_empty() {
            let (c, n) = self.alloc_run(rest.len().div_ceil(bytes) as u32)?;
            if *prev == 0 {
                *first = c;
            } else if let Err(e) = self.set(*prev, c) {
                // `prev` may name them already, in one of the FATs.
                self.disk.renew();
                if self.set(*prev, self.end()).is_ok() {
                    let _ = self.free_chain(c, n);
                }
                return Err(e);
            }
            *prev = c + n - 1;
            let lba = self.at(c)?;
            let (now, after) = rest.split_at(rest.len().min(n as usize * bytes));
            let (whole, part) = now.split_at(now.len() / SECTOR * SECTOR);
            if !whole.is_empty() {
                self.disk.write(lba, whole).map_err(|_| Error::Io)?;
            }
            if !part.is_empty() {
                let mut s = [0; SECTOR];
                s[..part.len()].copy_from_slice(part);
                self.disk.write(lba + (whole.len() / SECTOR) as u64, &s).map_err(|_| Error::Io)?;
            }
            rest = after;
        }
        Ok(())
    }

    fn zero_cluster(&mut self, c: u32) -> Result<(), Error> {
        let lba = self.at(c)?;
        for k in 0..self.l.spc {
            self.disk.write(lba + k as u64, &[0; SECTOR]).map_err(|_| Error::Io)?;
        }
        Ok(())
    }

    /// The folder holding `path`, and the name in it.
    fn split<'p>(&mut self, path: &'p str) -> Result<(Entry, &'p str), Error> {
        let path = path.trim_matches('/');
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.is_empty() {
            return Err(Error::BadName);
        }
        let dir = self.find(parent)?;
        if !dir.folder {
            return Err(Error::NotAFolder);
        }
        Ok((dir, name))
    }

    /// `name` in folder `dir`: what it is and where its entries are.
    pub(super) fn locate(&mut self, dir: Entry, name: &str) -> Result<Option<(Entry, [Slot; SLOTS_MAX], usize)>, Error> {
        let mut found = None;
        self.walk(dir, &mut |n, e, slots| {
            if n.eq_ignore_ascii_case(name) {
                let mut at = [Slot { lba: 0, off: 0 }; SLOTS_MAX];
                at[..slots.len()].copy_from_slice(slots);
                found = Some((e, at, slots.len()));
                return false;
            }
            true
        })?;
        Ok(found)
    }

    /// Whether short name `s` is taken in folder `dir`.
    fn short_taken(&mut self, dir: Entry, s: &[u8; 11]) -> Result<bool, Error> {
        let mut taken = false;
        self.slots(dir, &mut |_, raw| {
            if raw[0] != 0 && raw[0] != 0xE5 && raw[11] & 0x3F != 0x0F && raw[..11] == s[..] {
                taken = true;
                return false;
            }
            true
        })?;
        Ok(taken)
    }

    /// Calls `f(slot, entry)` for every entry of folder `dir`, used or not,
    /// until it says to stop; the last cluster of the folder (0 for
    /// FAT16's root).
    fn slots(&mut self, dir: Entry, f: &mut dyn FnMut(Slot, &[u8]) -> bool) -> Result<u32, Error> {
        let mut s = [0u8; SECTOR];
        let mut stop = false;
        self.sectors(dir, &mut |disk, lba| {
            disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            for (i, raw) in s.chunks_exact(32).enumerate() {
                if !f(Slot { lba, off: (i * 32) as u16 }, raw) {
                    stop = true;
                    return Ok(false);
                }
            }
            Ok(true)
        })?;
        if stop || (dir.cluster == 0 && self.l.kind == Kind::Fat16) {
            return Ok(0);
        }
        // The last cluster, for a folder that needs more room.
        let mut c = if dir.cluster == 0 { self.l.root_cluster } else { dir.cluster };
        for _ in 0..self.l.clusters {
            match self.next(c)? {
                Some(n) => c = n,
                None => return Ok(c),
            }
        }
        Err(Error::Broken)
    }

    /// `n` free entries in a row in folder `dir`, the folder grown if it
    /// must be; and, when they take the folder's end mark, the entry after
    /// them, which must be made its end. (Everything after the end mark
    /// is free, whatever it holds: readers stop there.)
    fn room(&mut self, dir: Entry, n: usize) -> Result<([Slot; SLOTS_MAX], Option<Slot>), Error> {
        let mut run = [Slot { lba: 0, off: 0 }; SLOTS_MAX];
        let mut k = 0;
        let mut ended = false;
        let mut after = None;
        let last = self.slots(dir, &mut |slot, raw| {
            if k == n {
                after = Some(slot);
                return false;
            }
            ended |= raw[0] == 0;
            if ended || raw[0] == 0xE5 {
                run[k] = slot;
                k += 1;
            } else {
                k = 0;
            }
            k < n || ended
        })?;
        if k == n {
            return Ok((run, after));
        }
        while k < n {
            if last == 0 {
                return Err(Error::Full);
            }
            // Past FAT's own limit for a folder: full.
            let mut size = 0u32;
            self.sectors(dir, &mut |_, _| {
                size += SECTOR as u32;
                Ok(true)
            })?;
            if size + self.cluster_bytes() > FOLDER_MAX {
                return Err(Error::Full);
            }
            let c = self.alloc()?;
            if let Err(e) = self.zero_cluster(c).and_then(|_| self.set(last, c)) {
                let _ = self.set(c, 0);
                return Err(e);
            }
            let first = self.at(c)?;
            'fill: for lba in first..first + self.l.spc as u64 {
                for i in 0..SECTOR / 32 {
                    run[k] = Slot { lba, off: (i * 32) as u16 };
                    k += 1;
                    if k == n {
                        break 'fill;
                    }
                }
            }
            if k < n {
                return self.room(dir, n);
            }
        }
        // The rest of a new cluster is zeros: its end.
        Ok((run, None))
    }

    /// A short entry: `attr`, first cluster, size, made now.
    fn fresh(&self, attr: u8, cluster: u32, size: u32) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[11] = attr;
        let (date, time) = self.stamp;
        put16(&mut e, 14, time as u32);
        put16(&mut e, 16, date as u32);
        put16(&mut e, 18, date as u32);
        put16(&mut e, 22, time as u32);
        put16(&mut e, 24, date as u32);
        Self::point(&mut e, cluster, size);
        e
    }

    fn point(e: &mut [u8], cluster: u32, size: u32) {
        put16(e, 20, cluster >> 16);
        put16(e, 26, cluster & 0xFFFF);
        put32(e, 28, size);
    }

    /// Adds `name` to folder `dir` with short entry `entry` (its name
    /// filled in here).
    fn add(&mut self, dir: Entry, name: &str, mut entry: [u8; 32]) -> Result<(), Error> {
        if !valid_name(name) {
            return Err(Error::BadName);
        }
        let mut longs = [[0u8; 32]; SLOTS_MAX];
        let short = match exact_short(name) {
            Some((s, flags)) if !self.short_taken(dir, &s)? => {
                entry[12] = flags;
                s
            }
            _ => {
                let mut found = None;
                for n in 1..=ALIASES {
                    let s = alias(name, n);
                    if !self.short_taken(dir, &s)? {
                        found = Some(s);
                        break;
                    }
                }
                found.ok_or(Error::Full)?
            }
        };
        entry[..11].copy_from_slice(&short);
        let parts = if exact_short(name).is_some_and(|(s, _)| s == short) { 0 } else { long_entries(name, &short, &mut longs) };
        let (slots, after) = self.room(dir, parts + 1)?;
        if let Some(a) = after {
            self.edit(a.lba, |s| s[a.off as usize] = 0)?;
        }
        for (i, slot) in slots[..parts].iter().enumerate() {
            let e = longs[i];
            self.edit(slot.lba, |s| s[slot.off as usize..slot.off as usize + 32].copy_from_slice(&e))?;
        }
        let slot = slots[parts];
        self.edit(slot.lba, |s| s[slot.off as usize..slot.off as usize + 32].copy_from_slice(&entry))
    }

    /// Points the entry at `slot` to `cluster` and `size`, changed now.
    fn repoint(&mut self, slot: Slot, cluster: u32, size: u32) -> Result<(), Error> {
        let (date, time) = self.stamp;
        self.edit(slot.lba, |s| {
            let e = &mut s[slot.off as usize..slot.off as usize + 32];
            Self::point(e, cluster, size);
            put16(e, 22, time as u32);
            put16(e, 24, date as u32);
        })
    }

    /// Marks the entries at `slots` deleted.
    fn unlink(&mut self, slots: &[Slot]) -> Result<(), Error> {
        for slot in slots {
            self.edit(slot.lba, |s| s[slot.off as usize] = 0xE5)?;
        }
        Ok(())
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let size = u32::try_from(data.len()).map_err(|_| Error::Full)?;
        let (dir, name) = self.split(path)?;
        let old = self.locate(dir, name)?;
        if old.is_some_and(|(e, ..)| e.folder) {
            return Err(Error::IsAFolder);
        }
        if old.is_none() && !valid_name(name) {
            return Err(Error::BadName);
        }
        let held = match old {
            Some((e, ..)) => self.file_chain(e)?.1,
            None => 0,
        };
        let (first, _) = self.write_chain(data, None)?;
        let done = match old {
            Some((_, slots, n)) => self.repoint(slots[n - 1], first, size),
            None => {
                let e = self.fresh(ATTR_FILE, first, size);
                self.add(dir, name, e)
            }
        };
        if let Err(e) = done {
            let _ = self.free_chain(first, u32::MAX);
            return Err(e);
        }
        if let Some((e, ..)) = old {
            if held > 0 {
                self.free_chain(e.cluster, held)?;
            }
        }
        Ok(())
    }

    fn append(&mut self, path: &str, data: &[u8], tail: Option<(u32, u32, u32)>) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        let Some((e, slots, n)) = self.locate(dir, name)? else { return self.write(path, data) };
        if e.folder {
            return Err(Error::IsAFolder);
        }
        if data.is_empty() {
            return Ok(());
        }
        let size = u32::try_from(e.size as u64 + data.len() as u64).map_err(|_| Error::Full)?;
        // Its last cluster: where the last addition left it, or found.
        let last = match tail {
            Some((first, was, last)) if first == e.cluster && was == e.size && first != 0 => last,
            _ => self.file_chain(e)?.0,
        };
        if last == 0 {
            let (first, end) = self.write_chain(data, None)?;
            if let Err(err) = self.repoint(slots[n - 1], first, size) {
                let _ = self.free_chain(first, u32::MAX);
                return Err(err);
            }
            self.tail = Some((first, size, end));
            return Ok(());
        }
        // New clusters go after it: it must end the chain.
        if self.next(last)?.is_some() {
            return Err(Error::Broken);
        }
        let bytes = self.cluster_bytes();
        let used = match e.size % bytes {
            0 if e.size > 0 => bytes,
            u => u,
        };
        let fits = ((bytes - used) as usize).min(data.len());
        self.overwrite(last, used, &data[..fits])?;
        let (first, end) = self.write_chain(&data[fits..], Some(last))?;
        if let Err(err) = self.repoint(slots[n - 1], e.cluster, size) {
            if first != 0 {
                self.cut(last, first);
            }
            return Err(err);
        }
        self.tail = Some((e.cluster, size, if first == 0 { last } else { end }));
        Ok(())
    }

    /// Writes `data` into cluster `c` from byte `at` of it (inside it).
    fn overwrite(&mut self, c: u32, at: u32, data: &[u8]) -> Result<(), Error> {
        let mut pos = at;
        let mut done = 0;
        while done < data.len() {
            let lba = self.at(c)? + (pos / SECTOR as u32) as u64;
            let o = (pos % SECTOR as u32) as usize;
            let left = data.len() - done;
            let n = if o == 0 && left >= SECTOR { left / SECTOR * SECTOR } else { (SECTOR - o).min(left) };
            let part = &data[done..done + n];
            if n >= SECTOR {
                self.disk.write(lba, part).map_err(|_| Error::Io)?;
            } else {
                self.edit(lba, |s| s[o..o + n].copy_from_slice(part))?;
            }
            done += n;
            pos += n as u32;
        }
        Ok(())
    }

    fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        let (e, slots, n) = self.locate(dir, name)?.ok_or(Error::NotFound)?;
        if e.folder {
            return Err(Error::IsAFolder);
        }
        if offset as u64 + data.len() as u64 > e.size as u64 {
            return Err(Error::Outside);
        }
        // Never into the root folder.
        if self.l.kind == Kind::Fat32 && e.cluster == self.l.root_cluster {
            return Err(Error::Broken);
        }
        if data.is_empty() {
            return Ok(());
        }
        let bytes = self.cluster_bytes();
        let mut c = e.cluster;
        for _ in 0..offset / bytes {
            c = self.next(c)?.ok_or(Error::Broken)?;
        }
        let mut pos = offset;
        let mut done = 0;
        while done < data.len() {
            if !self.l.valid(c) {
                return Err(Error::Broken);
            }
            let at = pos % bytes;
            let k = ((bytes - at) as usize).min(data.len() - done);
            self.overwrite(c, at, &data[done..done + k])?;
            done += k;
            pos += k as u32;
            if done < data.len() {
                c = self.next(c)?.ok_or(Error::Broken)?;
            }
        }
        self.repoint(slots[n - 1], e.cluster, e.size)
    }

    fn make_folder(&mut self, path: &str) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        if self.locate(dir, name)?.is_some() {
            return Err(Error::Exists);
        }
        if !valid_name(name) {
            return Err(Error::BadName);
        }
        let c = self.alloc()?;
        let made = self.zero_cluster(c).and_then(|_| {
            let mut dot = self.fresh(ATTR_FOLDER, c, 0);
            dot[..11].copy_from_slice(b".          ");
            // ".." says 0 for the root, on FAT32 too.
            let mut up = self.fresh(ATTR_FOLDER, dir.cluster, 0);
            up[..11].copy_from_slice(b"..         ");
            let lba = self.at(c)?;
            self.edit(lba, |s| {
                s[..32].copy_from_slice(&dot);
                s[32..64].copy_from_slice(&up);
            })?;
            let e = self.fresh(ATTR_FOLDER, c, 0);
            self.add(dir, name, e)
        });
        if made.is_err() {
            let _ = self.set(c, 0);
        }
        made
    }

    fn delete(&mut self, path: &str) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        let (e, slots, n) = self.locate(dir, name)?.ok_or(Error::NotFound)?;
        let held = if e.folder {
            self.folder_ok(e)?;
            let mut empty = true;
            self.each(e, &mut |_, _| {
                empty = false;
                false
            })?;
            if !empty {
                return Err(Error::NotEmpty);
            }
            FOLDER_MAX / self.cluster_bytes()
        } else {
            self.file_chain(e)?.1
        };
        self.unlink(&slots[..n])?;
        if held == 0 {
            return Ok(());
        }
        self.free_chain(e.cluster, held)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        let (fdir, fname) = self.split(from)?;
        let (tdir, tname) = self.split(to)?;
        let (e, slots, n) = self.locate(fdir, fname)?.ok_or(Error::NotFound)?;
        if !valid_name(tname) {
            return Err(Error::BadName);
        }
        if e.folder {
            self.folder_ok(e)?;
            // Into itself or what it holds: names compared one by one.
            let mut f = from.split('/').filter(|p| !p.is_empty());
            let mut t = to.split('/').filter(|p| !p.is_empty());
            let inside = loop {
                match (f.next(), t.next()) {
                    (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => continue,
                    (None, Some(_)) => break true,
                    _ => break false,
                }
            };
            if inside {
                return Err(Error::IntoItself);
            }
        }
        let same = fdir == tdir;
        let itself = match self.locate(tdir, tname)? {
            // Only its name's case changes.
            Some((_, other, m)) if same && other[m - 1] == slots[n - 1] => true,
            Some(_) => return Err(Error::Exists),
            None => false,
        };
        let short = slots[n - 1];
        let mut entry = [0u8; 32];
        let mut s = [0u8; SECTOR];
        self.disk.read(short.lba, &mut s).map_err(|_| Error::Io)?;
        entry.copy_from_slice(&s[short.off as usize..short.off as usize + 32]);
        entry[12] = 0;
        if itself {
            // Its old entries make room for, and may hold the short name
            // of, the new: they go first, and come back as they were if
            // the new ones cannot be written.
            let mut firsts = [0u8; SLOTS_MAX];
            for (i, slot) in slots[..n].iter().enumerate() {
                self.disk.read(slot.lba, &mut s).map_err(|_| Error::Io)?;
                firsts[i] = s[slot.off as usize];
            }
            self.unlink(&slots[..n])?;
            if let Err(err) = self.add(tdir, tname, entry) {
                for (i, slot) in slots[..n].iter().enumerate() {
                    let b = firsts[i];
                    let _ = self.edit(slot.lba, |s| s[slot.off as usize] = b);
                }
                return Err(err);
            }
            return Ok(());
        }
        // The new name first: until the old one goes, both name it (which
        // a check of the stick mends), rather than neither.
        self.add(tdir, tname, entry)?;
        self.disk.renew();
        if let Err(err) = self.unlink(&slots[..n]) {
            // Two names on one chain are not left: the old one stays, if it
            // is still whole.
            self.disk.renew();
            if let (Ok(Some(_)), Ok(Some((_, new, m)))) = (self.locate(fdir, fname), self.locate(tdir, tname)) {
                let _ = self.unlink(&new[..m]);
            }
            return Err(err);
        }
        if e.folder && !same {
            let lba = self.at(e.cluster)?;
            self.edit(lba, |s| {
                if &s[32..34] == b".." {
                    Self::point(&mut s[32..64], tdir.cluster, 0);
                }
            })?;
        }
        Ok(())
    }
}
