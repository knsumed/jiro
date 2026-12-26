//! What goes both ways while a headset's microphone is heard: voice, a side
//! only. As it is, 8 000 samples a second (the adapter makes CVSD of it), or
//! as mSBC, 16 000, in frames of 60 bytes, two that say which they are first
//! (Hands-Free Profile 1.7, 5.7.2).

use super::sbc::{Decoder, Encoder, FRAME_MAX, MSBC, MSBC_BYTES, MSBC_POOL, MSBC_SAMPLES};
use crate::usb::audio::Resample;

/// Samples kept each way, 64 ms or more.
const ROOM: usize = 1024;
const FRAME: usize = 60;
/// The first bytes of a frame of mSBC, by turns: the second ones say how
/// many came.
const FIRST: u8 = 0x01;
const NUMBERS: [u8; 4] = [0x08, 0x38, 0xC8, 0xF8];
/// The PC's rate.
const RATE: u32 = 48_000;

struct Ring {
    b: [i16; ROOM],
    from: usize,
    n: usize,
}

impl Ring {
    /// The oldest make room for the new.
    fn push(&mut self, v: i16) {
        if self.n == ROOM {
            self.pop();
        }
        self.b[(self.from + self.n) % ROOM] = v;
        self.n += 1;
    }

    fn pop(&mut self) -> Option<i16> {
        let v = self.b[self.from];
        self.n = self.n.checked_sub(1)?;
        self.from = (self.from + 1) % ROOM;
        Some(v)
    }
}

pub struct Voice {
    /// It is mSBC.
    pub wide: bool,
    said: Ring,
    heard: Ring,
    up: Resample,
    encoder: Encoder,
    decoder: Decoder,
    /// Frames on their way out and in, and how far they are.
    out: ([u8; FRAME], usize),
    into: ([u8; FRAME], usize),
    number: usize,
    /// Of the PC's frames, those that make the next sample.
    sum: (i32, u32),
}

impl Voice {
    pub fn new(wide: bool) -> Voice {
        let ring = || Ring { b: [0; ROOM], from: 0, n: 0 };
        Voice {
            wide,
            said: ring(),
            heard: ring(),
            up: Resample::new(if wide { 16_000 } else { 8_000 }, RATE),
            encoder: Encoder::new(MSBC),
            decoder: Decoder::new(),
            out: ([0; FRAME], FRAME),
            into: ([0; FRAME], 0),
            number: 0,
            sum: (0, 0),
        }
    }

    /// Of the PC's frames, how many are one sample.
    fn step(&self) -> u32 {
        if self.wide { 3 } else { 6 }
    }

    /// From the timer: takes sound from `mix` until there are 30 ms.
    pub fn play(&mut self, mix: &mut dyn FnMut(&mut [i16])) {
        let step = self.step();
        while self.said.n < 3 * RATE as usize / 100 / step as usize {
            let mut b = [0; 2 * 240];
            mix(&mut b);
            for x in b.chunks_exact(2) {
                self.sum = (self.sum.0 + x[0] as i32 + x[1] as i32, self.sum.1 + 1);
                if self.sum.1 == step {
                    self.said.push((self.sum.0 / (2 * step as i32)) as i16);
                    self.sum = (0, 0);
                }
            }
        }
    }

    /// From the timer: gives `hear` what the microphone heard, as the PC has
    /// it.
    pub fn record(&mut self, mut hear: impl FnMut(&[i16])) {
        let (mut b, mut n) = ([0; 2 * 480], 0);
        while let Some(v) = self.heard.pop() {
            self.up.push([v; 2], |x| {
                b[n..n + 2].copy_from_slice(&x);
                n += 2;
                if n == b.len() {
                    hear(&b);
                    n = 0;
                }
            });
        }
        hear(&b[..n]);
    }

