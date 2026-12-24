//! Deflate: packs bytes as a zlib stream (RFC 1950, RFC 1951) for `inflate`
//! and everyone else's. Repeats are looked for in the last 32 KiB through
//! chains of equal hashes; each block has its own Huffman codes, or is
//! stored as it is when they would not make it smaller.

use super::inflate::{DBASE, DEXTRA, LBASE, LEXTRA, ORDER};
use super::{carve, room, Error};

const WINDOW: usize = 1 << 15;
/// Literals and repeats in a block.
const TOKENS: usize = 1 << 15;
/// How many earlier places a repeat is looked for at.
const TRIES: usize = 16;
const MAX_LEN: usize = 258;

/// The scratch `zlib` needs.
pub const SCRATCH: usize = 2 * room::<u32>(WINDOW) + room::<u32>(TOKENS);

/// The most bytes `zlib` makes of `n`.
pub fn size_max(n: usize) -> usize {
    n + 6 * (n / 65535 + n / TOKENS + 2) + 6
}

struct Out<'a> {
    to: &'a mut [u8],
    at: usize,
    buf: u64,
    cnt: u32,
}

impl Out<'_> {
    /// The low `n` bits (up to 32) of `v`, lowest first.
    fn bits(&mut self, v: u32, n: u32) -> Result<(), Error> {
        self.buf |= (v as u64) << self.cnt;
        self.cnt += n;
        while self.cnt >= 8 {
            self.byte(self.buf as u8)?;
            self.buf >>= 8;
            self.cnt -= 8;
        }
        Ok(())
    }

    fn byte(&mut self, b: u8) -> Result<(), Error> {
        *self.to.get_mut(self.at).ok_or(Error::NoRoom)? = b;
        self.at += 1;
        Ok(())
    }

    fn align(&mut self) -> Result<(), Error> {
        self.bits(0, (8 - self.cnt) % 8)
    }
}

/// Packs `src` into `out`; gives the bytes written.
pub fn zlib(src: &[u8], mut scratch: &mut [u8], out: &mut [u8]) -> Result<usize, Error> {
    // The last place each hash was seen, and before each place the one
    // before it with the same hash; places count from 1.
    let head: &mut [u32] = carve(&mut scratch, WINDOW)?;
    let prev: &mut [u32] = carve(&mut scratch, WINDOW)?;
    let tokens: &mut [u32] = carve(&mut scratch, TOKENS)?;
    head.fill(0);
    let mut o = Out { to: out, at: 0, buf: 0, cnt: 0 };
    o.bits(0x9C78, 16)?;
    let (mut at, mut start, mut n) = (0, 0, 0);
    while at < src.len() {
        let (len, back) = repeat(src, at, head, prev);
        // A repeat of three from far away costs more than three literals.
        let step = if len > 3 || len == 3 && back < 4096 { len } else { 1 };
        tokens[n] = if step > 1 { (len as u32) << 16 | back as u32 } else { src[at] as u32 };
        n += 1;
        for i in at..at + step {
            if let Some(h) = hash(src, i) {
                prev[i % WINDOW] = head[h];
                head[h] = i as u32 + 1;
            }
        }
        at += step;
        if n == TOKENS && at < src.len() {
            block(&mut o, &tokens[..n], &src[start..at], false)?;
            (start, n) = (at, 0);
        }
    }
    block(&mut o, &tokens[..n], &src[start..], true)?;
    o.align()?;
    let (mut a, mut b) = (1u32, 0u32);
    for part in src.chunks(5552) {
        for &v in part {
            a += v as u32;
            b += a;
        }
        (a, b) = (a % 65521, b % 65521);
    }
    for v in (b << 16 | a).to_be_bytes() {
        o.byte(v)?;
    }
    Ok(o.at)
}

fn hash(src: &[u8], at: usize) -> Option<usize> {
    let b = src.get(at..at + 3)?;
    Some(((b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16).wrapping_mul(0x9E37_79B1) >> 17) as usize)
}

