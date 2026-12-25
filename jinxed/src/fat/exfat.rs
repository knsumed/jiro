//! exFAT: what sticks and cards over 32 GiB come with. Read and written
//! like FAT (`super`), and as little trusted. What it writes has its
//! clusters in the FAT (never the "one after the other" flag, which it
//! reads and turns into that when a file or folder grows). A change marks
//! the volume dirty while it goes on, so that a check knows of one cut
//! short. Files over 4 GiB are seen, moved and deleted, not read.

use super::write::{put16, put32, valid_name, ATTR_FILE, ATTR_FOLDER};
use super::*;

/// Entries one thing takes at most: its own, its stream's, 17 of name.
const SET_MAX: usize = 19;
/// Most bytes of a folder looked at.
const FOLDER_MAX: u64 = 16 << 20;
/// Entry types.
const BITMAP: u8 = 0x81;
const UPCASE: u8 = 0x82;
const FILE: u8 = 0x85;
const STREAM: u8 = 0xC0;
const NAME: u8 = 0xC1;
const IN_USE: u8 = 0x80;
/// A FAT entry that ends a chain.
const END: u32 = u32::MAX;
/// FAT entries, and bitmap bits, in a sector.
const LINKS: u32 = (SECTOR / 4) as u32;
const BITS: u32 = (SECTOR * 8) as u32;

/// Where a file's or folder's bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chain {
    first: u32,
    size: u64,
    /// One cluster after the other; the FAT says nothing of them.
    run: bool,
}

/// A thing's entries in its folder, as read.
#[derive(Clone, Copy)]
struct Set {
    raw: [[u8; 32]; SET_MAX],
    slots: [Slot; SET_MAX],
    /// How many; 0 for the root folder.
    n: usize,
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn add16(sum: u16, b: u8) -> u16 {
    sum.rotate_right(1).wrapping_add(b as u16)
}

/// The hash of a name in capitals.
fn hash(units: &[u16]) -> u16 {
    units.iter().flat_map(|u| u.to_le_bytes()).fold(0, add16)
}

impl Set {
    const NONE: Set = Set { raw: [[0; 32]; SET_MAX], slots: [Slot { lba: 0, off: 0 }; SET_MAX], n: 0 };

    /// The entries of `name` (`up` in capitals): where its bytes are goes
    /// in with `point`.
    fn new(name: &str, up: &[u16], file: [u8; 32]) -> Set {
        let mut s = Set::NONE;
        s.n = 2 + up.len().div_ceil(15);
        s.raw[0] = file;
        s.raw[0][0] = FILE;
        s.raw[0][1] = s.n as u8 - 1;
        s.raw[1][0] = STREAM;
        s.raw[1][3] = up.len() as u8;
        put16(&mut s.raw[1], 4, hash(up) as u32);
        for e in &mut s.raw[2..s.n] {
            e[0] = NAME;
        }
        for (i, u) in name.encode_utf16().enumerate() {
            put16(&mut s.raw[2 + i / 15], 2 + i % 15 * 2, u as u32);
        }
        s
    }

    /// Its stream and all of its name are there.
    fn whole(&self) -> bool {
        let names = (self.raw[1][3] as usize).div_ceil(15);
        self.raw[1][0] == STREAM && names > 0 && 2 + names <= self.n && self.raw[2..2 + names].iter().all(|e| e[0] == NAME)
    }

    /// Its name: `whole` was asked.
    fn units(&self, out: &mut [u16; 255]) -> usize {
        let len = self.raw[1][3] as usize;
        for (i, u) in out[..len].iter_mut().enumerate() {
            *u = u16_at(&self.raw[2 + i / 15], 2 + i % 15 * 2) as u16;
        }
        len
    }

    fn folder(&self) -> bool {
        self.n == 0 || self.raw[0][4] & ATTR_FOLDER != 0
    }

    fn chain(&self) -> Chain {
        let s = &self.raw[1];
        Chain { first: u32_at(s, 20), size: u64_at(s, 24), run: s[1] & 2 != 0 }
    }

    /// How many of its bytes were ever written: the rest reads as zeros.
    fn valid(&self) -> u64 {
        u64_at(&self.raw[1], 8)
    }

    fn point(&mut self, c: Chain) {
        let s = &mut self.raw[1];
        s[1] = 1 | if c.run { 2 } else { 0 };
        put64(s, 8, c.size);
        put32(s, 20, c.first);
        put64(s, 24, c.size);
    }

    fn changed(&mut self, (date, time): (u16, u16)) {
        put32(&mut self.raw[0], 12, (date as u32) << 16 | time as u32);
        // No hundredths, no time zone.
        self.raw[0][21] = 0;
        self.raw[0][23] = 0;
    }

    fn sum(&mut self) {
        let mut sum = 0;
        for (i, e) in self.raw[..self.n].iter().enumerate() {
            for (_, &b) in e.iter().enumerate().filter(|(j, _)| i > 0 || !(2..4).contains(j)) {
                sum = add16(sum, b);
            }
        }
        put16(&mut self.raw[0], 2, sum as u32);
    }

    fn entry(&self) -> Entry {
        let c = self.chain();
        let folder = self.folder();
        Entry { folder, size: if folder { 0 } else { c.size.min(u32::MAX as u64) as u32 }, cluster: c.first }
    }
}

/// A sector kept: which, and what it holds.
struct Kept(Option<u64>, [u8; SECTOR]);

impl Kept {
    fn load<S: Sectors>(&mut self, disk: &mut S, lba: u64) -> Result<(), Error> {
        if self.0 != Some(lba) {
            self.0 = None;
            disk.read(lba, &mut self.1).map_err(|_| Error::Io)?;
            self.0 = Some(lba);
        }
        Ok(())
    }

