//! Locks on files: `flock`, `fcntl` (POSIX) and open file description
//! locks. POSIX ones belong to a process, the others to an open file
//! (`opens`); `flock`'s and the other two do not see one another.
//!
//! A lock names the open file it was taken through, whose path follows
//! renames: that says which file it is on.

use super::abi::{EDEADLK, EINVAL, ENOLCK, EOVERFLOW};

pub const MAX: usize = 1024;
/// Most of them the programs of one `by` may have.
pub const APART_MAX: usize = 256;
/// The last byte a lock may reach (`l_len` 0: to the end, however far).
pub const END: u64 = i64::MAX as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Nobody,
    /// `F_SETLK`: the process with this id.
    Process(u32),
    /// `F_OFD_SETLK`: this open file.
    Open(u16),
    /// `flock`: this open file.
    Flock(u16),
}

impl Owner {
    fn is_flock(self) -> bool {
        matches!(self, Owner::Flock(_))
    }
}

/// Bytes `start` to `last` of the file open as `file`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lock {
    pub owner: Owner,
    pub file: u16,
    pub write: bool,
    pub start: u64,
    pub last: u64,
    /// The programs kept apart it counts for (0: those that are not).
    pub by: u64,
}

pub struct Locks {
    all: [Lock; MAX],
    n: usize,
}

const FREE: Lock = Lock { owner: Owner::Nobody, file: 0, write: false, start: 0, last: 0, by: 0 };

impl Locks {
    pub const fn new() -> Locks {
        Locks { all: [FREE; MAX], n: 0 }
    }

    pub fn all(&self) -> &[Lock] {
        &self.all[..self.n]
    }

    /// What keeps `want` from being given. `same`: is it the same file as
    /// `want`'s?
    pub fn conflict(&self, want: &Lock, same: impl Fn(u16) -> bool) -> Option<Lock> {
        self.all()
            .iter()
            .filter(|l| {
                l.owner != want.owner
                    && l.owner.is_flock() == want.owner.is_flock()
                    && (l.write || want.write)
                    && l.start <= want.last
                    && want.start <= l.last
                    && same(l.file)
            })
            .min_by_key(|l| l.start)
            .copied()
    }

    /// Takes the bytes of `cut` from the locks of its owner, then gives
    /// `cut` itself if `lock` (no `conflict`: the caller looked). Nothing
    /// changes when there is no room.
    pub fn set(&mut self, cut: &Lock, lock: bool, same: impl Fn(u16) -> bool) -> Result<(), i64> {
        // One around all of it becomes two; and there is the new one.
        let around = self.all().iter().any(|l| l.owner == cut.owner && l.start < cut.start && cut.last < l.last && same(l.file));
        let more = lock as usize + around as usize;
        if self.n + more > MAX || cut.by != 0 && self.all().iter().filter(|l| l.by == cut.by).count() + more > APART_MAX {
            return Err(-ENOLCK);
        }
        let mut new = *cut;
        let mut i = 0;
        while i < self.n {
            let l = self.all[i];
            if l.owner != cut.owner || !same(l.file) {
                i += 1;
                continue;
            }
            // One of the same kind that touches it joins it.
            if lock && l.write == cut.write && l.start <= new.last.saturating_add(1) && new.start <= l.last.saturating_add(1) {
                (new.start, new.last) = (new.start.min(l.start), new.last.max(l.last));
                self.remove(i);
                continue;
            }
            if l.start > cut.last || cut.start > l.last {
                i += 1;
                continue;
            }
            self.remove(i);
            if l.start < cut.start {
                self.push(Lock { last: cut.start - 1, ..l });
            }
            if l.last > cut.last {
                self.push(Lock { start: cut.last + 1, ..l });
            }
        }
        if lock {
            self.push(new);
        }
        Ok(())
    }

    fn push(&mut self, l: Lock) {
        self.all[self.n] = l;
        self.n += 1;
    }

    fn remove(&mut self, i: usize) {
        self.n -= 1;
        self.all[i] = self.all[self.n];
    }

    /// Drops the locks `gone` says go; true if there were any.
    pub fn drop(&mut self, gone: impl Fn(&Lock) -> bool) -> bool {
        let before = self.n;
        let mut i = 0;
        while i < self.n {
            if gone(&self.all[i]) {
                self.remove(i);
            } else {
                i += 1;
            }
        }
        self.n != before
    }
}

/// The bytes a `struct flock` names: from `base` (0, the offset or the
/// file's size) and `start`, `len` of them (before it if negative).
pub fn range(base: u64, start: i64, len: i64) -> Result<(u64, u64), i64> {
    let from = i64::try_from(base).ok().and_then(|b| b.checked_add(start)).ok_or(-EOVERFLOW)?;
    let (from, last) = match len {
        0 => (from, END as i64),
        1.. => (from, from.checked_add(len - 1).ok_or(-EOVERFLOW)?),
        _ => (from.checked_add(len).ok_or(-EINVAL)?, from - 1),
    };
    if from < 0 || last < from {
        return Err(-EINVAL);
    }
    Ok((from as u64, last as u64))
}