    /// Fills `b` with what is to be sent next.
    pub fn send(&mut self, b: &mut [u8]) {
        if !self.wide {
            for b in b.chunks_mut(2) {
                let v = self.said.pop().unwrap_or(0).to_le_bytes();
                b.copy_from_slice(&v[..b.len()]);
            }
            return;
        }
        for b in b {
            if self.out.1 == FRAME {
                let sound: [[i16; 2]; MSBC_SAMPLES] = core::array::from_fn(|_| [self.said.pop().unwrap_or(0); 2]);
                let mut f = [0; FRAME_MAX];
                self.encoder.frame(&sound, MSBC_POOL, &mut f);
                self.out.0[..2].copy_from_slice(&[FIRST, NUMBERS[self.number % 4]]);
                self.out.0[2..2 + MSBC_BYTES].copy_from_slice(&f[..MSBC_BYTES]);
                (self.out.1, self.number) = (0, self.number + 1);
            }
            *b = self.out.0[self.out.1];
            self.out.1 += 1;
        }
    }

    /// The adapter gave `b`; `whole`: it came whole.
    pub fn receive(&mut self, b: &[u8], whole: bool) {
        if !self.wide {
            for v in b.chunks_exact(2) {
                self.heard.push(if whole { i16::from_le_bytes([v[0], v[1]]) } else { 0 });
            }
            return;
        }
        for &b in b {
            let (f, n) = &mut self.into;
            f[*n] = b;
            *n += 1;
            // Looks for where one starts: its first three bytes.
            while *n > 0 && !(f[0] == FIRST && (*n < 2 || NUMBERS.contains(&f[1])) && (*n < 3 || f[2] == 0xAD)) {
                f.copy_within(1.., 0);
                *n -= 1;
            }
            // The last byte is of no use.
            if *n == FRAME - 1 {
                *n = 0;
                let one = f[2..].first_chunk().and_then(|f| self.decoder.frame(f));
                one.unwrap_or([0; MSBC_SAMPLES]).iter().for_each(|&v| self.heard.push(v));
            }
        }
    }
}

/// The longest packet of the adapter's voice endpoints that is used.
pub const PACKET: usize = 64;

/// Between voice and the packets of USB, one each millisecond: pieces with
/// a head (whose they are, and how long), each from the start of a packet
/// on.
pub struct Packets {
    link: u16,
    mps: usize,
    payload: usize,
    /// Bytes a millisecond, and those not yet in a piece.
    speed: usize,
    owed: usize,
    out: [u8; 3 + PACKET],
    at: usize,
    into: [u8; 3 + 255],
    n: usize,
}

impl Packets {
    pub fn new(link: u16, wide: bool, mps: usize, payload: usize) -> Packets {
        let payload = payload.min(PACKET);
        Packets { link, mps: mps.min(PACKET), payload, speed: if wide { 8 } else { 16 }, owed: 0, out: [0; 3 + PACKET], at: 3 + payload, into: [0; 258], n: 0 }
    }

