//! Which disk sectors kiro keeps in memory, and where: a two-way
//! set-associative cache (a sector can sit in one of two slots of its set;
//! a new one takes the slot used least recently). This only tracks slots;
//! the caller keeps the bytes. Programs read their files a page at a time,
//! each read walking the path from the root again: the folders' sectors
//! stay here while big files stream past them.

/// Most slots (8192 sectors: 4 MiB).
pub const SLOTS: usize = 8192;

pub struct Cache {
    /// Per slot: the sector it holds, plus one (0: empty).
    tags: [u32; SLOTS],
    /// Per set: the way (0 or 1) used last.
    recent: [u8; SLOTS / 2],
    /// Slots in use (even; 0: no cache).
    len: usize,
}

impl Cache {
    pub const fn new() -> Cache {
        Cache { tags: [0; SLOTS], recent: [0; SLOTS / 2], len: 0 }
    }

    /// Uses `n` slots (at most `SLOTS`), all empty.
    pub fn set_len(&mut self, n: usize) {
        self.len = n.min(SLOTS) & !1;
        self.tags.fill(0);
        self.recent.fill(0);
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// The set of `lba` (no set for the one sector that has no tag).
    fn set(&self, lba: u32) -> Option<usize> {
        (self.len > 0 && lba != u32::MAX).then(|| lba as usize % (self.len / 2))
    }

    /// The slot holding `lba`, if any (now the most recently used).
    pub fn find(&mut self, lba: u32) -> Option<usize> {
        let set = self.set(lba)?;
        let way = (0..2).find(|&w| self.tags[set * 2 + w] == lba + 1)?;
        self.recent[set] = way as u8;
        Some(set * 2 + way)
    }

    /// The slot `lba` goes to (its own if there, else the least recently
    /// used of its set), now marked as holding it. The caller fills it.
    pub fn take(&mut self, lba: u32) -> Option<usize> {
        if let Some(s) = self.find(lba) {
            return Some(s);
        }
        let set = self.set(lba)?;
        let way = 1 - self.recent[set] as usize;
        self.tags[set * 2 + way] = lba + 1;
        self.recent[set] = way as u8;
        Some(set * 2 + way)
    }

    /// `lba` is not to be trusted any more (a write that failed).
    pub fn forget(&mut self, lba: u32) {
        if let Some(s) = self.find(lba) {
            self.tags[s] = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(n: usize) -> Box<Cache> {
        let mut c = Box::new(Cache::new());
        c.set_len(n);
        c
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
        assert_eq!(c.take(u32::MAX), None);
        let mut none = cache(0);
        assert_eq!(none.take(4), None);
        let mut odd = cache(7);
        assert_eq!(odd.len(), 6);
        for lba in 0..100 {
            assert!(odd.take(lba).unwrap() < 6);
        }
        assert_eq!(cache(1 << 20).len(), SLOTS);
    }
}
