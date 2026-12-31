//! Inflate: a zlib stream (RFC 1950) of deflate blocks (RFC 1951), into a
//! buffer the caller gives. Huffman codes are canonical and read a bit at a
//! time, as in zlib's puff; the JPEG decoder shares them.

use super::Error;

/// A canonical Huffman code: how many codes there are of each length, and
/// the symbols in code order.
pub struct Huffman {
    counts: [u16; 17],
    symbols: [u16; 288],
}

impl Huffman {
    pub const EMPTY: Huffman = Huffman { counts: [0; 17], symbols: [0; 288] };

    /// The code giving symbol `i` a code of `lengths[i]` bits (0: unused).
    pub fn from_lengths(lengths: &[u8]) -> Result<Huffman, Error> {
        let mut h = Huffman::EMPTY;
        for &l in lengths {
            *h.counts.get_mut(l as usize).ok_or(Error::Damaged)? += 1;
        }
        h.counts[0] = 0;
        h.check()?;
        let mut next = [0u16; 17];
        for len in 1..16 {
            next[len + 1] = next[len] + h.counts[len];
        }
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                let at = &mut next[l as usize];
                *h.symbols.get_mut(*at as usize).ok_or(Error::Damaged)? = sym as u16;
                *at += 1;
            }
        }
        Ok(h)
    }

    /// The code JPEG gives: how many codes of 1 to 16 bits, then the symbols.
    pub fn from_counts(counts: &[u8], symbols: &[u8]) -> Result<Huffman, Error> {
        let mut h = Huffman::EMPTY;
        for (c, &n) in h.counts[1..].iter_mut().zip(counts) {
            *c = n as u16;
        }
        for (s, &v) in h.symbols.iter_mut().zip(symbols) {
            *s = v as u16;
        }
        h.check()?;
        Ok(h)
    }

    /// Refuses codes with more codes of some length than there is room for.
    fn check(&self) -> Result<(), Error> {
        let mut left = 1i32;
        for &n in &self.counts[1..] {
            left = left * 2 - n as i32;
            if left < 0 {
                return Err(Error::Damaged);
            }
        }
        Ok(())
    }

    /// Reads one symbol; `bit` gives the code's bits, first bit on top.
    pub fn decode(&self, mut bit: impl FnMut() -> Result<u32, Error>) -> Result<u16, Error> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for &count in &self.counts[1..] {
            code |= bit()? as i32;
            let count = count as i32;
            if code - first < count {
                return self.symbols.get((index + code - first) as usize).copied().ok_or(Error::Damaged);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(Error::Damaged)
    }
}

/// Bits from a byte source, lowest bit first.
struct Bits<I> {
    src: I,
    buf: u32,
    cnt: u32,
}

impl<I: Iterator<Item = u8>> Bits<I> {
    /// The next `n` bits (up to 16) as a number.
    fn get(&mut self, n: u32) -> Result<u32, Error> {
        while self.cnt < n {
            self.buf |= (self.src.next().ok_or(Error::Damaged)? as u32) << self.cnt;
            self.cnt += 8;
        }
        let v = self.buf & ((1 << n) - 1);
        self.buf >>= n;
        self.cnt -= n;
        Ok(v)
    }

    fn symbol(&mut self, h: &Huffman) -> Result<usize, Error> {
        Ok(h.decode(|| self.get(1))? as usize)
    }
}

pub(super) const LBASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
pub(super) const LEXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
pub(super) const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
pub(super) const DEXTRA: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
/// The order code length code lengths come in.
pub(super) const ORDER: [u8; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// The farthest a back reference goes.
const WINDOW: usize = 32 << 10;

/// Where the bytes go: `buf`, given to `full` and begun again when there is
/// more than it holds.
struct Out<'a> {
    buf: &'a mut [u8],
    pos: usize,
    /// What is before this was given.
    from: usize,
    full: &'a mut dyn FnMut(&[u8]) -> bool,
}

