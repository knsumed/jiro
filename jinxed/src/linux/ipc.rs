//! What Linux programs share by number or by name: the letters in a message
//! queue (System V's and POSIX's), and the counters of a semaphore set.

use super::abi::ERANGE;
use super::PAGE;

/// Things of each sort at once.
pub const MAX: usize = 32;
/// Most bytes of a System V queue's letters, and of one letter (MSGMNB,
/// MSGMAX).
pub const QUEUE_BYTES: u64 = 16384;
pub const LETTER_MAX: u64 = 8192;
/// Most letters in a POSIX queue, and bytes in a letter, as on Linux; and
/// what `mq_open` takes if it is not told.
pub const MQ_LETTERS: u64 = 10;
pub const MQ_SIZE: u64 = 8192;
/// Most bytes of a shared memory segment (what a memfd may hold).
pub const SHM_BYTES: u64 = 256 << 20;
/// Semaphores in a set (they fill a page), and operations in one call
/// (`/proc/sys/kernel/sem` says them too).
pub const SET_MAX: usize = PAGE as usize / size_of::<Sem>();
pub const OPS_MAX: usize = 100;

/// Bytes a letter takes besides its own.
pub const HEAD: usize = 16;
/// Room a letter of `len` bytes takes.
pub const fn room(len: usize) -> usize {
    HEAD + len.next_multiple_of(8)
}

/// Which letter to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// The oldest (`msgtyp` 0), or the oldest of this kind, or not of it.
    First,
    Kind(i64),
    Not(i64),
    /// Of the lowest kind up to this one, the oldest.
    UpTo(i64),
    /// Of the highest kind, the oldest (POSIX: the most urgent).
    Highest,
    /// The `n`th, to look at (MSG_COPY).
    Nth(u64),
}

/// How much is in a queue; the letters are in a buffer of its own, one after
/// another: kind, length, bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Letters {
    /// Letters, their bytes, and those of the buffer in use.
    pub count: u64,
    pub bytes: u64,
    used: usize,
}

impl Letters {
    pub const EMPTY: Letters = Letters { count: 0, bytes: 0, used: 0 };

    /// Puts a letter behind the others; false: no room.
    pub fn add(&mut self, buf: &mut [u8], kind: i64, data: &[u8]) -> bool {
        let Some(to) = buf.get_mut(self.used..).and_then(|b| b.get_mut(..room(data.len()))) else { return false };
        to[..8].copy_from_slice(&kind.to_le_bytes());
        to[8..HEAD].copy_from_slice(&(data.len() as u64).to_le_bytes());
        to[HEAD..HEAD + data.len()].copy_from_slice(data);
        self.used += room(data.len());
        self.count += 1;
        self.bytes += data.len() as u64;
        true
    }

    /// Each letter: where it is, its kind, its length.
    fn each<'a>(&self, buf: &'a [u8]) -> impl Iterator<Item = (usize, i64, usize)> + 'a {
        let (mut at, end) = (0, self.used);
        core::iter::from_fn(move || {
            let head = buf.get(at..at + HEAD).filter(|_| at < end)?;
            let kind = i64::from_le_bytes(head[..8].try_into().unwrap());
            let len = u64::from_le_bytes(head[8..].try_into().unwrap()) as usize;
            let this = (at, kind, len);
            at += room(len);
            Some(this)
        })
    }

    /// The letter `want` asks for: where it is, its kind, its bytes.
    pub fn find<'a>(&self, buf: &'a [u8], want: Want) -> Option<(usize, i64, &'a [u8])> {
        let mut all = self.each(buf);
        // `min_by_key` takes the first of equals.
        let (at, kind, len) = match want {
            Want::First => all.next(),
            Want::Kind(k) => all.find(|l| l.1 == k),
            Want::Not(k) => all.find(|l| l.1 != k),
            Want::UpTo(k) => all.filter(|l| l.1 <= k).min_by_key(|l| l.1),
            Want::Highest => all.min_by_key(|l| core::cmp::Reverse(l.1)),
            Want::Nth(n) => all.nth(usize::try_from(n).ok()?),
        }?;
        Some((at, kind, &buf[at + HEAD..at + HEAD + len]))
    }

    /// Takes away the letter at `at` (from `find`).
    pub fn remove(&mut self, buf: &mut [u8], at: usize) {
        let Some((_, _, len)) = self.each(buf).find(|l| l.0 == at) else { return };
        buf.copy_within(at + room(len)..self.used, at);
        self.used -= room(len);
        self.count -= 1;
        self.bytes -= len as u64;
    }
}

/// The highest value of a semaphore (SEMVMX).
pub const SEM_MAX: i32 = 32767;

/// A semaphore: its value, and who changed it last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Sem {
    pub value: u32,
    pub pid: u32,
}

/// `struct sembuf`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Op {
    pub num: u16,
    pub op: i16,
    pub flags: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tried {
    Done,
    /// The operation that cannot be done now (none was).
    Wait(Op),
}

