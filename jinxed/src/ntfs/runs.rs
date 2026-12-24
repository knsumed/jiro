//! Mapping pairs: where the clusters of an attribute are on the volume.
//! Each pair is a header (how many bytes each number has), a length, and
//! how far it starts from where the one before did, or nothing: a hole,
//! which reads as zeros.

use super::*;

#[derive(Clone, Copy)]
struct Run {
    /// The attribute's cluster it ends before.
    end: u32,
    /// The volume's cluster it starts at; `HOLE` for none.
    lcn: u32,
}

const HOLE: u32 = u32::MAX;

/// Runs one after the other, from the attribute's cluster `first` on.
pub struct Runs<const N: usize> {
    runs: [Run; N],
    n: usize,
    first: u32,
}

impl<const N: usize> Runs<N> {
    /// None yet, from cluster `first` on.
    pub fn clear(&mut self, first: u32) {
        self.n = 0;
        self.first = first;
    }

    /// The cluster after the last one told of.
    pub fn end(&self) -> u32 {
        self.runs[..self.n].last().map_or(self.first, |r| r.end)
    }

    /// Adds what attribute `a` (its header is whole) says, on a volume of
    /// `clusters`.
    pub fn add(&mut self, a: &[u8], clusters: u32) -> Result<(), Error> {
        let mut pairs = a.get(u16_at(a, 32) as usize..).ok_or(Error::Broken)?;
        let mut lcn = 0i64;
        while let Some((&head, rest)) = pairs.split_first().filter(|p| *p.0 != 0) {
            let (len, off) = ((head & 15) as usize, (head >> 4) as usize);
            if !(1..=8).contains(&len) || off > 8 || len + off > rest.len() {
                return Err(Error::Broken);
            }
            let count = number(&rest[..len]);
            let end = self.end() as i64 + count.clamp(0, u32::MAX as i64);
            if count <= 0 || end >= HOLE as i64 || self.n == N {
                return Err(Error::Broken);
            }
            let mut at = HOLE;
            if off > 0 {
                lcn = lcn.checked_add(number(&rest[len..len + off])).ok_or(Error::Broken)?;
                if lcn < 0 || lcn.checked_add(count).is_none_or(|end| end > clusters as i64) {
                    return Err(Error::Broken);
                }
                at = lcn as u32;
            }
            self.runs[self.n] = Run { end: end as u32, lcn: at };
            self.n += 1;
            pairs = &rest[len + off..];
        }
        Ok(())
    }

    /// Where the attribute's cluster `vcn` is (None: a hole), and how many
    /// follow it there, itself included; None if it is not told of.
    pub fn at(&self, vcn: u32) -> Option<(Option<u32>, u32)> {
        if vcn < self.first {
            return None;
        }
        let runs = &self.runs[..self.n];
        let i = runs.partition_point(|r| r.end <= vcn);
        let r = runs.get(i)?;
        let start = if i == 0 { self.first } else { runs[i - 1].end };
        Some(((r.lcn != HOLE).then(|| r.lcn + (vcn - start)), r.end - vcn))
    }
}

/// A signed number of 1 to 8 bytes, the lowest first.
fn number(b: &[u8]) -> i64 {
    let mut v = [if b[b.len() - 1] & 0x80 != 0 { 0xFF } else { 0 }; 8];
    v[..b.len()].copy_from_slice(b);
    i64::from_le_bytes(v)
}