/// Would process `me`, waiting for `holder`, wait for itself? `waits`:
/// the processes waiting, each with the one it waits for.
pub fn deadlock(me: u32, holder: u32, waits: &[(u32, u32)]) -> Result<(), i64> {
    let mut at = holder;
    for _ in 0..=waits.len() {
        if at == me {
            return Err(-EDEADLK);
        }
        match waits.iter().find(|w| w.0 == at) {
            Some(w) => at = w.1,
            None => return Ok(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    const A: Owner = Owner::Process(1);
    const B: Owner = Owner::Process(2);

    fn lock(owner: Owner, write: bool, start: u64, last: u64) -> Lock {
        Lock { owner, file: 0, write, start, last, by: 0 }
    }

    fn held(t: &Locks, owner: Owner) -> Vec<(bool, u64, u64)> {
        let mut v: Vec<_> = t.all().iter().filter(|l| l.owner == owner).map(|l| (l.write, l.start, l.last)).collect();
        v.sort_by_key(|l| l.1);
        v
    }

    #[test]
    fn programs_kept_apart_leave_locks_to_the_others() {
        let mut t = Locks::new();
        let mut apart = 0;
        while t.set(&Lock { by: 7, ..lock(A, true, apart * 2, apart * 2) }, true, |_| true).is_ok() {
            apart += 1;
        }
        assert_eq!(apart, APART_MAX as u64);
        // One in the middle would make two of one; giving some back does not.
        assert_eq!(t.set(&Lock { by: 7, ..lock(A, true, 0, 2) }, false, |_| true), Ok(()));
        for k in 0..(MAX - APART_MAX) as u64 {
            assert_eq!(t.set(&lock(B, true, 10_000 + k * 2, 10_000 + k * 2), true, |_| true), Ok(()));
        }
    }

    #[test]
    fn ranges_split_and_join() {
        let mut t = Locks::new();
        let same = |_| true;
        t.set(&lock(A, true, 0, 99), true, same).unwrap();
        t.set(&lock(A, false, 10, 19), true, same).unwrap();
        assert_eq!(held(&t, A), [(true, 0, 9), (false, 10, 19), (true, 20, 99)]);
        t.set(&lock(A, true, 10, 19), true, same).unwrap();
        assert_eq!(held(&t, A), [(true, 0, 99)], "joined again");
        t.set(&lock(A, true, 50, END), false, same).unwrap();
        assert_eq!(held(&t, A), [(true, 0, 49)]);
        assert!(t.conflict(&lock(B, false, 49, 60), same).is_some());
        t.set(&lock(A, false, 20, 29), true, same).unwrap();
        assert_eq!(t.conflict(&lock(B, true, 0, END), same).unwrap().start, t.all().iter().map(|l| l.start).min().unwrap(), "the first in the file");
        assert!(t.conflict(&lock(B, false, 50, 60), same).is_none());
        assert!(t.conflict(&lock(A, true, 0, 60), same).is_none(), "its own");
        assert!(t.conflict(&lock(B, true, 0, 60), |_| false).is_none(), "another file");
        t.set(&lock(A, false, 0, 49), true, same).unwrap();
        assert!(t.conflict(&lock(B, false, 0, 9), same).is_none(), "both read");
        t.set(&lock(B, false, 0, 9), true, same).unwrap();
        assert!(t.conflict(&lock(A, true, 0, 9), same).is_some());
        assert!(t.drop(|l| l.owner == A) && !t.drop(|l| l.owner == A));
        assert_eq!((held(&t, A).len(), held(&t, B).len()), (0, 1));
    }

    #[test]
    fn flock_and_fcntl_do_not_see_one_another() {
        let mut t = Locks::new();
        t.set(&lock(Owner::Flock(3), true, 0, END), true, |_| true).unwrap();
        assert!(t.conflict(&lock(A, true, 0, 9), |_| true).is_none());
        assert!(t.conflict(&lock(Owner::Open(3), true, 0, 9), |_| true).is_none());
        assert!(t.conflict(&lock(Owner::Flock(4), false, 0, END), |_| true).is_some());
        t.set(&lock(A, true, 0, 9), true, |_| true).unwrap();
        assert!(t.conflict(&lock(Owner::Open(3), true, 0, 9), |_| true).is_some());
    }

    #[test]
    fn full_table_changes_nothing() {
        let mut t = Locks::new();
        let mut n = 0;
        while t.set(&lock(A, true, n * 2, n * 2), true, |_| true).is_ok() {
            n += 1;
        }
        assert_eq!((n as usize, held(&t, A).len()), (MAX, MAX));
        t.set(&lock(A, true, 0, 0), false, |_| true).expect("giving one back needs no room");
        t.set(&lock(B, true, 100, 199), true, |_| false).unwrap();
        assert_eq!(t.set(&lock(B, true, 150, 150), false, |_| true), Err(-ENOLCK), "two halves do");
        assert_eq!(held(&t, B), [(true, 100, 199)]);
    }

    #[test]
    fn ranges_programs_give() {
        assert_eq!(range(0, 5, 0), Ok((5, END)));
        assert_eq!(range(10, -3, 4), Ok((7, 10)));
        assert_eq!(range(10, 0, -4), Ok((6, 9)));
        assert_eq!(range(0, -1, 5), Err(-EINVAL));
        assert_eq!(range(0, 0, -1), Err(-EINVAL));
        assert_eq!(range(0, i64::MAX, 2), Err(-EOVERFLOW));
        assert_eq!(range(u64::MAX, 0, 1), Err(-EOVERFLOW));
        assert_eq!(range(0, 0, i64::MIN), Err(-EINVAL));
        assert_eq!(range(0, i64::MIN, i64::MIN), Err(-EINVAL));
    }

    #[test]
    fn who_waits_for_whom() {
        assert_eq!(deadlock(1, 2, &[]), Ok(()));
        assert_eq!(deadlock(1, 2, &[(2, 3), (3, 1)]), Err(-EDEADLK));
        assert_eq!(deadlock(1, 2, &[(2, 3), (3, 4)]), Ok(()));
        assert_eq!(deadlock(1, 2, &[(2, 3), (3, 2)]), Ok(()), "a ring without it ends");
    }
}