impl Out<'_> {
    fn put(&mut self, b: u8) -> Result<(), Error> {
        if self.pos == self.buf.len() {
            self.slide()?;
        }
        self.buf[self.pos] = b;
        self.pos += 1;
        Ok(())
    }

    fn slide(&mut self) -> Result<(), Error> {
        if self.pos <= WINDOW || !(self.full)(&self.buf[self.from..]) {
            return Err(Error::Damaged);
        }
        self.buf.copy_within(self.pos - WINDOW.., 0);
        (self.pos, self.from) = (WINDOW, WINDOW);
        Ok(())
    }
}

/// Inflates the zlib stream in `src` into `out`, giving the bytes written.
/// Output that would not fit is damage.
pub fn zlib(src: impl Iterator<Item = u8>, out: &mut [u8]) -> Result<usize, Error> {
    let mut s = Bits { src, buf: 0, cnt: 0 };
    let (cmf, flg) = (s.get(8)?, s.get(8)?);
    if cmf & 15 != 8 || cmf >> 4 > 7 || (cmf << 8 | flg) % 31 != 0 || flg & 0x20 != 0 {
        return Err(Error::Damaged);
    }
    blocks(s, &mut Out { buf: out, pos: 0, from: 0, full: &mut |_| false })
}

/// Inflates bare deflate blocks (RFC 1951), as `zlib` does.
pub fn deflate(src: impl Iterator<Item = u8>, out: &mut [u8]) -> Result<usize, Error> {
    blocks(Bits { src, buf: 0, cnt: 0 }, &mut Out { buf: out, pos: 0, from: 0, full: &mut |_| false })
}

/// The same a piece at a time, for what is too large to hold: `buf` must be
/// larger than 32 KiB, and `give` says false to stop.
pub fn deflate_to(src: impl Iterator<Item = u8>, buf: &mut [u8], give: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
    let mut out = Out { buf, pos: 0, from: 0, full: give };
    blocks(Bits { src, buf: 0, cnt: 0 }, &mut out)?;
    if (out.full)(&out.buf[out.from..out.pos]) { Ok(()) } else { Err(Error::Damaged) }
}

fn blocks<I: Iterator<Item = u8>>(mut s: Bits<I>, out: &mut Out) -> Result<usize, Error> {
    loop {
        let last = s.get(1)?;
        match s.get(2)? {
            0 => stored(&mut s, out)?,
            1 => {
                let mut lengths = [8u8; 288 + 30];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                lengths[288..].fill(5);
                let lit = Huffman::from_lengths(&lengths[..288])?;
                codes(&mut s, out, &lit, &Huffman::from_lengths(&lengths[288..])?)?;
            }
            2 => {
                let mut lengths = [0u8; 286 + 30];
                let nlit = dynamic(&mut s, &mut lengths)?;
                let (lit, dist) = lengths.split_at(nlit);
                codes(&mut s, out, &Huffman::from_lengths(lit)?, &Huffman::from_lengths(dist)?)?;
            }
            _ => return Err(Error::Damaged),
        }
        if last == 1 {
            return Ok(out.pos);
        }
    }
}

/// A stored block: its bytes as they are.
fn stored<I: Iterator<Item = u8>>(s: &mut Bits<I>, out: &mut Out) -> Result<(), Error> {
    s.buf = 0;
    s.cnt = 0;
    let len = s.get(16)?;
    if s.get(16)? != !len & 0xFFFF {
        return Err(Error::Damaged);
    }
    for _ in 0..len {
        out.put(s.get(8)? as u8)?;
    }
    Ok(())
}