/// The longest repeat at `at` that was found: its length and how far back.
fn repeat(src: &[u8], at: usize, head: &[u32], prev: &[u32]) -> (usize, usize) {
    let Some(h) = hash(src, at) else { return (0, 0) };
    let here = &src[at..src.len().min(at + MAX_LEN)];
    let (mut best, mut seen) = ((0, 0), head[h] as usize);
    for _ in 0..TRIES {
        if seen == 0 || at + 1 - seen > WINDOW - 1 || best.0 == here.len() {
            break;
        }
        let from = &src[seen - 1..];
        // Only one that is longer is of use: its last byte must fit too.
        if from[best.0] == here[best.0] {
            let len = here.iter().zip(from).take_while(|(a, b)| a == b).count();
            if len > best.0 {
                best = (len, at + 1 - seen);
            }
        }
        // Places written over since are later ones: the chain ends there.
        let before = prev[(seen - 1) % WINDOW] as usize;
        if before >= seen {
            break;
        }
        seen = before;
    }
    if best.0 < 3 { (0, 0) } else { best }
}

/// The code for `v`: the last whose base is not above it.
fn code_of(bases: &[u16], v: usize) -> usize {
    bases.partition_point(|&b| b as usize <= v) - 1
}

/// A Huffman code to write with: each symbol's bits, first one lowest, and
/// how many.
struct Codes<const N: usize> {
    code: [u16; N],
    len: [u8; N],
}

impl<const N: usize> Codes<N> {
    /// The best code of at most `max` bits for symbols seen `freq` times.
    fn new(freq: &[u32; N], max: usize) -> Codes<N> {
        let mut c = Codes { code: [0; N], len: [0; N] };
        let mut order = [0u16; N];
        let mut n = 0;
        for (i, _) in freq.iter().enumerate().filter(|f| *f.1 > 0) {
            order[n] = i as u16;
            n += 1;
        }
        let order = &mut order[..n];
        order.sort_unstable_by_key(|&s| (freq[s as usize], s));
        if n < 2 {
            order.iter().for_each(|&s| c.len[s as usize] = 1);
            return c;
        }
        // Nodes `n..` join the two lightest left: the next leaf or joined
        // node, each kind in order of weight. `up`: the node joining it.
        let (mut weight, mut up) = ([0u32; N], [0u16; N]);
        let mut leaf_up = [0u16; N];
        let (mut leaf, mut node) = (0, 0);
        for made in 0..n - 1 {
            for _ in 0..2 {
                if leaf < n && (node >= made || freq[order[leaf] as usize] <= weight[node]) {
                    weight[made] += freq[order[leaf] as usize];
                    leaf_up[leaf] = made as u16;
                    leaf += 1;
                } else {
                    weight[made] += weight[node];
                    up[node] = made as u16;
                    node += 1;
                }
            }
        }
        // How many leaves are how deep; `weight` is now a node's depth.
        weight[n - 2] = 0;
        for i in (0..n - 2).rev() {
            weight[i] = weight[up[i] as usize] + 1;
        }
        let mut count = [0u32; 16];
        for &u in &leaf_up[..n] {
            count[(weight[u as usize] as usize + 1).min(max)] += 1;
        }
        // Too deep ones moved up take more codes than there are: give
        // back by making shorter ones longer.
        let mut taken: u32 = (1..=max).map(|l| count[l] << (max - l)).sum();
        while taken > 1 << max {
            count[max] -= 1;
            if let Some(l) = (1..max).rev().find(|&l| count[l] > 0) {
                count[l] -= 1;
                count[l + 1] += 2;
            }
            taken -= 1;
        }
        // The rarest get the longest codes.
        let mut rare = order.iter();
        for l in (1..=max).rev() {
            for &s in rare.by_ref().take(count[l] as usize) {
                c.len[s as usize] = l as u8;
            }
        }
        let mut next = 0u16;
        for l in 1..=max {
            next <<= 1;
            for s in (0..N).filter(|&s| c.len[s] as usize == l) {
                c.code[s] = next.reverse_bits() >> (16 - l);
                next += 1;
            }
        }
        c
    }

    fn put(&self, o: &mut Out, s: usize) -> Result<(), Error> {
        o.bits(self.code[s] as u32, self.len[s] as u32)
    }

    fn cost(&self, freq: &[u32; N]) -> u64 {
        self.len.iter().zip(freq).map(|(&l, &f)| l as u64 * f as u64).sum()
    }
}