    fn store<S: Sectors>(&mut self, disk: &mut S) -> Result<(), Error> {
        let lba = self.0.take().ok_or(Error::Io)?;
        disk.write(lba, &self.1).map_err(|_| Error::Io)?;
        self.0 = Some(lba);
        Ok(())
    }
}

/// An exFAT volume on `S`.
pub struct Exfat<S> {
    disk: S,
    /// Its boot sector, the FAT, and cluster 2.
    start: u64,
    fat: u64,
    heap: u64,
    /// Sectors a cluster.
    spc: u32,
    /// Clusters 2 to `clusters + 1` exist.
    clusters: u32,
    root: u32,
    bitmap: Chain,
    upcase: Chain,
    link: Kept,
    bits: Kept,
    /// One of the bitmap's clusters: which, and where. The way there again
    /// would take the place of the file's FAT sector in `link`.
    bits_at: (u32, u32),
    /// The last path found, and what it is.
    last: [u8; PATH_MAX],
    last_len: Option<usize>,
    last_set: Set,
    /// Where the last read ended: (first cluster, cluster index, cluster).
    cursor: Option<(u32, u32, u32)>,
    /// Where to look for a free cluster first.
    hint: u32,
    stamp: (u16, u16),
    /// The last file added to: (first cluster, size, last cluster).
    tail: Option<(u32, u64, u32)>,
}

impl<S: Sectors> Exfat<S> {
    /// Finds the file system on `disk`.
    pub fn mount(mut disk: S) -> Result<Exfat<S>, (S, Error)> {
        let mut s = [0; SECTOR];
        if disk.read(0, &mut s).is_err() {
            return Err((disk, Error::Io));
        }
        let mine = |s: &[u8; SECTOR]| &s[3..11] == b"EXFAT   ";
        let found = super::find(&mut disk, mine(&s), &[0x07]).and_then(|(start, count)| {
            disk.read(start, &mut s).map_err(|_| Error::Io)?;
            if !mine(&s) || s[510] != 0x55 || s[511] != 0xAA || !(9..=12).contains(&s[108]) || s[109] > 16 - (s[108] - 9) || s[110] != 1 {
                return Err(Error::NotFat);
            }
            Ok((start, count))
        });
        let (start, count) = match found {
            Ok(f) => f,
            Err(e) => return Err((disk, e)),
        };
        // The volume's own sectors, up to 4096 bytes, that it counts in.
        let k = s[108] - 9;
        let count = count >> k;
        let spc = 1u32 << s[109];
        let (fat, fat_size, heap, clusters, root) = (u32_at(&s, 80), u32_at(&s, 84), u32_at(&s, 88), u32_at(&s, 92), u32_at(&s, 96));
        let good = fat >= 24
            && fat as u64 + fat_size as u64 <= heap as u64
            && u64_at(&s, 72) <= count
            && heap as u64 + clusters as u64 * spc as u64 <= u64_at(&s, 72)
            && clusters as u64 + 2 <= (fat_size as u64 * LINKS as u64) << k;
        if !good {
            return Err((disk, Error::NotFat));
        }
        let none = Chain { first: 0, size: 0, run: false };
        let mut v = Exfat {
            disk,
            start,
            fat: start + ((fat as u64) << k),
            heap: start + ((heap as u64) << k),
            spc: spc << k,
            clusters,
            root,
            bitmap: none,
            upcase: none,
            link: Kept(None, [0; SECTOR]),
            bits: Kept(None, [0; SECTOR]),
            bits_at: (0, 0),
            last: [0; PATH_MAX],
            last_len: None,
            last_set: Set::NONE,
            cursor: None,
            hint: 2,
            stamp: date_time(2026, 1, 1, 0, 0, 0),
            tail: None,
        };
        let (mut bitmap, mut upcase) = (none, none);
        let r = v.slots(&Set::NONE, &mut |_, raw| {
            let c = Chain { first: u32_at(raw, 20), size: u64_at(raw, 24), run: false };
            match raw[0] {
                0 => return false,
                BITMAP if raw[1] & 1 == 0 => bitmap = c,
                UPCASE => upcase = c,
                _ => {}
            }
            true
        });
        (v.bitmap, v.upcase) = (bitmap, upcase);
        v.bits_at = (0, bitmap.first);
        let r = r.and(if bitmap.size < clusters.div_ceil(8) as u64 || !(1..=128 << 10).contains(&upcase.size) { Err(Error::NotFat) } else { Ok(()) });
        match r {
            Ok(()) => Ok(v),
            Err(e) => Err((v.disk, e)),
        }
    }