/// Reads a dynamic block's code lengths into `lengths`: literal and length
/// codes, then distance codes. Gives the number of literal and length codes.
fn dynamic<I: Iterator<Item = u8>>(s: &mut Bits<I>, lengths: &mut [u8; 316]) -> Result<usize, Error> {
    let nlit = s.get(5)? as usize + 257;
    let ndist = s.get(5)? as usize + 1;
    let ncode = s.get(4)? as usize + 4;
    if nlit > 286 || ndist > 30 {
        return Err(Error::Damaged);
    }
    let mut lens = [0u8; 19];
    for &i in &ORDER[..ncode] {
        lens[i as usize] = s.get(3)? as u8;
    }
    let lencode = Huffman::from_lengths(&lens)?;
    let all = &mut lengths[..nlit + ndist];
    let mut i = 0;
    while i < all.len() {
        let sym = s.symbol(&lencode)?;
        if sym < 16 {
            all[i] = sym as u8;
            i += 1;
            continue;
        }
        let (len, n) = match sym {
            16 => (*all.get(i.wrapping_sub(1)).ok_or(Error::Damaged)?, 3 + s.get(2)?),
            17 => (0, 3 + s.get(3)?),
            _ => (0, 11 + s.get(7)?),
        };
        all.get_mut(i..i + n as usize).ok_or(Error::Damaged)?.fill(len);
        i += n as usize;
    }
    if all[256] == 0 {
        return Err(Error::Damaged);
    }
    Ok(nlit)
}

/// A Huffman block: literals and back references, up to end of block.
fn codes<I: Iterator<Item = u8>>(
    s: &mut Bits<I>,
    out: &mut Out,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), Error> {
    loop {
        let sym = s.symbol(lit)?;
        if sym < 256 {
            out.put(sym as u8)?;
            continue;
        } else if sym == 256 {
            return Ok(());
        }
        let i = sym - 257;
        let len = *LBASE.get(i).ok_or(Error::Damaged)? as usize + s.get(LEXTRA[i] as u32)? as usize;
        let d = s.symbol(dist)?;
        let back = *DBASE.get(d).ok_or(Error::Damaged)? as usize + s.get(DEXTRA[d] as u32)? as usize;
        if back > out.pos {
            return Err(Error::Damaged);
        }
        if len > out.buf.len() - out.pos {
            // Over the end: the place it copies from moves with the rest.
            for _ in 0..len {
                if out.pos == out.buf.len() {
                    out.slide()?;
                }
                out.put(out.buf[out.pos - back])?;
            }
            continue;
        }
        for k in out.pos..out.pos + len {
            out.buf[k] = out.buf[k - back];
        }
        out.pos += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A piece at a time gives what the whole does, over every edge.
    #[test]
    fn a_piece_at_a_time() {
        let mut x = 7u32;
        let data: Vec<u8> = (0..300_000usize)
            .map(|i| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                if i / 5000 % 3 == 0 { (x >> 24) as u8 } else { (i / 700) as u8 }
            })
            .collect();
        let packed = {
            use std::io::Write;
            let mut c = std::process::Command::new("python3")
                .args(["-c", "import sys,zlib;c=zlib.compressobj(9,8,-15);d=sys.stdin.buffer.read();sys.stdout.buffer.write(c.compress(d)+c.flush())"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            c.stdin.take().unwrap().write_all(&data).unwrap();
            c.wait_with_output().unwrap().stdout
        };
        for size in [WINDOW + 1, WINDOW + 777, 100_000, 300_000, 400_000] {
            let mut got = Vec::new();
            let done = deflate_to(packed.iter().copied(), &mut vec![0; size], &mut |p| {
                got.extend_from_slice(p);
                true
            });
            assert!(done.is_ok() && got == data, "{size}");
        }
        assert!(deflate_to(packed.iter().copied(), &mut vec![0; WINDOW + 1], &mut |_| false).is_err());
        assert!(deflate_to(packed[..packed.len() / 2].iter().copied(), &mut vec![0; WINDOW + 1], &mut |_| true).is_err());
        assert!(deflate(packed.iter().copied(), &mut vec![0; data.len() - 1]).is_err());
    }
}
