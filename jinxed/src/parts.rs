//! The partitions of a disk: an MBR's four and the logical ones in its
//! extended partition, or a GPT's. Numbered from 1 as Linux numbers them
//! (logical ones from 5). One that does not fit on the disk is passed
//! over.

#[cfg(test)]
mod tests;

use crate::fat::{Sectors, SECTOR};

/// GPT entries looked at.
const GPT_ENTRIES: u32 = 128;
/// Partitions `each` finds at most.
pub const MOST: usize = GPT_ENTRIES as usize;
/// Logical partitions looked at: a chain that loops ends there.
const LOGICAL: u32 = 60;

/// What a table says a partition holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mbr(u8),
    /// The type GUID, as stored.
    Gpt([u8; 16]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub number: u32,
    pub start: u32,
    pub sectors: u32,
    pub kind: Kind,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

/// A disk's sectors, and those in one of its blocks as a power of two: what
/// tables count in.
type Size = (u32, u8);

/// Partition `number` of `n` blocks from block `start`, if there is one and
/// it fits on a disk of `size`.
fn part(number: u32, start: u64, n: u64, kind: Kind, (count, k): Size) -> Option<Part> {
    let fits = start > 0 && n > 0 && start.checked_add(n).is_some_and(|end| end <= count as u64 >> k);
    fits.then(|| Part { number, start: (start << k) as u32, sectors: (n << k) as u32, kind })
}

fn extended(kind: u8) -> bool {
    matches!(kind, 0x05 | 0x0F | 0x85)
}

/// Calls `f` for each partition of `disk` until it says false; none when it
/// has no table. Err when the disk cannot be read.
#[allow(clippy::result_unit_err)]
pub fn each<S: Sectors>(disk: &mut S, f: &mut dyn FnMut(Part) -> bool) -> Result<(), ()> {
    let size = (disk.count(), disk.shift());
    let mut s = [0; SECTOR];
    disk.read(0, &mut s)?;
    if s[510..] != [0x55, 0xAA] {
        return Ok(());
    }
    if (0..4).any(|i| s[446 + 16 * i + 4] == 0xEE) {
        return gpt(disk, f);
    }
    let mut logical = 5;
    for i in 0..4 {
        let e: [u8; 16] = core::array::from_fn(|k| s[446 + 16 * i + k]);
        let (kind, start, n) = (e[4], u32_at(&e, 8), u32_at(&e, 12));
        let go = if extended(kind) {
            chain(disk, start, &mut logical, f)?
        } else {
            kind == 0 || part(i as u32 + 1, start as u64, n as u64, Kind::Mbr(kind), size).is_none_or(&mut *f)
        };
        if !go {
            break;
        }
    }
    Ok(())
}

/// The logical partitions in the extended one at sector `first`: each is
/// after a table of its own, whose second entry says where the next is.
fn chain<S: Sectors>(disk: &mut S, first: u32, number: &mut u32, f: &mut dyn FnMut(Part) -> bool) -> Result<bool, ()> {
    let size = (disk.count(), disk.shift());
    let mut at = first;
    let mut s = [0; SECTOR];
    while *number < 5 + LOGICAL && at > 0 && at < size.0 >> size.1 {
        disk.read(at << size.1, &mut s)?;
        if s[510..] != [0x55, 0xAA] {
            break;
        }
        let e = &s[446..478];
        if e[4] != 0 {
            let start = at as u64 + u32_at(e, 8) as u64;
            if !part(*number, start, u32_at(e, 12) as u64, Kind::Mbr(e[4]), size).is_none_or(&mut *f) {
                return Ok(false);
            }
        }
        *number += 1;
        match first.checked_add(u32_at(e, 24)) {
            Some(next) if extended(e[20]) && next != first => at = next,
            _ => break,
        }
    }
    Ok(true)
}

fn gpt<S: Sectors>(disk: &mut S, f: &mut dyn FnMut(Part) -> bool) -> Result<(), ()> {
    let (count, k) = (disk.count(), disk.shift());
    let mut s = [0; SECTOR];
    disk.read(1 << k, &mut s)?;
    let at = u64_at(&s, 72);
    let (n, size) = (u32_at(&s, 80), u32_at(&s, 84));
    if &s[..8] != b"EFI PART" || !(128..=SECTOR as u32).contains(&size) || !size.is_power_of_two() || at < 2 {
        return Ok(());
    }
    let per = SECTOR as u32 / size;
    for i in 0..n.min(GPT_ENTRIES) {
        if i % per == 0 {
            let lba = if at < count as u64 { Some((at << k) + (i / per) as u64) } else { None };
            match lba {
                Some(lba) if lba < count as u64 => disk.read(lba as u32, &mut s)?,
                _ => break,
            }
        }
        let e = &s[((i % per) * size) as usize..];
        let kind: [u8; 16] = core::array::from_fn(|k| e[k]);
        let (first, last) = (u64_at(e, 32), u64_at(e, 40));
        let sectors = last.checked_sub(first).map_or(0, |n| n.saturating_add(1));
        if kind != [0; 16] && !part(i + 1, first, sectors, Kind::Gpt(kind), (count, k)).is_none_or(&mut *f) {
            break;
        }
    }
    Ok(())
}