    pub fn disk(&self) -> &S {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut S {
        &mut self.disk
    }

    /// The date and time new and changed entries get.
    pub fn set_time(&mut self, stamp: (u16, u16)) {
        self.stamp = stamp;
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.clusters
    }

    /// The first sector of cluster `c`, which must be on the volume.
    fn at(&self, c: u32) -> Result<u64, Error> {
        if self.valid(c) { Ok(self.heap + (c as u64 - 2) * self.spc as u64) } else { Err(Error::Broken) }
    }

    fn bytes(&self) -> u32 {
        self.spc * SECTOR as u32
    }

    /// How many clusters `size` bytes take.
    fn count(&self, size: u64) -> u32 {
        size.div_ceil(self.bytes() as u64).min(u32::MAX as u64) as u32
    }

    /// Its root folder's and its bitmap's first clusters, and how many
    /// there are.
    #[cfg(test)]
    pub(super) fn own(&self) -> (u32, u32, u32) {
        (self.root, self.bitmap.first, self.clusters)
    }

    /// Where the stream entry of `path`, which says where its bytes are, is.
    #[cfg(test)]
    pub(super) fn stream(&mut self, path: &str) -> (u64, usize) {
        let s = self.thing(path).unwrap().slots[1];
        (s.lba, s.off as usize)
    }

    #[cfg(test)]
    pub(super) fn free_count(&mut self) -> u32 {
        (2..self.clusters + 2).filter(|&c| !self.used(c).unwrap()).count() as u32
    }

    /// Checks that no two things hold the same cluster, and that each is
    /// marked used; how many are marked used and held by nothing.
    #[cfg(test)]
    pub(super) fn apart(&mut self, what: &str) -> u32 {
        extern crate std;
        use std::{collections::BTreeMap, format, string::String, vec, vec::Vec};
        let mut held: BTreeMap<u32, String> = BTreeMap::new();
        let whole = |size| Chain { first: 0, size, run: false };
        let mut todo: Vec<(String, Chain, Option<Set>)> = vec![
            ("bitmap".into(), self.bitmap, None),
            ("upcase".into(), self.upcase, None),
            ("root".into(), Chain { first: self.root, ..whole(u64::MAX) }, Some(Set::NONE)),
        ];
        while let Some((name, chain, dir)) = todo.pop() {
            if let Some(dir) = dir {
                self.walk(&dir, &mut |s| {
                    let mut again = *s;
                    again.sum();
                    assert_eq!(again.raw[0], s.raw[0], "{what}: {name}: a sum is wrong");
                    let mut units = [0; 255];
                    let n = s.units(&mut units);
                    let e = s.folder().then_some(*s);
                    todo.push((format!("{name}/{}", String::from_utf16_lossy(&units[..n])), s.chain(), e));
                    true
                })
                .unwrap();
            }
            let mut c = chain.first;
            for _ in 0..self.count(chain.size) {
                assert!(self.used(c).unwrap(), "{what}: {name}: cluster {c} is marked free");
                // A thing with two names is the same thing.
                let was = held.insert(c, format!("{name} {}", chain.first));
                let same = |w: &String| w.ends_with(&format!(" {}", chain.first));
                assert!(was.as_ref().is_none_or(same), "{what}: {name} and {was:?} on cluster {c}");
                match self.after(chain, c).unwrap() {
                    Some(n) => c = n,
                    None => break,
                }
            }
        }
        self.clusters - self.free_count() - held.len() as u32
    }

    // ----- the FAT ---------------------------------------------------------

    /// The cluster after `c` in its chain; None at its end.
    fn next(&mut self, c: u32) -> Result<Option<u32>, Error> {
        self.at(c)?;
        self.link.load(&mut self.disk, self.fat + (c / LINKS) as u64)?;
        match u32_at(&self.link.1, (c % LINKS) as usize * 4) {
            0xFFFF_FFF8.. => Ok(None),
            v if self.valid(v) && v != c => Ok(Some(v)),
            _ => Err(Error::Broken),
        }
    }

    /// The cluster after `c` in `chain`.
    fn after(&mut self, chain: Chain, c: u32) -> Result<Option<u32>, Error> {
        if chain.run {
            return Ok(Some(c + 1).filter(|&n| self.valid(n)));
        }
        self.next(c)
    }

    /// Links `n` clusters from `c` on one to the next, and the last to
    /// `then`.
    fn join(&mut self, c: u32, n: u32, then: u32) -> Result<(), Error> {
        for i in 0..n {
            let k = c + i;
            self.at(k)?;
            self.link.load(&mut self.disk, self.fat + (k / LINKS) as u64)?;
            put32(&mut self.link.1, (k % LINKS) as usize * 4, if i + 1 == n { then } else { k + 1 });
            if i + 1 == n || (k + 1).is_multiple_of(LINKS) {
                self.link.store(&mut self.disk)?;
            }
        }
        Ok(())
    }

    // ----- the bitmap of clusters used ---------------------------------------

    /// Loads the bitmap's sector `k`.
    fn load_bits(&mut self, k: u32) -> Result<(), Error> {
        let want = k / self.spc;
        let (from, mut c) = if self.bits_at.0 <= want { self.bits_at } else { (0, self.bitmap.first) };
        for _ in from..want {
            c = self.next(c)?.ok_or(Error::Broken)?;
        }
        self.bits_at = (want, c);
        let lba = self.at(c)? + (k % self.spc) as u64;
        self.bits.load(&mut self.disk, lba)
    }

    fn used(&mut self, c: u32) -> Result<bool, Error> {
        self.at(c)?;
        self.load_bits((c - 2) / BITS)?;
        let b = (c - 2) % BITS;
        Ok(self.bits.1[b as usize / 8] & 1 << (b % 8) != 0)
    }

    /// Marks clusters `c..c + n` used or free.
    fn mark(&mut self, c: u32, n: u32, used: bool) -> Result<(), Error> {
        for k in c - 2..c - 2 + n {
            if k == c - 2 || k.is_multiple_of(BITS) {
                self.load_bits(k / BITS)?;
            }
            let (byte, bit) = ((k % BITS) as usize / 8, 1 << (k % 8));
            if used { self.bits.1[byte] |= bit } else { self.bits.1[byte] &= !bit }
            if k + 1 == c - 2 + n || (k + 1).is_multiple_of(BITS) {
                self.bits.store(&mut self.disk)?;
            }
        }
        Ok(())
    }

    /// Free clusters one after the other, `most` at most, now used: the
    /// first, and how many.
    fn alloc(&mut self, most: u32) -> Result<(u32, u32), Error> {
        let start = if self.valid(self.hint) { self.hint - 2 } else { 0 };
        let sectors = self.clusters.div_ceil(BITS);
        // The first sector again at the end, for what is before `start`.
        for i in 0..=sectors {
            let k = (start / BITS + i) % sectors;
            // The next try goes on from here: one look may not be enough.
            self.load_bits(k).inspect_err(|_| self.hint = 2 + k * BITS)?;
            let bits = &self.bits.1;
            let free = |b: u32| bits[b as usize / 8] & 1 << (b % 8) == 0;
            let end = (self.clusters - k * BITS).min(BITS);
            let from = if i == 0 { start % BITS } else { 0 };
            let Some(b) = (from..end).find(|&b| free(b)) else { continue };
            let n = (b..end).take(most as usize).take_while(|&b| free(b)).count() as u32;
            let c = 2 + k * BITS + b;
            self.mark(c, n, true)?;
            self.hint = c + n;
            return Ok((c, n));
        }
        Err(Error::Full)
    }

    /// Frees the first `n` clusters of `chain`, as far as it goes.
    fn free(&mut self, chain: Chain, n: u32) -> Result<(), Error> {
        self.disk.renew();
        let mut c = chain.first;
        let mut left = n.min(self.clusters);
        while left > 0 && self.valid(c) {
            // Those that follow each other at once.
            let (first, mut k) = (c, 1);
            let next = loop {
                match self.after(chain, first + k - 1) {
                    Ok(Some(v)) if k < left && v == first + k => k += 1,
                    Ok(v) => break v,
                    Err(Error::Io) => return Err(Error::Io),
                    Err(_) => break None,
                }
            };
            self.mark(first, k, false)?;
            left -= k;
            c = next.unwrap_or(0);
        }
        Ok(())
    }

    /// Checks `chain` before it is changed: as many clusters as its size
    /// needs, on the volume, marked used, and neither the root folder nor
    /// the volume's own. Its last cluster (0 for an empty file).
    fn check(&mut self, chain: Chain) -> Result<u32, Error> {
        if chain.size == 0 {
            return if chain.first == 0 { Ok(0) } else { Err(Error::Broken) };
        }
        let n = self.count(chain.size);
        if n > self.clusters {
            return Err(Error::Broken);
        }
        let mut c = chain.first;
        for i in 0..n {
            if i > 0 {
                c = self.after(chain, c)?.ok_or(Error::Broken)?;
            }
            if !self.used(c)? || [self.root, self.bitmap.first, self.upcase.first].contains(&c) {
                return Err(Error::Broken);
            }
        }
        Ok(c)
    }

    // ----- folders -----------------------------------------------------------

    /// Calls `f(slot, entry)` for every entry of folder `dir`, used or not,
    /// until it says to stop.
    fn slots(&mut self, dir: &Set, f: &mut dyn FnMut(Slot, &[u8; 32]) -> bool) -> Result<(), Error> {
        let chain = if dir.n == 0 { Chain { first: self.root, size: FOLDER_MAX, run: false } } else { dir.chain() };
        let mut c = chain.first;
        let mut s = [0u8; SECTOR];
        for _ in 0..self.count(chain.size.min(FOLDER_MAX)).min(self.clusters) {
            let first = self.at(c)?;
            for lba in first..first + self.spc as u64 {
                self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
                for (i, raw) in s.as_chunks::<32>().0.iter().enumerate() {
                    if !f(Slot { lba, off: (i * 32) as u16 }, raw) {
                        return Ok(());
                    }
                }
            }
            match self.after(chain, c)? {
                Some(n) => c = n,
                None => break,
            }
        }
        Ok(())
    }

    /// Calls `f` with each thing in folder `dir` until it says to stop.
    fn walk(&mut self, dir: &Set, f: &mut dyn FnMut(&Set) -> bool) -> Result<(), Error> {
        let mut set = Set::NONE;
        let mut want = 0;
        self.slots(dir, &mut |slot, raw| {
            match raw[0] {
                0 => return false,
                FILE => {
                    set.n = 0;
                    want = raw[1] as usize + 1;
                }
                // Not one that goes with the last file.
                t if t & 0xC0 != 0xC0 => want = 0,
                _ => {}
            }
            if !(3..=SET_MAX).contains(&want) {
                want = 0;
                return true;
            }
            (set.raw[set.n], set.slots[set.n]) = (*raw, slot);
            set.n += 1;
            if set.n < want {
                return true;
            }
            want = 0;
            !set.whole() || f(&set)
        })
    }

    /// `units` in capitals, as the volume's own table says.
    fn capitals(&mut self, units: &mut [u16]) -> Result<(), Error> {
        let mut plain = true;
        for u in units.iter_mut() {
            match *u {
                0x61..=0x7A => *u -= 32,
                0x80.. => plain = false,
                _ => {}
            }
        }
        if plain {
            return Ok(());
        }
        let mut from = [0u16; 255];
        from[..units.len()].copy_from_slice(units);
        let mut c = self.upcase.first;
        let mut s = [0u8; SECTOR];
        // The character the next word of the table is for; 0xFFFF and n: the
        // next n are their own capitals.
        let (mut at, mut skip) = (0u32, false);
        let words = self.upcase.size as usize / 2;
        for i in 0..words {
            if i % (SECTOR / 2) == 0 {
                let k = (i / (SECTOR / 2)) as u32;
                if i > 0 && k.is_multiple_of(self.spc) {
                    c = self.next(c)?.ok_or(Error::Broken)?;
                }
                let lba = self.at(c)? + (k % self.spc) as u64;
                self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            }
            let v = u16_at(&s, i * 2 % SECTOR) as u16;
            if skip {
                at += v as u32;
                skip = false;
            } else if v == 0xFFFF {
                skip = true;
            } else {
                for (u, _) in units.iter_mut().zip(&from).filter(|(_, &f)| f >= 0x80 && f as u32 == at) {
                    *u = v;
                }
                at += 1;
            }
        }
        Ok(())
    }

    /// `name` in capitals, into `out`.
    fn up(&mut self, name: &str, out: &mut [u16; 255]) -> Result<usize, Error> {
        let mut n = 0;
        for u in name.encode_utf16() {
            *out.get_mut(n).ok_or(Error::BadName)? = u;
            n += 1;
        }
        self.capitals(&mut out[..n])?;
        Ok(n)
    }

    /// `name` in folder `dir`.
    fn locate(&mut self, dir: &Set, name: &str) -> Result<Option<Set>, Error> {
        let mut up = [0; 255];
        let Ok(n) = self.up(name, &mut up) else { return Ok(None) };
        let up = &up[..n];
        let h = hash(up);
        let mut found = None;
        let mut units = [0; 255];
        self.walk(dir, &mut |set| {
            let same = u16_at(&set.raw[1], 4) as u16 == h && set.units(&mut units) == up.len();
            let plain = |(&a, &b): (&u16, &u16)| a == b || a >= 0x80 || (a as u8).to_ascii_uppercase() as u16 == b;
            if !same || !units.iter().zip(up).all(plain) {
                return true;
            }
            found = Some(*set);
            false
        })?;
        if found.is_some() {
            // The same hash is not yet the same name.
            self.capitals(&mut units[..n])?;
            if units[..n] != *up {
                return Err(Error::BadName);
            }
        }
        Ok(found)
    }

    fn thing(&mut self, path: &str) -> Result<Set, Error> {
        let path = path.trim_matches('/');
        if self.last_len.is_some_and(|n| self.last[..n] == *path.as_bytes()) {
            return Ok(self.last_set);
        }
        let mut at = Set::NONE;
        // The folders on the way: one may not hold another of them (a
        // loop, through which a change could reach outside the folder
        // named).
        let mut above = [0u32; PATH_MAX / 2 + 1];
        above[0] = self.root;
        for (depth, name) in path.split('/').filter(|n| !n.is_empty()).enumerate() {
            if !at.folder() {
                return Err(Error::NotAFolder);
            }
            at = self.locate(&at, name)?.ok_or(Error::NotFound)?;
            let first = at.chain().first;
            // (0: an empty folder that was never given a cluster.)
            if at.folder() && first != 0 && above.contains(&first) {
                return Err(Error::Broken);
            }
            *above.get_mut(depth + 1).ok_or(Error::NotFound)? = first;
        }
        self.last_len = None;
        if path.len() <= PATH_MAX {
            self.last[..path.len()].copy_from_slice(path.as_bytes());
            self.last_len = Some(path.len());
            self.last_set = at;
        }
        Ok(at)
    }

    pub fn find(&mut self, path: &str) -> Result<Entry, Error> {
        Ok(self.thing(path)?.entry())
    }

    /// Calls `f(name, is it a folder)` for each thing in folder `path`.
    pub fn list(&mut self, path: &str, f: &mut dyn FnMut(&str, bool)) -> Result<(), Error> {
        let dir = self.thing(path)?;
        if !dir.folder() {
            return Err(Error::NotAFolder);
        }
        let (mut units, mut name) = ([0; 255], [0; 3 * 255]);
        self.walk(&dir, &mut |set| {
            let n = set.units(&mut units);
            let text = utf8(&units[..n], &mut name).and_then(|n| core::str::from_utf8(&name[..n]).ok());
            // Longer than a path can be is said too: what copies the folder
            // is to know of it.
            if let Some(text) = text.filter(|t| !matches!(*t, "." | "..")) {
                f(text, set.folder());
            }
            true
        })
    }

    /// Reads file `path` from `offset` into `buf`: the bytes read (0 at
    /// its end).
    pub fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, Error> {
        let e = self.thing(path)?;
        let chain = e.chain();
        if e.folder() {
            return Err(Error::IsAFolder);
        }
        // Past what arcane counts to, or larger than the volume.
        if chain.size > u32::MAX as u64 || self.count(chain.size) > self.clusters {
            return Err(Error::Broken);
        }
        if offset as u64 >= chain.size || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min((chain.size - offset as u64) as usize);
        // Never written: zeros.
        let there = (e.valid().saturating_sub(offset as u64)).min(want as u64) as usize;
        buf[there..want].fill(0);
        self.pieces(chain, offset, there, &mut |disk, lba, o, at, n| {
            if o == 0 && n >= SECTOR {
                return disk.read(lba, &mut buf[at..at + n]).map_err(|_| Error::Io);
            }
            let mut s = [0; SECTOR];
            disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            buf[at..at + n].copy_from_slice(&s[o..o + n]);
            Ok(())
        })?;
        Ok(want)
    }

    /// Bytes `offset..offset + len` of `chain` in pieces, each whole sectors
    /// or part of one: `f(disk, sector, offset in it, bytes before, bytes)`.
    #[allow(clippy::type_complexity)]
    fn pieces(&mut self, chain: Chain, offset: u32, len: usize, f: &mut dyn FnMut(&mut S, u64, usize, usize, usize) -> Result<(), Error>) -> Result<(), Error> {
        let bytes = self.bytes();
        let index = offset / bytes;
        // From where the last read of this file ended, if not past it.
        let (mut c, mut at) = match self.cursor {
            _ if chain.run => (chain.first.checked_add(index).ok_or(Error::Broken)?, index),
            Some((first, i, c)) if first == chain.first && i <= index => (c, i),
            _ => (chain.first, 0),
        };
        while at < index {
            c = self.next(c)?.ok_or(Error::Broken)?;
            at += 1;
        }
        let (mut pos, mut done) = (offset, 0);
        while done < len {
            let lba = self.at(c)? + (pos % bytes / SECTOR as u32) as u64;
            let o = pos as usize % SECTOR;
            let left = len - done;
            let n = if o == 0 && left >= SECTOR {
                // With the clusters after this one while they follow it.
                let mut run = (bytes - pos % bytes) as usize;
                while run + SECTOR <= left && self.after(chain, c)? == Some(c + 1) {
                    c += 1;
                    at += 1;
                    run += bytes as usize;
                }
                run.min(left) / SECTOR * SECTOR
            } else {
                (SECTOR - o).min(left)
            };
            f(&mut self.disk, lba, o, done, n)?;
            done += n;
            pos = pos.wrapping_add(n as u32);
            if done < len && pos.is_multiple_of(bytes) {
                c = self.after(chain, c)?.ok_or(Error::Broken)?;
                at += 1;
            }
        }
        if !chain.run {
            self.cursor = Some((chain.first, at, c));
        }
        Ok(())
    }

    // ----- changes -----------------------------------------------------------

    pub fn change(&mut self, c: Change) -> Result<(), Error> {
        // What was found or read before may no longer be so.
        self.last_len = None;
        self.cursor = None;
        let tail = self.tail.take();
        let clean = self.dirty(true)?;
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
        if clean && r != Err(Error::Io) {
            self.disk.renew();
            self.dirty(false)?;
        }
        r
    }

    /// Marks the volume dirty (being changed) or clean. Whether it was
    /// clean.
    fn dirty(&mut self, on: bool) -> Result<bool, Error> {
        let mut s = [0; SECTOR];
        self.disk.read(self.start, &mut s).map_err(|_| Error::Io)?;
        let clean = s[106] & 2 == 0;
        if clean == on {
            s[106] ^= 2;
            self.disk.write(self.start, &s).map_err(|_| Error::Io)?;
        }
        Ok(clean)
    }

    /// Writes the entries of `set` where they go, its first last: until
    /// then nothing sees them.
    fn save(&mut self, set: &mut Set) -> Result<(), Error> {
        set.sum();
        let mut end = set.n;
        while end > 0 {
            let lba = set.slots[end - 1].lba;
            let first = set.slots[..end].iter().position(|s| s.lba == lba).unwrap_or(0);
            let mut s = [0; SECTOR];
            self.disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            for i in first..end {
                let o = set.slots[i].off as usize;
                s[o..o + 32].copy_from_slice(&set.raw[i]);
            }
            self.disk.write(lba, &s).map_err(|_| Error::Io)?;
            end = first;
        }
        Ok(())
    }

    /// Marks the entries of `set` deleted, its first first.
    fn unlink(&mut self, set: &Set) -> Result<(), Error> {
        for (i, slot) in set.slots[..set.n].iter().enumerate() {
            if i > 0 && set.slots[i - 1].lba == slot.lba {
                continue;
            }
            let mut s = [0; SECTOR];
            self.disk.read(slot.lba, &mut s).map_err(|_| Error::Io)?;
            for t in set.slots[i..set.n].iter().filter(|t| t.lba == slot.lba) {
                s[t.off as usize] &= !IN_USE;
            }
            self.disk.write(slot.lba, &s).map_err(|_| Error::Io)?;
        }
        Ok(())
    }

    /// Puts the clusters of `set`, one after the other so far, in the FAT,
    /// so that it can grow anywhere.
    fn unrun(&mut self, set: &mut Set) -> Result<(), Error> {
        let mut c = set.chain();
        if c.run {
            if c.size > 0 {
                self.join(c.first, self.count(c.size), END)?;
            }
            c.run = false;
            set.point(c);
            self.save(set)?;
        }
        Ok(())
    }

    fn zero(&mut self, c: u32) -> Result<(), Error> {
        let lba = self.at(c)?;
        let zeros = [0; 16 * SECTOR];
        for k in (0..self.spc).step_by(16) {
            self.disk.write(lba + k as u64, &zeros[..(self.spc - k).min(16) as usize * SECTOR]).map_err(|_| Error::Io)?;
        }
        Ok(())
    }

    /// One more cluster, of zeros, at the end of folder `dir`.
    fn grow(&mut self, dir: &mut Set) -> Result<(), Error> {
        self.unrun(dir)?;
        let mut chain = if dir.n == 0 { Chain { first: self.root, size: 0, run: false } } else { dir.chain() };
        let mut last = chain.first;
        // Empty, with no cluster yet.
        let none = last == 0;
        let mut n = !none as u64;
        while let Some(c) = if none { None } else { self.next(last)? } {
            last = c;
            n += 1;
            if n * self.bytes() as u64 >= FOLDER_MAX {
                return Err(Error::Full);
            }
        }
        let (c, _) = self.alloc(1)?;
        let r = self.zero(c).and_then(|_| self.join(c, 1, END)).and_then(|_| if none { Ok(()) } else { self.join(last, 1, c) });
        let r = r.and_then(|_| {
            if dir.n > 0 {
                chain.first = if none { c } else { chain.first };
                chain.size = (n + 1) * self.bytes() as u64;
                dir.point(chain);
                self.save(dir)?;
            }
            Ok(())
        });
        if r.is_err() {
            self.disk.renew();
            if none || self.join(last, 1, END).is_ok() {
                let _ = self.mark(c, 1, false);
            }
        }
        r
    }

    /// Adds `set` to folder `dir`, grown if it must be.
    fn add(&mut self, dir: &mut Set, set: &mut Set) -> Result<(), Error> {
        for _ in 0..3 {
            // Free entries in a row; past the folder's end mark all are,
            // and the one after them becomes the mark.
            let (mut k, mut ended, mut after) = (0, false, None);
            self.slots(dir, &mut |slot, raw| {
                if k == set.n {
                    after = Some(slot);
                    return false;
                }
                ended |= raw[0] == 0;
                if ended || raw[0] & IN_USE == 0 {
                    set.slots[k] = slot;
                    k += 1;
                } else {
                    k = 0;
                }
                k < set.n || ended
            })?;
            if k < set.n {
                self.grow(dir)?;
                continue;
            }
            if let Some(a) = after.filter(|_| ended) {
                let mut s = [0; SECTOR];
                self.disk.read(a.lba, &mut s).map_err(|_| Error::Io)?;
                s[a.off as usize] = 0;
                self.disk.write(a.lba, &s).map_err(|_| Error::Io)?;
            }
            return self.save(set);
        }
        Err(Error::Full)
    }

    /// The folder holding `path`, and the name in it.
    fn split<'p>(&mut self, path: &'p str) -> Result<(Set, &'p str), Error> {
        let path = path.trim_matches('/');
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.is_empty() {
            return Err(Error::BadName);
        }
        let dir = self.thing(parent)?;
        if !dir.folder() {
            return Err(Error::NotAFolder);
        }
        Ok((dir, name))
    }

