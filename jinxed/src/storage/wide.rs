//! Disks whose blocks are larger than jinxed's sectors (4096 bytes on "4Kn"
//! disks, UFS and some USB ones). jinxed still counts in sectors of 512
//! bytes: what does not start or end with a block goes through a copy of
//! it, read first when it is written.

use super::SECTOR;

/// The largest block jinxed takes.
pub const MAX_BLOCK: usize = 4096;

/// The sectors in a block of `bytes`, as a power of two. None for a size
/// jinxed does not take.
pub fn shift(bytes: u32) -> Option<u8> {
    let fits = bytes.is_power_of_two() && (SECTOR as u32..=MAX_BLOCK as u32).contains(&bytes);
    fits.then(|| (bytes.trailing_zeros() - SECTOR.trailing_zeros()) as u8)
}

/// `blocks` of a disk, in sectors: no more than have a byte number.
pub fn sectors(blocks: u64, shift: u8) -> u64 {
    blocks.min(u64::MAX / SECTOR as u64 >> shift) << shift
}

/// The next piece of `left` sectors from `lba` on: where in its block it
/// starts, its sectors, and whether it is whole blocks.
fn piece(shift: u8, lba: u64, left: usize) -> (usize, usize, bool) {
    let per = 1usize << shift;
    let within = (lba % per as u64) as usize;
    match within {
        0 if left >= per => (0, left / per * per, true),
        _ => (within, left.min(per - within), false),
    }
}

/// Reads the sectors from `lba` on into `buf` (whole sectors) with
/// `disk(lba, buf)`, which is only asked for whole blocks.
pub fn read<E>(shift: u8, mut lba: u64, mut buf: &mut [u8], mut disk: impl FnMut(u64, &mut [u8]) -> Result<(), E>) -> Result<(), E> {
    while buf.len() >= SECTOR {
        let (within, n, whole) = piece(shift, lba, buf.len() / SECTOR);
        let (now, rest) = buf.split_at_mut(n * SECTOR);
        if whole {
            disk(lba, now)?;
        } else {
            let mut block = [0u8; MAX_BLOCK];
            disk(lba - within as u64, &mut block[..SECTOR << shift])?;
            now.copy_from_slice(&block[within * SECTOR..(within + n) * SECTOR]);
        }
        (lba, buf) = (lba.wrapping_add(n as u64), rest);
    }
    Ok(())
}

/// One call to a disk, for `write`: blocks read, or written.
pub enum Io<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

/// Writes `buf` (whole sectors) from `lba` on, as `read`.
pub fn write<E>(shift: u8, mut lba: u64, mut buf: &[u8], mut disk: impl FnMut(u64, Io) -> Result<(), E>) -> Result<(), E> {
    while buf.len() >= SECTOR {
        let (within, n, whole) = piece(shift, lba, buf.len() / SECTOR);
        let (now, rest) = buf.split_at(n * SECTOR);
        if whole {
            disk(lba, Io::Write(now))?;
        } else {
            let mut block = [0u8; MAX_BLOCK];
            let block = &mut block[..SECTOR << shift];
            let first = lba - within as u64;
            disk(first, Io::Read(block))?;
            block[within * SECTOR..(within + n) * SECTOR].copy_from_slice(now);
            disk(first, Io::Write(block))?;
        }
        (lba, buf) = (lba.wrapping_add(n as u64), rest);
    }
    Ok(())
}

/// The whole blocks inside the `n` sectors from `lba` on (what a disk may
/// be told to forget): the first sector and how many, if there are any.
pub fn inside(shift: u8, lba: u64, n: u32) -> Option<(u64, u32)> {
    let per = 1u64 << shift;
    let first = lba.checked_next_multiple_of(per)?;
    let end = lba.checked_add(n as u64)? / per * per;
    (end > first).then(|| (first, (end - first) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_sizes_and_disk_sizes() {
        assert_eq!([512, 1024, 2048, 4096].map(shift), [Some(0), Some(1), Some(2), Some(3)]);
        assert_eq!([0, 1, 256, 520, 4224, 8192, 1 << 31, u32::MAX].map(shift), [None; 8]);
        assert_eq!(sectors(1000, 0), 1000);
        assert_eq!(sectors(1000, 3), 8000);
        assert_eq!(sectors(1 << 40, 3), 1 << 43);
        assert_eq!(sectors(u64::MAX, 0), u64::MAX >> 9);
        assert_eq!(sectors(u64::MAX, 3), (u64::MAX >> 9) - 7, "whole blocks");
        assert_eq!(sectors(0, 3), 0);
    }

    /// 64 sectors, each filled with its number, only read and written in
    /// blocks of 4096 bytes.
    fn disk() -> Vec<u8> {
        (0..64 * SECTOR).map(|i| (i / SECTOR) as u8).collect()
    }

    fn at(lba: u64, len: usize) -> core::ops::Range<usize> {
        assert!(lba.is_multiple_of(8) && len.is_multiple_of(4096) && len > 0, "{lba} {len}");
        lba as usize * SECTOR..lba as usize * SECTOR + len
    }

    #[test]
    fn every_run_is_read_and_written_as_on_a_disk_of_sectors() {
        for lba in 0..24u64 {
            for n in 0..30usize {
                let mut d = disk();
                let mut out = vec![0xEE; n * SECTOR];
                read(3, lba, &mut out, |l, b| {
                    b.copy_from_slice(&d[at(l, b.len())]);
                    Ok::<(), ()>(())
                })
                .unwrap();
                let from = lba as usize * SECTOR;
                assert_eq!(out, d[from..from + n * SECTOR]);

                let data = vec![0xAB; n * SECTOR];
                let mut want = d.clone();
                want[from..from + n * SECTOR].copy_from_slice(&data);
                write(3, lba, &data, |l, io| {
                    match io {
                        Io::Read(b) => b.copy_from_slice(&d[at(l, b.len())]),
                        Io::Write(b) => d[at(l, b.len())].copy_from_slice(b),
                    }
                    Ok::<(), ()>(())
                })
                .unwrap();
                assert!(d == want, "{lba} {n}");
            }
        }
    }

    #[test]
    fn a_block_that_cannot_be_read_is_not_written() {
        let r = write(3, 1, &[0; SECTOR], |_, io| match io {
            Io::Read(_) => Err(5),
            Io::Write(_) => panic!("written"),
        });
        assert_eq!(r, Err(5));
    }

    #[test]
    fn only_whole_blocks_are_forgotten() {
        assert_eq!(inside(0, 5, 3), Some((5, 3)));
        assert_eq!(inside(3, 5, 3), None);
        assert_eq!(inside(3, 5, 11), Some((8, 8)));
        assert_eq!(inside(3, 8, 8), Some((8, 8)));
        assert_eq!(inside(3, u64::MAX - 1, u32::MAX), None);
        assert_eq!(inside(3, u64::MAX - 100, 50), Some((u64::MAX - 95, 40)));
        assert_eq!(inside(3, 1 << 40, u32::MAX), Some((1 << 40, u32::MAX - 7)));
        assert_eq!(inside(3, 0, 0), None);
    }
}