    /// The next packet, which may be empty; `fill` gives the voice for a
    /// piece.
    pub fn next(&mut self, b: &mut [u8], fill: impl FnOnce(&mut [u8])) -> usize {
        let len = 3 + self.payload;
        self.owed += self.speed;
        if self.at >= len && self.owed >= self.payload {
            self.owed -= self.payload;
            self.out[..2].copy_from_slice(&self.link.to_le_bytes());
            self.out[2] = self.payload as u8;
            fill(&mut self.out[3..len]);
            self.at = 0;
        }
        let n = (len - self.at).min(self.mps).min(b.len());
        b[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        n
    }

    /// Packet `b` came: `give` gets each piece that is there, and whether
    /// the adapter says it is whole.
    pub fn came(&mut self, b: &[u8], give: impl FnOnce(&[u8], bool)) {
        // One was lost: this is the next piece already.
        if self.n > 3 && b.len() > 3 && b[0] == self.into[0] && b[2] == self.into[2] && (b[1] ^ self.into[1]) & 0x0F == 0 {
            self.n = 0;
        }
        if self.n == 0 && (b.len() < 3 || u16::from_le_bytes([b[0], b[1]]) & 0xFFF != self.link || b[2] == 0) {
            return;
        }
        let k = b.len().min(self.into.len() - self.n);
        self.into[self.n..self.n + k].copy_from_slice(&b[..k]);
        self.n += k;
        let len = 3 + self.into[2] as usize;
        if self.n >= len {
            self.n = 0;
            give(&self.into[3..len], self.into[1] >> 4 & 3 == 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_go_in_packets() {
        for (wide, mps, payload, speed) in [(false, 17, 48, 16), (true, 9, 24, 8), (true, 63, 60, 8)] {
            let (mut a, mut b) = (Packets::new(0x101, wide, mps, payload), Packets::new(0x101, wide, mps, payload));
            let (mut sent, mut got) = (0u8, vec![]);
            for ms in 0..3000 {
                let mut p = [0; PACKET];
                let n = a.next(&mut p, |f| f.iter_mut().for_each(|b| {
                    *b = sent;
                    sent = (sent + 1) % 251;
                }));
                assert!(n <= mps);
                // One is lost now and then, and one is another's.
                if ms % 200 != 100 {
                    b.came(&p[..n], |b, whole| got.extend(b.iter().map(|b| if whole { *b } else { 255 })));
                }
                if ms == 50 {
                    b.came(&[7, 0, 3, 1, 2, 3], |_, _| panic!());
                }
            }
            assert!(got.len() >= 3000 * speed - 15 * 2 * payload - 100, "{}", got.len());
            // Pieces are whole, but for those where one was lost.
            let bad = got.windows(2).filter(|w| w[1] != (w[0] + 1) % 251).count();
            assert!(bad <= 30, "{bad}");
        }
        let mut x = 1u32;
        let mut p = Packets::new(1, true, 9, 24);
        for _ in 0..20_000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let b = [1, (x >> 24) as u8 & 0x30, (x >> 16) as u8, 1, 0, 9, 9, 9, 9];
            p.came(&b[..(x >> 20) as usize % 10], |b, _| assert!(!b.is_empty()));
        }
    }

    /// How loud a note of `hz` is in `s`, of all there is.
    fn note(s: &[i16], hz: f64) -> f64 {
        let (mut re, mut im, mut all) = (0.0, 0.0, 0.0);
        for (i, &v) in s.iter().enumerate() {
            let (v, turn) = (v as f64, i as f64 * hz * std::f64::consts::TAU / RATE as f64);
            (re, im, all) = (re + v * turn.cos(), im + v * turn.sin(), all + v * v);
        }
        (re * re + im * im) * 2.0 / s.len() as f64 / all
    }

    #[test]
    fn what_one_says_the_other_hears() {
        for (wide, size, lost) in [(true, 60, false), (true, 24, false), (true, 24, true), (false, 48, false)] {
            let (mut a, mut b) = (Voice::new(wide), Voice::new(wide));
            let (mut at, mut heard) = (0, vec![]);
            // 24 samples, or 48 of mSBC (30 bytes), are 3 ms.
            for tick in 0..100 {
                a.play(&mut |b| b.chunks_exact_mut(2).for_each(|x| {
                    x.fill(((at as f64 * 700.0 * std::f64::consts::TAU / RATE as f64).sin() * 9000.0) as i16);
                    at += 1;
                }));
                for i in 0..if wide { 80 / size } else { 3 } {
                    let mut p = vec![0; size];
                    a.send(&mut p);
                    if !(lost && tick % 30 == 5 && i == 0) {
                        b.receive(&p, true);
                    }
                }
                b.record(|s| heard.extend(s.iter().step_by(2)));
            }
            let part = &heard[heard.len() / 2..];
            // A frame that is lost turns the note: heard in parts.
            let parts = part.chunks_exact(2400).map(|p| note(p, 700.0));
            let mean = parts.clone().sum::<f64>() / parts.count() as f64;
            assert!(mean > if lost { 0.8 } else { 0.98 }, "{wide} {size} {lost}: {mean}");
        }
    }

    #[test]
    fn nonsense_is_silence() {
        let mut x = 1u32;
        let mut v = Voice::new(true);
        for _ in 0..3000 {
            let b: Vec<u8> = (0..48).map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                [1, 0x08, 0xAD, (x >> 16) as u8][(x >> 24) as usize % 4]
            }).collect();
            v.receive(&b, true);
            v.record(|_| {});
        }
    }
}