    /// The entries of a new thing.
    fn fresh(&mut self, name: &str, attr: u8, chain: Chain) -> Result<Set, Error> {
        if !valid_name(name) {
            return Err(Error::BadName);
        }
        let mut up = [0; 255];
        let n = self.up(name, &mut up)?;
        let mut file = [0; 32];
        file[4] = attr;
        let mut set = Set::new(name, &up[..n], file);
        set.changed(self.stamp);
        // Made and last read at the same time.
        let now = u32_at(&set.raw[0], 12);
        put32(&mut set.raw[0], 8, now);
        put32(&mut set.raw[0], 16, now);
        set.point(chain);
        Ok(set)
    }

    /// Writes `data` into new clusters, linked after `last` if not 0: the
    /// first and last of them (0 for no data). Nothing is kept if it fails.
    fn fill(&mut self, data: &[u8], last: u32) -> Result<(u32, u32), Error> {
        let (mut first, mut prev) = (0, 0);
        let mut got = 0;
        let r = self.fill_with(data, &mut first, &mut prev, &mut got);
        let r = r.and_then(|_| if last != 0 && first != 0 { self.join(last, 1, first) } else { Ok(()) });
        if let Err(e) = r {
            self.cut(last, first, got);
            return Err(e);
        }
        Ok((first, prev))
    }