/// Does all of `ops` or none; each `num` is one of `sems`.
pub fn operate(sems: &mut [Sem], ops: &[Op], pid: u32) -> Result<Tried, i64> {
    let mut stop = None;
    let mut done = 0;
    for o in ops {
        let s = &mut sems[o.num as usize];
        let v = s.value as i32 + o.op as i32;
        if v > SEM_MAX {
            stop = Some(Err(-ERANGE));
        } else if v < 0 || o.op == 0 && s.value != 0 {
            stop = Some(Ok(Tried::Wait(*o)));
        }
        if stop.is_some() {
            break;
        }
        s.value = v as u32;
        done += 1;
    }
    if let Some(s) = stop {
        for o in ops[..done].iter().rev() {
            let s = &mut sems[o.num as usize];
            s.value = (s.value as i32 - o.op as i32) as u32;
        }
        return s;
    }
    for o in ops {
        sems[o.num as usize].pid = pid;
    }
    Ok(Tried::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(l: &Letters, buf: &[u8]) -> std::vec::Vec<i64> {
        l.each(buf).map(|l| l.1).collect()
    }

    #[test]
    fn letters_are_taken_in_every_order() {
        let mut buf = [0u8; 256];
        let mut l = Letters::EMPTY;
        for (k, text) in [(3, "three"), (1, "a"), (3, ""), (2, "exactly8")] {
            assert!(l.add(&mut buf, k, text.as_bytes()));
        }
        assert_eq!((l.count, l.bytes), (4, 14));
        let get = |w| l.find(&buf, w).map(|(_, k, b)| (k, b));
        assert_eq!(get(Want::First), Some((3, &b"three"[..])));
        assert_eq!(get(Want::Kind(2)), Some((2, &b"exactly8"[..])));
        assert_eq!(get(Want::Not(3)), Some((1, &b"a"[..])));
        assert_eq!(get(Want::UpTo(2)), Some((1, &b"a"[..])));
        assert_eq!(get(Want::UpTo(0)), None);
        assert_eq!(get(Want::Highest), Some((3, &b"three"[..])));
        assert_eq!(get(Want::Nth(2)), Some((3, &b""[..])));
        assert_eq!(get(Want::Nth(u64::MAX)), None);
        let at = l.find(&buf, Want::Kind(1)).unwrap().0;
        l.remove(&mut buf, at);
        assert_eq!(kinds(&l, &buf), [3, 3, 2]);
        while let Some((at, ..)) = l.find(&buf, Want::First) {
            l.remove(&mut buf, at);
        }
        assert_eq!(l, Letters::EMPTY);
    }

    #[test]
    fn proc_tells_the_limits() {
        let told = [SET_MAX, SET_MAX * MAX, OPS_MAX, MAX].map(|n| std::format!("{n}")).join("\t") + "\n";
        let is = |n: &super::super::procfs::Node| matches!(n.what, super::super::procfs::What::Text(t) if t == told);
        assert!(super::super::procfs::find("/proc/sys/kernel/sem").is_some_and(|n| is(&n)));
    }

    #[test]
    fn a_full_queue_takes_no_more() {
        let mut buf = [0u8; 100];
        let mut l = Letters::EMPTY;
        assert!(!l.add(&mut buf, 1, &[0; 85]));
        assert!(l.add(&mut buf, 1, &[7; 64]));
        assert!(!l.add(&mut buf, 1, &[0; 5]));
        assert!(l.add(&mut buf, 2, &[]));
        assert!(!l.add(&mut buf, 1, &[]));
        assert_eq!(l.find(&buf, Want::First).unwrap().2, [7; 64]);
    }

    #[test]
    fn semaphores_change_all_or_none() {
        let op = |num, op| Op { num, op, flags: 0 };
        let mut s = [Sem { value: 1, pid: 0 }, Sem::default()];
        assert_eq!(operate(&mut s, &[op(0, -1), op(1, -1)], 5), Ok(Tried::Wait(op(1, -1))));
        assert_eq!(s, [Sem { value: 1, pid: 0 }, Sem::default()]);
        // The same one twice.
        assert_eq!(operate(&mut s, &[op(0, -1), op(0, 0), op(0, 1), op(1, 2)], 5), Ok(Tried::Done));
        assert_eq!(s, [Sem { value: 1, pid: 5 }, Sem { value: 2, pid: 5 }]);
        assert_eq!(operate(&mut s, &[op(1, 0)], 6), Ok(Tried::Wait(op(1, 0))));
        assert_eq!(operate(&mut s, &[op(0, 5), op(1, 32766)], 6), Err(-ERANGE));
        assert_eq!(s[0].value, 1);
        assert_eq!(operate(&mut s, &[op(0, i16::MIN)], 6), Ok(Tried::Wait(op(0, i16::MIN))));
    }
}
