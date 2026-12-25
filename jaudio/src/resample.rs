//! From one sample rate to another: a low-pass filter (a sinc in a
//! Blackman-Harris window), known at 256 places between two samples and a
//! straight line between those. What is left of what it cannot keep is some
//! 90 dB down: below what 16 bits hold.

use alloc::vec::Vec;

use crate::trig::{cos, sin, ONE};
use crate::Frame;

/// Places between two samples.
const PLACES: usize = 256;
/// Samples on each side, when the rate does not go down.
const REACH: usize = 24;
/// The part of the band that is kept: 20 kHz of 22.05.
const KEPT: (u64, u64) = (15, 16);

pub struct Resampler {
    from: u64,
    to: u64,
    /// Samples on each side.
    reach: usize,
    /// `2 * reach` weights for each place, and for the place after the last.
    weights: Vec<i32>,
    held: Vec<Frame>,
    /// Where the next frame is, in 1/`to` of a sample, from the first held.
    at: u64,
}

impl Resampler {
    /// From `from` to `to` samples a second, neither 0.
    pub fn new(from: u32, to: u32) -> Resampler {
        let (from, to) = (from as u64, to as u64);
        // Going down, the band is narrower and the filter longer.
        let (wide, narrow) = (from.max(to), to);
        let reach = (REACH as u64 * wide).div_ceil(narrow) as usize;
        let mut weights = Vec::new();
        if from != to {
            weights.reserve_exact((PLACES + 1) * 2 * reach);
            for place in 0..=PLACES {
                let first = weights.len();
                for i in 0..2 * reach {
                    // How far this sample is, in 1/PLACES.
                    let x = (i as i64 - (reach as i64 - 1)) * PLACES as i64 - place as i64;
                    weights.push(weight(x, reach, wide, narrow));
                }
                // Together 1, whatever was rounded.
                let sum: i64 = weights[first..].iter().map(|w| *w as i64).sum();
                for w in &mut weights[first..] {
                    *w = ((*w as i64 * ONE) / sum) as i32;
                }
            }
        }
        // Silence before the first one.
        Resampler { from, to, reach, weights, held: alloc::vec![[0; 2]; reach - 1], at: 0 }
    }

    /// Adds what `new` makes to `out`. What comes out last waits for what is
    /// to come next: `reach` samples.
    pub fn push(&mut self, new: &[Frame], out: &mut Vec<Frame>) {
        if self.from == self.to {
            out.extend_from_slice(new);
            return;
        }
        self.held.extend_from_slice(new);
        let n = 2 * self.reach;
        loop {
            let first = (self.at / self.to) as usize;
            let Some(held) = self.held.get(first..first + n) else { break };
            let part = (self.at % self.to) * PLACES as u64;
            let (place, rest) = ((part / self.to) as usize, ((part % self.to) << 15) / self.to);
            let (a, b) = (&self.weights[place * n..][..n], &self.weights[(place + 1) * n..][..n]);
            let mut sum = [0i64; 2];
            for ((f, a), b) in held.iter().zip(a).zip(b) {
                let w = *a as i64 + ((*b as i64 - *a as i64) * rest as i64 >> 15);
                sum[0] += f[0] as i64 * w >> 8;
                sum[1] += f[1] as i64 * w >> 8;
            }
            out.push(sum.map(|s| ((s + (1 << 21)) >> 22) as i32));
            self.at += self.from;
        }
        let gone = ((self.at / self.to) as usize).min(self.held.len());
        self.held.drain(..gone);
        self.at -= gone as u64 * self.to;
    }

    /// Adds what still waits: nothing comes next.
    pub fn end(&mut self, out: &mut Vec<Frame>) {
        if self.from != self.to {
            self.push(&alloc::vec![[0; 2]; self.reach], out);
        }
    }
}

/// How much a sample `x` / `PLACES` away counts, 1 << 30 being one.
fn weight(x: i64, reach: usize, wide: u64, narrow: u64) -> i32 {
    let all = (reach * PLACES) as i64;
    if x.abs() >= all {
        return 0;
    }
    // The band kept, of half the higher rate: `c` / `d`.
    let (c, d) = ((narrow * KEPT.0) as i64, (wide * KEPT.1) as i64);
    // sin(pi x c/d) / (pi x), with x in samples; at 0 that is c/d.
    let sinc = if x == 0 {
        ONE * c / d
    } else {
        let turn = ((x as i128 * c as i128) << 31) / (d as i128 * PLACES as i128);
        // pi, 1 << 20 each.
        (sin(turn as u32) as i128 * PLACES as i128 * (1 << 20) / (x as i128 * 3_294_199)) as i64
    };
    let t = ((x as i128) << 31) / all as i128;
    let window = |k: i64| cos((t as i64 * k) as u32) as i128;
    // Blackman-Harris, of four terms.
    let w = (35_875 * ONE as i128 + 48_829 * window(1) + 14_128 * window(2) + 1_168 * window(3)) / 100_000;
    ((sinc as i128 * w) >> 30) as i32
}