    /// Takes back the `n` clusters from `first` on linked after `last`.
    /// Those the chain may still name are never given out again.
    fn cut(&mut self, last: u32, first: u32, n: u32) {
        self.disk.renew();
        if last == 0 || self.join(last, 1, END).is_ok() {
            let _ = self.free(Chain { first, size: 0, run: false }, n);
        }
    }

    fn fill_with(&mut self, mut rest: &[u8], first: &mut u32, prev: &mut u32, got: &mut u32) -> Result<(), Error> {
        while !rest.is_empty() {
            let (c, n) = self.alloc(self.count(rest.len() as u64))?;
            let linked = self.join(c, n, END).and_then(|_| if *prev != 0 { self.join(*prev, 1, c) } else { Ok(()) });
            if let Err(e) = linked {
                self.disk.renew();
                if *prev == 0 || self.join(*prev, 1, END).is_ok() {
                    let _ = self.mark(c, n, false);
                }
                return Err(e);
            }
            if *first == 0 {
                *first = c;
            }
            *prev = c + n - 1;
            *got += n;
            let (now, after) = rest.split_at(rest.len().min(n as usize * self.bytes() as usize));
            let run = Chain { first: c, size: now.len() as u64, run: true };
            self.store(run, 0, now)?;
            rest = after;
        }
        Ok(())
    }

