//! The disk sectors jinxed keeps in memory: a two-way set-associative cache
//! (a sector can sit in one of two slots of its set; a new one takes the
//! slot used least recently). Programs read their files a page at a time,
//! each read walking the path from the root again: the folders' sectors
//! stay here while big files stream past them.

use crate::storage::SECTOR;

/// The smallest cache made: 4 MiB.
pub const MIN_SLOTS: usize = 8192;

/// Sectors to keep on a PC with `ram` bytes: 1/32 of it, 4 to 64 MiB.
pub fn slots_for(ram: u64) -> usize {
    (ram / 32).clamp(4 << 20, 64 << 20) as usize / SECTOR
}

/// Two slots; all zeros when empty.
#[derive(Clone, Copy)]
pub struct Set {
    /// Per way: the sector it holds, plus one (0: empty).
    tags: [u64; 2],
    /// The way (0 or 1) used last.
    recent: u64,
}

impl Set {
    pub const EMPTY: Set = Set { tags: [0; 2], recent: 0 };
}

pub struct Cache<'a> {
    sets: &'a mut [Set],
    /// The sectors, two a set.
    bytes: &'a mut [u8],
}

impl<'a> Cache<'a> {
    /// No cache: every sector is read from the disk.
    pub const fn none() -> Cache<'a> {
        Cache { sets: &mut [], bytes: &mut [] }
    }

    /// A cache in `sets` (all empty) and `bytes`, two sectors for each set.
    pub fn new(sets: &'a mut [Set], bytes: &'a mut [u8]) -> Cache<'a> {
        assert!(bytes.len() == sets.len() * 2 * SECTOR);
        Cache { sets, bytes }
    }

    /// Forgets every sector: the disk may not be as it was.
    pub fn clear(&mut self) {
        self.sets.fill(Set::EMPTY);
    }

    /// The set of `lba` (no set for the one sector that has no tag).
    fn set(&self, lba: u64) -> Option<usize> {
        (!self.sets.is_empty() && lba != u64::MAX).then(|| (lba % self.sets.len() as u64) as usize)
    }

    /// The slot holding `lba`, if any (now the most recently used).
    fn find(&mut self, lba: u64) -> Option<usize> {
        let set = self.set(lba)?;
        let s = &mut self.sets[set];
        let way = s.tags.iter().position(|&t| t == lba + 1)?;
        s.recent = way as u64;
        Some(set * 2 + way)
    }

    /// The slot `lba` goes to (its own if there, else the least recently
    /// used of its set), now marked as holding it. The caller fills it.
    fn take(&mut self, lba: u64) -> Option<usize> {
        if let Some(s) = self.find(lba) {
            return Some(s);
        }
        let set = self.set(lba)?;
        let s = &mut self.sets[set];
        let way = 1 - s.recent as usize;
        s.tags[way] = lba + 1;
        s.recent = way as u64;
        Some(set * 2 + way)
    }

    /// `lba` is not to be trusted any more (a write that failed).
    fn forget(&mut self, lba: u64) {
        if let Some(s) = self.find(lba) {
            self.sets[s / 2].tags[s % 2] = 0;
        }
    }

    /// Keeps the sectors `buf` from `lba` on.
    fn keep(&mut self, lba: u64, buf: &[u8]) {
        for (k, b) in buf.chunks_exact(SECTOR).enumerate() {
            if let Some(s) = self.take(lba + k as u64) {
                self.bytes[s * SECTOR..][..SECTOR].copy_from_slice(b);
            }
        }
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors): those
    /// kept here from memory, each run of the others with one call of
    /// `disk(lba, buf)`.
    pub fn read<E>(&mut self, lba: u64, buf: &mut [u8], mut disk: impl FnMut(u64, &mut [u8]) -> Result<(), E>) -> Result<(), E> {
        let n = buf.len() / SECTOR;
        let mut k = 0;
        while k < n {
            if let Some(s) = self.find(lba + k as u64) {
                buf[k * SECTOR..][..SECTOR].copy_from_slice(&self.bytes[s * SECTOR..][..SECTOR]);
                k += 1;
                continue;
            }
            let from = k;
            k += 1;
            while k < n && self.find(lba + k as u64).is_none() {
                k += 1;
            }
            let run = &mut buf[from * SECTOR..k * SECTOR];
            disk(lba + from as u64, run)?;
            self.keep(lba + from as u64, run);
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from `lba` on with one call of
    /// `disk(lba, buf)`, and keeps the sectors.
    pub fn write<E>(&mut self, lba: u64, buf: &[u8], disk: impl FnOnce(u64, &[u8]) -> Result<(), E>) -> Result<(), E> {
        let r = disk(lba, buf);
        match r {
            Ok(()) => self.keep(lba, buf),
            // What the disk holds now is not known.
            Err(_) => (0..buf.len() / SECTOR).for_each(|k| self.forget(lba + k as u64)),
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(slots: usize) -> Cache<'static> {
        Cache::new(vec![Set::EMPTY; slots / 2].leak(), vec![0; slots * SECTOR].leak())
    }

    #[test]
    fn a_sector_taken_is_found_again() {
        let mut c = cache(16);
        assert_eq!(c.find(5), None);
        let s = c.take(5).unwrap();
        assert_eq!(c.find(5), Some(s));
        assert_eq!(c.take(5), Some(s));
        assert_eq!(c.find(6), None);
    }

    #[test]
    fn two_sectors_share_a_set_and_the_least_recent_goes() {
        let mut c = cache(16); // 8 sets
        let a = c.take(1).unwrap();
        let b = c.take(9).unwrap();
        assert_ne!(a, b);
        assert_eq!((c.find(1), c.find(9)), (Some(a), Some(b)));
        // 1 used last: 17 takes 9's slot.
        c.find(1);
        assert_eq!(c.take(17), Some(b));
        assert_eq!((c.find(1), c.find(9), c.find(17)), (Some(a), None, Some(b)));
    }

    #[test]
    fn a_folder_read_often_stays_while_a_file_streams() {
        let mut c = cache(64);
        let folder = 3;
        c.take(folder);
        for lba in 1000..5000 {
            c.find(folder);
            c.take(lba);
        }
        assert!(c.find(folder).is_some());
    }

    #[test]
    fn forgotten_and_impossible_sectors() {
        let mut c = cache(16);
        c.take(4);
        c.forget(4);
        assert_eq!(c.find(4), None);
        assert_eq!(c.take(u64::MAX), None);
        assert_eq!(cache(0).take(4), None);
        assert_eq!(Cache::none().take(4), None);
    }

    /// A disk whose sector n is full of n + `version`; it lists its calls,
    /// and cannot read or write sector `bad`.
    struct Fake {
        version: u8,
        bad: u64,
        calls: Vec<(u64, usize)>,
    }

    impl Fake {
        fn call(&mut self, lba: u64, len: usize) -> Result<(), ()> {
            self.calls.push((lba, len / SECTOR));
            if (lba..lba + (len / SECTOR) as u64).contains(&self.bad) { Err(()) } else { Ok(()) }
        }

        fn read(&mut self, c: &mut Cache, lba: u64, n: usize) -> Result<Vec<u8>, ()> {
            let mut buf = vec![0xEE; n * SECTOR];
            c.read(lba, &mut buf, |lba, out| {
                self.call(lba, out.len())?;
                for (k, s) in out.chunks_exact_mut(SECTOR).enumerate() {
                    s.fill((lba as u8).wrapping_add(k as u8).wrapping_add(self.version));
                }
                Ok(())
            })?;
            Ok(buf.chunks_exact(SECTOR).map(|s| if s.iter().all(|&b| b == s[0]) { s[0] } else { 0xEE }).collect())
        }
    }

    #[test]
    fn runs_come_from_the_disk_in_one_call_and_kept_sectors_from_memory() {
        let mut c = cache(64);
        let mut d = Fake { version: 0, bad: u64::MAX, calls: vec![] };
        assert_eq!(d.read(&mut c, 12, 2).unwrap(), [12, 13]);
        assert_eq!(d.read(&mut c, 15, 1).unwrap(), [15]);
        d.version = 100; // what the disk gives from now on
        assert_eq!(d.read(&mut c, 10, 8).unwrap(), [110, 111, 12, 13, 114, 15, 116, 117]);
        assert_eq!(d.calls, [(12, 2), (15, 1), (10, 2), (14, 1), (16, 2)]);
        d.calls.clear();
        assert_eq!(d.read(&mut c, 10, 8).unwrap(), [110, 111, 12, 13, 114, 15, 116, 117]);
        assert_eq!(d.calls, []);
    }

    #[test]
    fn a_run_longer_than_the_cache_is_right() {
        let mut c = cache(16);
        let mut d = Fake { version: 0, bad: u64::MAX, calls: vec![] };
        for lba in [100, 90, 95] {
            let want: Vec<u8> = (lba as u8..lba as u8 + 40).collect();
            assert_eq!(d.read(&mut c, lba, 40).unwrap(), want);
        }
        let mut none = Cache::none();
        assert_eq!(d.read(&mut none, 3, 2).unwrap(), [3, 4]);
    }

    #[test]
    fn what_is_written_is_kept_and_a_failed_write_forgets_the_whole_run() {
        let mut c = cache(64);
        let mut d = Fake { version: 0, bad: u64::MAX, calls: vec![] };
        c.write(20, &[7; 3 * SECTOR], |lba, b| d.call(lba, b.len())).unwrap();
        assert_eq!(d.calls, [(20, 3)]);
        assert_eq!(d.read(&mut c, 20, 3).unwrap(), [7, 7, 7]);
        assert_eq!(d.calls.len(), 1);
        d.bad = 21;
        c.write(20, &[8; 3 * SECTOR], |lba, b| d.call(lba, b.len())).unwrap_err();
        d.bad = u64::MAX;
        assert_eq!(d.read(&mut c, 20, 3).unwrap(), [20, 21, 22]);
    }

    #[test]
    fn a_failed_read_keeps_nothing() {
        let mut c = cache(64);
        let mut d = Fake { version: 0, bad: 5, calls: vec![] };
        d.read(&mut c, 4, 3).unwrap_err();
        assert_eq!((c.find(4), c.find(5), c.find(6)), (None, None, None));
    }

    #[test]
    fn the_size_follows_the_memory() {
        const MIB: u64 = 1 << 20;
        assert_eq!(slots_for(0), MIN_SLOTS);
        assert_eq!(slots_for(128 * MIB), MIN_SLOTS);
        assert_eq!(slots_for(512 * MIB), 4 * MIN_SLOTS);
        assert_eq!(slots_for(64 << 30), 16 * MIN_SLOTS);
    }
}