/// The lengths of a block's codes as code length symbols: (symbol, extra
/// bits, how many).
fn runs(lens: &[u8], mut f: impl FnMut(usize, u32, u32) -> Result<(), Error>) -> Result<(), Error> {
    let mut i = 0;
    while i < lens.len() {
        let n = lens[i..].iter().take_while(|&&l| l == lens[i]).count();
        let took = match (lens[i], n) {
            (0, 11..) => (18, 7, n.min(138), 11),
            (0, 3..) => (17, 3, n, 3),
            // The one before is written, then its repeats.
            (l, _) if i > 0 && lens[i - 1] == l && n >= 3 => (16, 2, n.min(6), 3),
            (l, _) => (l as usize, 0, 1, 1),
        };
        f(took.0, took.1, (took.2 - took.3) as u32)?;
        i += took.2;
    }
    Ok(())
}

fn block(o: &mut Out, tokens: &[u32], raw: &[u8], last: bool) -> Result<(), Error> {
    let (mut lits, mut dists) = ([0u32; 286], [0u32; 30]);
    lits[256] = 1;
    let mut extra = 0u64;
    for &t in tokens {
        let (len, back) = (t as usize >> 16, t as usize & 0xFFFF);
        if len == 0 {
            lits[back] += 1;
            continue;
        }
        let (l, d) = (code_of(&LBASE, len), code_of(&DBASE, back));
        lits[257 + l] += 1;
        dists[d] += 1;
        extra += (LEXTRA[l] + DEXTRA[d]) as u64;
    }
    let (lit, dist) = (Codes::new(&lits, 15), Codes::new(&dists, 15));
    let used = |lens: &[u8], least: usize| lens.iter().rposition(|&l| l > 0).map_or(least, |i| (i + 1).max(least));
    let (nlit, ndist) = (used(&lit.len, 257), used(&dist.len, 1));
    let mut lens = [0u8; 316];
    lens[..nlit].copy_from_slice(&lit.len[..nlit]);
    lens[nlit..nlit + ndist].copy_from_slice(&dist.len[..ndist]);
    let lens = &lens[..nlit + ndist];
    let mut kinds = [0u32; 19];
    let mut head = 14u64;
    runs(lens, |s, bits, _| {
        kinds[s] += 1;
        head += bits as u64;
        Ok(())
    })?;
    let kind = Codes::new(&kinds, 7);
    let nkind = ORDER.iter().rposition(|&i| kind.len[i as usize] > 0).map_or(4, |i| (i + 1).max(4));
    head += 3 * nkind as u64 + kind.cost(&kinds);
    if head + lit.cost(&lits) + dist.cost(&dists) + extra >= raw.len() as u64 * 8 {
        let mut parts = raw.chunks(65535).peekable();
        loop {
            let part = parts.next().unwrap_or(&[]);
            let end = parts.peek().is_none();
            o.bits((last && end) as u32, 3)?;
            o.align()?;
            o.bits(part.len() as u32 | !(part.len() as u32) << 16, 32)?;
            for &b in part {
                o.byte(b)?;
            }
            if end {
                return Ok(());
            }
        }
    }
    o.bits(last as u32 | 2 << 1, 3)?;
    o.bits((nlit - 257 | (ndist - 1) << 5 | (nkind - 4) << 10) as u32, 14)?;
    for &i in &ORDER[..nkind] {
        o.bits(kind.len[i as usize] as u32, 3)?;
    }
    runs(lens, |s, bits, v| {
        kind.put(o, s)?;
        o.bits(v, bits)
    })?;
    for &t in tokens {
        let (len, back) = (t as usize >> 16, t as usize & 0xFFFF);
        if len == 0 {
            lit.put(o, back)?;
            continue;
        }
        let (l, d) = (code_of(&LBASE, len), code_of(&DBASE, back));
        lit.put(o, 257 + l)?;
        o.bits((len - LBASE[l] as usize) as u32, LEXTRA[l] as u32)?;
        dist.put(o, d)?;
        o.bits((back - DBASE[d] as usize) as u32, DEXTRA[d] as u32)?;
    }
    lit.put(o, 256)
}