    /// Writes `data` at `offset` of `chain`, which holds as much.
    fn store(&mut self, chain: Chain, offset: u32, data: &[u8]) -> Result<(), Error> {
        self.pieces(chain, offset, data.len(), &mut |disk, lba, o, at, n| {
            if o == 0 && n >= SECTOR {
                return disk.write(lba, &data[at..at + n]).map_err(|_| Error::Io);
            }
            let mut s = [0; SECTOR];
            disk.read(lba, &mut s).map_err(|_| Error::Io)?;
            s[o..o + n].copy_from_slice(&data[at..at + n]);
            disk.write(lba, &s).map_err(|_| Error::Io)
        })
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let (mut dir, name) = self.split(path)?;
        let old = self.locate(&dir, name)?;
        if let Some(old) = &old {
            if old.folder() {
                return Err(Error::IsAFolder);
            }
            self.check(old.chain())?;
        } else if !valid_name(name) {
            return Err(Error::BadName);
        }
        let (first, _) = self.fill(data, 0)?;
        let chain = Chain { first, size: data.len() as u64, run: false };
        let done = match old {
            Some(mut set) => {
                set.point(chain);
                set.changed(self.stamp);
                self.save(&mut set)
            }
            None => self.fresh(name, ATTR_FILE, chain).and_then(|mut set| self.add(&mut dir, &mut set)),
        };
        if let Err(e) = done {
            self.cut(0, first, self.count(chain.size));
            return Err(e);
        }
        match old {
            Some(old) => self.free(old.chain(), self.count(old.chain().size)),
            None => Ok(()),
        }
    }

