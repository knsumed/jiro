//! Bits of a file, from the high bit of each byte (FLAC, MP3) or the low one
//! (Vorbis), and prefix codes.

use alloc::vec::Vec;

/// Bits from the high one of each byte down. Past the end they are zeros, and
/// `over` says so.
pub struct Bits<'a> {
    data: &'a [u8],
    /// The next bit.
    pub at: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }

    /// More was read than there is.
    pub fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }

    fn word(&self) -> u64 {
        let from = self.at / 8;
        match self.data.get(from..from + 8) {
            Some(b) => u64::from_be_bytes(b.try_into().unwrap()),
            None => (0..8).fold(0, |w, i| w << 8 | self.data.get(from + i).copied().unwrap_or(0) as u64),
        }
    }

    /// The next 32 bits.
    pub fn peek(&self) -> u32 {
        (self.word() << (self.at % 8) >> 32) as u32
    }

    /// `n` bits, 32 at most.
    pub fn get(&mut self, n: u32) -> u32 {
        let v = if n == 0 { 0 } else { self.peek() >> (32 - n) };
        self.at += n as usize;
        v
    }

    pub fn bit(&mut self) -> bool {
        self.get(1) == 1
    }

    /// `n` bits (33 at most) of a number with a sign.
    pub fn signed(&mut self, n: u32) -> i64 {
        if n == 0 {
            return 0;
        }
        let high = n.min(16);
        let v = (self.get(high) as u64) << (n - high) | self.get(n - high) as u64;
        ((v << (64 - n)) as i64) >> (64 - n)
    }

    /// How many zeros before the next one, which is read too; `None` past
    /// the end.
    pub fn unary(&mut self) -> Option<u32> {
        let mut n = 0;
        loop {
            let w = self.peek();
            if w != 0 {
                n += w.leading_zeros();
                self.at += w.leading_zeros() as usize + 1;
                return (!self.over()).then_some(n);
            }
            (n, self.at) = (n + 32, self.at + 32);
            if self.over() {
                return None;
            }
        }
    }
}

/// Bits from the low one of each byte up.
pub struct LowBits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> LowBits<'a> {
    pub fn new(data: &'a [u8]) -> LowBits<'a> {
        LowBits { data, at: 0 }
    }

    pub fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }

    fn peek(&self) -> u32 {
        let from = self.at / 8;
        let w = match self.data.get(from..from + 8) {
            Some(b) => u64::from_le_bytes(b.try_into().unwrap()),
            None => (0..8).rev().fold(0, |w, i| w << 8 | self.data.get(from + i).copied().unwrap_or(0) as u64),
        };
        (w >> (self.at % 8)) as u32
    }

    pub fn get(&mut self, n: u32) -> u32 {
        let v = if n == 0 { 0 } else { self.peek() << (32 - n) >> (32 - n) };
        self.at += n as usize;
        v
    }

    pub fn bit(&mut self) -> bool {
        self.get(1) == 1
    }

    /// The next symbol of `code`; `None` past the end, or if no code is there.
    pub fn code(&mut self, code: &Code) -> Option<u32> {
        let (sym, len) = code.find(self.peek().reverse_bits())?;
        self.at += len as usize;
        (!self.over()).then_some(sym)
    }
}

const FAST: u32 = 9;

/// A prefix code: each code, moved to the high bits of a word, with its
/// length and what it stands for, from the lowest up.
pub struct Code {
    at: Vec<(u32, u8, u32)>,
    /// For the first `FAST` bits, the place in `at` of the code no longer
    /// than that; `NONE`: it is longer.
    fast: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Code {
    /// Of these codes, none longer than 32 bits; no two may share a start.
    pub fn new(mut at: Vec<(u32, u8, u32)>) -> Code {
        at.sort_unstable();
        let mut fast = alloc::vec![NONE; 1 << FAST];
        for (i, &(code, len, _)) in at.iter().enumerate().filter(|(_, c)| c.1 as u32 <= FAST) {
            let from = (code >> (32 - FAST)) as usize;
            fast[from..from + (1 << (FAST - len as u32))].fill(i as u32);
        }
        Code { at, fast }
    }

    /// Of codes given in their order from the lowest, that leave no gap:
    /// `length << 8 | symbol`.
    pub fn in_order(list: &[u16]) -> Code {
        let mut next = 0u64;
        let at = list.iter().map(|&c| {
            let len = (c >> 8) as u8;
            let code = next as u32;
            next += 1 << (32 - len);
            (code, len, c as u32 & 0xFF)
        });
        Code::new(at.collect())
    }

    /// The symbol `bits` start with, and how long its code is.
    pub fn find(&self, bits: u32) -> Option<(u32, u8)> {
        let i = match self.fast[(bits >> (32 - FAST)) as usize] {
            NONE => self.at.partition_point(|c| c.0 <= bits).checked_sub(1)?,
            i => i as usize,
        };
        let (code, len, sym) = self.at[i];
        ((bits ^ code) as u64 >> (32 - len) == 0).then_some((sym, len))
    }
}