    fn append(&mut self, path: &str, data: &[u8], tail: Option<(u32, u64, u32)>) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        let Some(mut e) = self.locate(&dir, name)? else { return self.write(path, data) };
        if e.folder() {
            return Err(Error::IsAFolder);
        }
        if data.is_empty() {
            return Ok(());
        }
        let was = e.chain();
        // Room kept but never written would show what was there before.
        if e.valid() != was.size {
            return Err(Error::Broken);
        }
        let size = was.size.saturating_add(data.len() as u64);
        if size > u32::MAX as u64 {
            return Err(Error::Full);
        }
        // Its last cluster: where the last addition left it, or found.
        let last = match tail {
            Some((first, n, last)) if first == was.first && n == was.size && !was.run => last,
            _ => self.check(was)?,
        };
        self.unrun(&mut e)?;
        // New clusters go after it: it must end the chain.
        if last != 0 && self.next(last)?.is_some() {
            return Err(Error::Broken);
        }
        let bytes = self.bytes() as u64;
        let used = was.size - self.count(was.size).saturating_sub(1) as u64 * bytes;
        let fits = if last == 0 { 0 } else { (bytes - used).min(data.len() as u64) as usize };
        self.store(Chain { first: last, size: bytes, run: true }, used as u32, &data[..fits])?;
        let (first, end) = self.fill(&data[fits..], last)?;
        e.point(Chain { first: if last == 0 { first } else { was.first }, size, run: false });
        e.changed(self.stamp);
        if let Err(err) = self.save(&mut e) {
            if first != 0 {
                self.cut(last, first, self.count((data.len() - fits) as u64));
            }
            return Err(err);
        }
        self.tail = Some((e.chain().first, size, if first == 0 { last } else { end }));
        Ok(())
    }

    fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        let mut e = self.locate(&dir, name)?.ok_or(Error::NotFound)?;
        if e.folder() {
            return Err(Error::IsAFolder);
        }
        if offset as u64 + data.len() as u64 > e.chain().size {
            return Err(Error::Outside);
        }
        if data.is_empty() {
            return Ok(());
        }
        // Room kept but never written would show what was there before.
        if e.valid() != e.chain().size {
            return Err(Error::Broken);
        }
        self.check(e.chain())?;
        self.store(e.chain(), offset, data)?;
        e.changed(self.stamp);
        self.save(&mut e)
    }

    fn make_folder(&mut self, path: &str) -> Result<(), Error> {
        let (mut dir, name) = self.split(path)?;
        if self.locate(&dir, name)?.is_some() {
            return Err(Error::Exists);
        }
        if !valid_name(name) {
            return Err(Error::BadName);
        }
        let (c, _) = self.alloc(1)?;
        let chain = Chain { first: c, size: self.bytes() as u64, run: false };
        let made = self.zero(c).and_then(|_| self.join(c, 1, END)).and_then(|_| self.fresh(name, ATTR_FOLDER, chain));
        let made = made.and_then(|mut set| self.add(&mut dir, &mut set));
        if made.is_err() {
            self.disk.renew();
            let _ = self.mark(c, 1, false);
        }
        made
    }

    fn delete(&mut self, path: &str) -> Result<(), Error> {
        let (dir, name) = self.split(path)?;
        let e = self.locate(&dir, name)?.ok_or(Error::NotFound)?;
        self.check(e.chain())?;
        if e.folder() {
            let mut empty = true;
            self.walk(&e, &mut |_| {
                empty = false;
                false
            })?;
            if !empty {
                return Err(Error::NotEmpty);
            }
        }
        self.unlink(&e)?;
        self.free(e.chain(), self.count(e.chain().size))
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        let (fdir, fname) = self.split(from)?;
        let (mut tdir, tname) = self.split(to)?;
        let old = self.locate(&fdir, fname)?.ok_or(Error::NotFound)?;
        if !valid_name(tname) {
            return Err(Error::BadName);
        }
        // Into itself, or what it holds: its folder is on the way there.
        if old.folder() {
            let mut at = Set::NONE;
            let parent = to.trim_matches('/').rsplit_once('/').map_or("", |(p, _)| p);
            for name in parent.split('/').filter(|n| !n.is_empty()) {
                at = self.locate(&at, name)?.ok_or(Error::NotFound)?;
                if at.slots[0] == old.slots[0] {
                    return Err(Error::IntoItself);
                }
            }
        }
        let itself = match self.locate(&tdir, tname)? {
            // Only its name's case changes.
            Some(other) if other.slots[0] == old.slots[0] => true,
            Some(_) => return Err(Error::Exists),
            None => false,
        };
        let mut up = [0; 255];
        let n = self.up(tname, &mut up)?;
        let mut new = Set::new(tname, &up[..n], old.raw[0]);
        // Where its bytes are, as it was.
        new.raw[1][1] = old.raw[1][1];
        new.raw[1][8..].copy_from_slice(&old.raw[1][8..]);
        if itself {
            self.unlink(&old)?;
            return self.add(&mut tdir, &mut new).inspect_err(|_| {
                self.disk.renew();
                let _ = self.save(&mut { old });
            });
        }
        // The new name first: until the old one goes, both name it (which
        // a check mends), rather than neither.
        self.add(&mut tdir, &mut new)?;
        self.disk.renew();
        self.unlink(&old).inspect_err(|_| {
            // Two names on one chain are not left, if the old one is whole.
            self.disk.renew();
            if self.save(&mut { old }).is_ok() {
                let _ = self.unlink(&new);
            }
        })
    }
}
