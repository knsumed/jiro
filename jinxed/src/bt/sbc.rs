//! SBC, the sound code every Bluetooth headphone knows, from the A2DP
//! profile's appendix B: the encoder, in whole numbers. The sound is split
//! into 8 bands, and each frame's bits go where they are heard most.
//!
//! Only what arcane offers is here: 8 bands, and bits given by loudness.
//! And mSBC, what headsets talk in (Hands-Free Profile 1.7, appendix A): the
//! same with one side, 16 000 samples a second, in frames of 57 bytes. For
//! what their microphone says there is a decoder; that of the rest is in the
//! tests.

/// Bands, and frames of sound (left and right) in each block.
pub const BANDS: usize = 8;
const BLOCKS_MAX: usize = 16;
/// Frames of sound in the longest frame of SBC.
pub const FRAMES_MAX: usize = BANDS * BLOCKS_MAX;
/// The longest frame: the first bytes, and 250 bits in each of 16 blocks.
pub const FRAME_MAX: usize = 4 + 9 + 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Mono,
    Stereo,
    /// Bands that are alike left and right are sent as sum and difference.
    Joint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// 16 000 (mSBC only), 44 100 or 48 000.
    pub rate: u32,
    pub mode: Mode,
    /// 4, 8, 12 or 16; 15 in mSBC.
    pub blocks: u8,
}

/// mSBC: its format, its bits a block, bytes and samples in a frame.
pub const MSBC: Format = Format { rate: 16_000, mode: Mode::Mono, blocks: 15 };
pub const MSBC_POOL: u8 = 26;
pub const MSBC_BYTES: usize = 57;
pub const MSBC_SAMPLES: usize = 15 * BANDS;
const MSBC_START: u8 = 0xAD;

impl Format {
    fn sides(&self) -> usize {
        if self.mode == Mode::Mono { 1 } else { 2 }
    }

    /// Frames of sound in one of SBC.
    pub fn frames(&self) -> usize {
        self.blocks as usize * BANDS
    }

    /// The most bits a block can have.
    pub fn most(&self) -> u8 {
        if self.mode == Mode::Mono { 128 } else { 250 }
    }

    /// Bytes of a frame whose blocks have `bitpool` bits each.
    pub fn bytes(&self, bitpool: u8) -> usize {
        let join = if self.mode == Mode::Joint { BANDS } else { 0 };
        4 + self.sides() * BANDS / 2 + (join + self.blocks as usize * bitpool as usize).div_ceil(8)
    }
}

/// Bits after the point of the numbers below.
const POINT: u32 = 24;

const fn whole(x: f64) -> i64 {
    let x = x * (1u64 << POINT) as f64;
    (if x < 0.0 { x - 0.5 } else { x + 0.5 }) as i64
}

/// The window (table 12.8), half of it: the rest mirrors it.
const HALF: [f64; 41] = [
    0.0, 1.56575398E-04, 3.43256425E-04, 5.54620202E-04, 8.23919506E-04, 1.13992507E-03, 1.47640169E-03, 1.78371725E-03,
    2.01182542E-03, 2.10371989E-03, 1.99454554E-03, 1.61656283E-03, 9.02154502E-04, -1.78805361E-04, -1.64973098E-03, -3.49717454E-03,
    5.65949473E-03, 8.02941163E-03, 1.04584443E-02, 1.27472335E-02, 1.46525263E-02, 1.59045603E-02, 1.62208471E-02, 1.53184106E-02,
    1.29371806E-02, 8.85757540E-03, 2.92408442E-03, -4.91578024E-03, -1.46404076E-02, -2.61098752E-02, -3.90751381E-02, -5.31873032E-02,
    6.79989431E-02, 8.29847578E-02, 9.75753918E-02, 1.11196689E-01, 1.23264548E-01, 1.33264415E-01, 1.40753505E-01, 1.45389847E-01,
    1.46955068E-01,
];

const fn window() -> [i64; 80] {
    let mut out = [0; 80];
    let mut i = 0;
    while i < 80 {
        // The sign turns at each 16th, so the mirror of those is the other.
        out[i] = if i <= 40 {
            whole(HALF[i])
        } else if i % 16 == 0 {
            -whole(HALF[80 - i])
        } else {
            whole(HALF[80 - i])
        };
        i += 1;
    }
    out
}

const WINDOW: [i64; 80] = window();

/// cos(n * pi / 16), a quarter of a turn.
const COS: [f64; 9] = [
    1.0, 0.980785280403230449, 0.923879532511286756, 0.831469612302545237, 0.707106781186547524, 0.555570233019602225, 0.382683432365089772,
    0.195090322016128268, 0.0,
];

/// cos((band + 1/2) * (k + late) * pi / 8).
const fn turns(late: i32) -> [[i64; 16]; BANDS] {
    let mut out = [[0; 16]; BANDS];
    let mut band = 0;
    while band < BANDS {
        let mut k = 0;
        while k < 16 {
            let n = ((2 * band as i32 + 1) * (k as i32 + late)).rem_euclid(32) as usize;
            let n = if n > 16 { 32 - n } else { n };
            out[band][k] = if n > 8 { -whole(COS[16 - n]) } else { whole(COS[n]) };
            k += 1;
        }
        band += 1;
    }
    out
}

const TURNS: [[i64; 16]; BANDS] = turns(-4);
/// The same, to put the bands together again.
const BACK: [[i64; 16]; BANDS] = turns(4);

/// Bits after the point of a band's samples.
const FINE: u32 = 13;

/// What each band is less, or more, heard than it is loud (table 12.x, the
/// same at 44.1 and 48 kHz).
const LOUDNESS: [i32; BANDS] = [-4, 0, 0, 0, 0, 0, 1, 2];
const LOUDNESS_16: [i32; BANDS] = [-2, 0, 0, 0, 0, 0, 0, 1];

type Bands = [[i32; BANDS]; BLOCKS_MAX];

/// The scale of the samples `s` of a band: they are below 2^(scale + 1).
fn scale(s: impl Iterator<Item = i32>) -> u8 {
    let top = s.fold(0, |m, v| m | v.unsigned_abs()) >> (FINE + 1);
    (32 - top.leading_zeros()).min(15) as u8
}

/// The bits of each sample of a block, by side and band, of `pool` in all.
fn bits(scales: &[[u8; BANDS]; 2], sides: usize, pool: i32, loudness: &[i32; BANDS]) -> [[u8; BANDS]; 2] {
    let mut need = [[0i32; BANDS]; 2];
    let mut most = i32::MIN;
    for (need, scales) in need.iter_mut().zip(scales).take(sides) {
        for (band, n) in need.iter_mut().enumerate() {
            *n = match scales[band] as i32 {
                0 => -5,
                s => match s - loudness[band] {
                    loud @ 1.. => loud / 2,
                    loud => loud,
                },
            };
            most = most.max(*n);
        }
    }
    // Down from the loudest, a bit for all above, until there are no more.
    let (mut slice, mut count, mut step) = (most + 1, 0, 0);
    loop {
        slice -= 1;
        count += step;
        step = need[..sides].iter().flatten().fold(0, |n, &need| match need - slice {
            1 => n + 2,
            2..=15 => n + 1,
            _ => n,
        });
        // Nothing gets more than 16: a pool that holds more is not filled.
        if count + step >= pool || slice < most - 40 {
            break;
        }
    }
    if count + step == pool {
        count += step;
        slice -= 1;
    }
    let mut out = [[0u8; BANDS]; 2];
    for (out, need) in out.iter_mut().zip(&need).take(sides) {
        for (o, need) in out.iter_mut().zip(need) {
            *o = if need - slice < 2 { 0 } else { (need - slice).min(16) as u8 };
        }
    }
    // What is left: to those that have some, from the lowest band.
    for i in 0..BANDS * sides {
        let (band, side) = (i / sides, i % sides);
        let o = &mut out[side][band];
        if count >= pool {
            break;
        }
        if (2..16).contains(o) {
            *o += 1;
            count += 1;
        } else if need[side][band] == slice + 1 && pool > count + 1 {
            *o = 2;
            count += 2;
        }
    }
    for i in 0..BANDS * sides {
        let o = &mut out[i % sides][i / sides];
        if count >= pool {
            break;
        }
        if *o < 16 {
            *o += 1;
            count += 1;
        }
    }
    out
}

/// Bits written one after the other, the highest first.
struct Writer<'a> {
    b: &'a mut [u8],
    at: usize,
}

impl Writer<'_> {
    fn put(&mut self, v: u32, n: u8) {
        for i in (0..n).rev() {
            if let Some(b) = self.b.get_mut(self.at / 8) {
                *b |= ((v >> i & 1) as u8) << (7 - self.at % 8);
            }
            self.at += 1;
        }
    }
}

/// The check of the first bytes: x^8 + x^4 + x^3 + x^2 + 1.
pub fn crc(parts: &[&[u8]]) -> u8 {
    parts.iter().copied().flatten().fold(0x0F, |c, b| (0..8).fold(c ^ b, |c, _| c << 1 ^ if c & 0x80 != 0 { 0x1D } else { 0 }))
}

/// Takes the sound in, a frame at a time.
pub struct Encoder {
    pub format: Format,
    /// The last 80 samples of each side, the newest first.
    past: [[i16; 80]; 2],
}

impl Encoder {
    pub fn new(format: Format) -> Encoder {
        Encoder { format, past: [[0; 80]; 2] }
    }

    /// 8 more samples of a side, as its 8 bands.
    fn split(&mut self, side: usize, new: [i16; BANDS]) -> [i32; BANDS] {
        let past = &mut self.past[side];
        past.copy_within(..80 - BANDS, BANDS);
        past[..BANDS].copy_from_slice(&new);
        past[..BANDS].reverse();
        let mut folded = [0i64; 16];
        for (i, (x, w)) in past.iter().zip(&WINDOW).enumerate() {
            folded[i % 16] += *x as i64 * w;
        }
        // Room for the second product.
        folded.iter_mut().for_each(|f| *f >>= 8);
        core::array::from_fn(|band| {
            let sum: i64 = folded.iter().zip(&TURNS[band]).map(|(f, t)| f * t).sum();
            (sum >> (2 * POINT - 8 - FINE)) as i32
        })
    }

    /// `sound` (`Format::frames` of them; what is missing is silence) as one
    /// frame, in `out`: how long it is. `bitpool` is made to fit the format.
    pub fn frame(&mut self, sound: &[[i16; 2]], bitpool: u8, out: &mut [u8; FRAME_MAX]) -> usize {
        let f = self.format;
        let (sides, blocks) = (f.sides(), f.blocks.clamp(4, 16) as usize);
        let pool = bitpool.clamp(2, f.most());
        let mut all: [Bands; 2] = [[[0; BANDS]; BLOCKS_MAX]; 2];
        for block in 0..blocks {
            let at = |i: usize| sound.get(block * BANDS + i).copied().unwrap_or([0; 2]);
            for side in 0..sides {
                all[side][block] = self.split(side, core::array::from_fn(|i| match (sides, at(i)) {
                    (1, [l, r]) => ((l as i32 + r as i32) >> 1) as i16,
                    (_, both) => both[side],
                }));
            }
        }
        let mut scales = [[0; BANDS]; 2];
        for side in 0..sides {
            scales[side] = core::array::from_fn(|band| scale(all[side][..blocks].iter().map(|b| b[band])));
        }
        // Sum and difference, where they are quieter; never the last band.
        let mut join = 0u8;
        for band in 0..if f.mode == Mode::Joint { BANDS - 1 } else { 0 } {
            let [l, r] = &all;
            let mixed = |block: usize| {
                let (l, r) = (l[block][band], r[block][band]);
                [(l + r) >> 1, (l - r) >> 1]
            };
            let new: [u8; 2] = core::array::from_fn(|i| scale((0..blocks).map(|b| mixed(b)[i])));
            if new[0] + new[1] < scales[0][band] + scales[1][band] {
                join |= 0x80 >> band;
                (scales[0][band], scales[1][band]) = (new[0], new[1]);
                for block in 0..blocks {
                    let (l, r) = (all[0][block][band], all[1][block][band]);
                    (all[0][block][band], all[1][block][band]) = ((l + r) >> 1, (l - r) >> 1);
                }
            }
        }
        let msbc = f == MSBC;
        let bits = bits(&scales, sides, pool as i32, if msbc { &LOUDNESS_16 } else { &LOUDNESS });

        let len = f.bytes(pool);
        out[..len].fill(0);
        let mode = match f.mode {
            Mode::Mono => 0,
            Mode::Stereo => 2,
            Mode::Joint => 3,
        };
        out[0] = 0x9C;
        out[1] = if f.rate == 48_000 { 0xC0 } else { 0x80 } | (blocks as u8 / 4 - 1) << 4 | mode << 2 | 1;
        out[2] = pool;
        if msbc {
            // They always are the same, and not said.
            out[..3].copy_from_slice(&[MSBC_START, 0, 0]);
        }
        let mut w = Writer { b: &mut out[4..len], at: 0 };
        if f.mode == Mode::Joint {
            w.put(join as u32, 8);
        }
        scales[..sides].iter().flatten().for_each(|&s| w.put(s as u32, 4));
        let head = w.at / 8;
        for block in 0..blocks {
            for side in 0..sides {
                for band in (0..BANDS).filter(|&b| bits[side][b] > 0) {
                    let (n, half) = (bits[side][band], scales[side][band] as u32 + 1 + FINE);
                    let levels = (1i64 << n) - 1;
                    // From -1..1 of the scale to 0..levels.
                    let v = (all[side][block][band] as i64 * levels + (levels << half)) >> (half + 1);
                    w.put(v.clamp(0, levels) as u32, n);
                }
            }
        }
        out[3] = crc(&[&out[1..3], &out[4..4 + head]]);
        len
    }
}

/// Gives the sound back that is in frames of mSBC.
pub struct Decoder {
    /// What the bands gave, the newest first, 8 bits after the point.
    past: [i64; 160],
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder { past: [0; 160] }
    }

    /// The sound of frame `b`. None if it did not come whole.
    pub fn frame(&mut self, b: &[u8; MSBC_BYTES]) -> Option<[i16; MSBC_SAMPLES]> {
        const PAST_POINT: u32 = 8;
        if b[0] != MSBC_START || crc(&[&b[1..3], &b[4..8]]) != b[3] {
            return None;
        }
        let mut scales = [[0; BANDS]; 2];
        for (band, s) in scales[0].iter_mut().enumerate() {
            *s = b[4 + band / 2] >> (4 - band % 2 * 4) & 15;
        }
        // 26 bits a block, all of them: the frame is long enough.
        let bits = bits(&scales, 1, MSBC_POOL as i32, &LOUDNESS_16)[0];
        let mut at = 64;
        let mut out = [0; MSBC_SAMPLES];
        for out in out.chunks_exact_mut(BANDS) {
            let mut bands = [0i64; BANDS];
            for (band, s) in bands.iter_mut().enumerate().filter(|b| bits[b.0] > 0) {
                let mut v = 0i64;
                for _ in 0..bits[band] {
                    v = v << 1 | (b.get(at / 8).copied().unwrap_or(0) >> (7 - at % 8) & 1) as i64;
                    at += 1;
                }
                let (levels, high) = ((1i64 << bits[band]) - 1, scales[0][band] as u32 + 1 + PAST_POINT);
                *s = ((2 * v + 1) << high) / levels - (1 << high);
            }
            self.past.copy_within(..144, 16);
            for (k, p) in self.past[..16].iter_mut().enumerate() {
                *p = bands.iter().zip(&BACK).map(|(s, t)| s * t[k]).sum::<i64>() >> POINT;
            }
            for (j, o) in out.iter_mut().enumerate() {
                let sum: i64 = (0..5).map(|i| self.past[i * 32 + j] * WINDOW[i * 16 + j] + self.past[i * 32 + 24 + j] * WINDOW[i * 16 + 8 + j]).sum();
                // Its window is 8 times the other's, turned over.
                *o = (-sum >> (POINT + PAST_POINT - 3)).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The decoder of the same appendix (12.7), in floating point.
    pub struct Reference {
        v: [[f64; 160]; 2],
    }

    impl Reference {
        pub fn new() -> Reference {
            Reference { v: [[0.0; 160]; 2] }
        }

        /// The frame `b` starts with: its format, and how long it is.
        pub fn frame(&mut self, b: &[u8], out: &mut Vec<[f64; 2]>) -> (Format, usize) {
            assert_eq!(b[0], 0x9C, "no frame");
            let mode = [Mode::Mono, Mode::Mono, Mode::Stereo, Mode::Joint][(b[1] >> 2 & 3) as usize];
            let f = Format { rate: [16_000, 32_000, 44_100, 48_000][(b[1] >> 6) as usize], mode, blocks: ((b[1] >> 4 & 3) + 1) * 4 };
            assert_eq!(b[1] & 3, 1, "8 bands, loudness");
            let (sides, len) = (f.sides(), f.bytes(b[2]));
            let mut at = 32;
            let mut take = |n: u8| (0..n).fold(0u32, |v, _| {
                at += 1;
                v << 1 | (b[(at - 1) / 8] >> (7 - (at - 1) % 8) & 1) as u32
            });
            let join = if mode == Mode::Joint { take(8) as u8 } else { 0 };
            let mut scales = [[0; BANDS]; 2];
            scales[..sides].iter_mut().flatten().for_each(|s| *s = take(4) as u8);
            let head = sides * 4 + (mode == Mode::Joint) as usize;
            assert_eq!(crc(&[&b[1..3], &b[4..4 + head]]), b[3], "its check is wrong");
            let bits = bits(&scales, sides, b[2] as i32, &LOUDNESS);
            assert!(bits.iter().flatten().map(|&b| b as usize).sum::<usize>() <= b[2] as usize);
            for _ in 0..f.blocks {
                let mut s = [[0.0; BANDS]; 2];
                for side in 0..sides {
                    for band in (0..BANDS).filter(|&i| bits[side][i] > 0) {
                        let q = take(bits[side][band]) as f64;
                        let levels = (1u32 << bits[side][band]) as f64 - 1.0;
                        s[side][band] = (2u32 << scales[side][band]) as f64 * ((2.0 * q + 1.0) / levels - 1.0);
                    }
                }
                for band in (0..BANDS).filter(|b| join & 0x80 >> b != 0) {
                    let (m, d) = (s[0][band], s[1][band]);
                    (s[0][band], s[1][band]) = (m + d, m - d);
                }
                let mut sound = [[0.0; 2]; BANDS];
                for side in 0..sides {
                    let v = &mut self.v[side];
                    v.copy_within(..144, 16);
                    for k in 0..16 {
                        v[k] = (0..8).map(|i| ((i as f64 + 0.5) * (k as f64 + 4.0) * std::f64::consts::PI / 8.0).cos() * s[side][i]).sum();
                    }
                    for (j, o) in sound.iter_mut().enumerate() {
                        o[side] = (0..5).map(|i| {
                            let d = |n: usize| WINDOW[n] as f64 / (1u64 << POINT) as f64 * -8.0;
                            v[i * 32 + j] * d(i * 16 + j) + v[i * 32 + 24 + j] * d(i * 16 + 8 + j)
                        }).sum();
                    }
                }
                out.extend(sound.map(|[l, r]| if sides == 1 { [l, l] } else { [l, r] }));
            }
            (f, len)
        }
    }

    /// How many samples both together are late.
    pub const LATE: usize = 73;

    /// How much louder `sound` is than what came wrong of it, in dB.
    fn clean(sound: &[[i16; 2]], got: &[[f64; 2]]) -> f64 {
        let (mut good, mut bad) = (0.0, 0.0);
        for (s, g) in sound.iter().zip(&got[LATE..]).skip(100) {
            for i in 0..2 {
                good += (s[i] as f64).powi(2);
                bad += (s[i] as f64 - g[i]).powi(2);
            }
        }
        10.0 * (good / bad.max(1e-9)).log10()
    }

    fn sound(rate: u32, notes: [f64; 2], loud: f64, n: usize) -> Vec<[i16; 2]> {
        let wave = |i: usize, hz: f64| ((i as f64 * hz * std::f64::consts::TAU / rate as f64).sin() * loud) as i16;
        (0..n).map(|i| [wave(i, notes[0]), wave(i, notes[1])]).collect()
    }

    fn encoded(f: Format, bitpool: u8, sound: &[[i16; 2]]) -> Vec<u8> {
        let (mut e, mut out, mut all) = (Encoder::new(f), [0; FRAME_MAX], vec![]);
        for part in sound.chunks(f.frames()) {
            let n = e.frame(part, bitpool, &mut out);
            assert_eq!(n, f.bytes(bitpool));
            all.extend(&out[..n]);
        }
        all
    }

    fn decoded(mut b: &[u8]) -> Vec<[f64; 2]> {
        let (mut d, mut out) = (Reference::new(), vec![]);
        while !b.is_empty() {
            let (_, n) = d.frame(b, &mut out);
            b = &b[n..];
        }
        out
    }

    const USUAL: Format = Format { rate: 48_000, mode: Mode::Joint, blocks: 16 };

    #[test]
    fn what_goes_in_comes_out() {
        assert_eq!((USUAL.bytes(51), Format { rate: 44_100, ..USUAL }.bytes(53)), (115, 119));
        for (f, bitpool, least) in [
            (USUAL, 35, 28.0f64),
            (USUAL, 51, 40.0),
            (Format { rate: 44_100, ..USUAL }, 53, 40.0),
            (Format { mode: Mode::Stereo, ..USUAL }, 51, 40.0),
            (Format { blocks: 4, ..USUAL }, 60, 40.0),
            (Format { blocks: 12, rate: 44_100, mode: Mode::Stereo }, 53, 40.0),
            (USUAL, 19, 15.0),
            (USUAL, 250, 60.0),
        ] {
            for notes in [[440.0, 440.0], [440.0, 1500.0], [97.0, 11_000.0]] {
                for loud in [300.0, 20_000.0, 32_767.0] {
                    let s = sound(f.rate, notes, loud, 4800);
                    let db = clean(&s, &decoded(&encoded(f, bitpool, &s)));
                    // Quiet sound is worth fewer bits than its own 16.
                    assert!(db > if loud < 1000.0 { least.min(30.0) } else { least }, "{f:?} {bitpool} {notes:?} {loud}: {db:.1} dB");
                }
            }
        }
        let mono = Format { mode: Mode::Mono, ..USUAL };
        let s = sound(48_000, [440.0, 440.0], 20_000.0, 4800);
        assert!(clean(&s, &decoded(&encoded(mono, 31, &s))) > 40.0);
    }

    /// The loudest there is, noise, and every pool: nothing is out of bounds,
    /// and every frame can be read.
    #[test]
    fn any_sound_and_any_pool() {
        let mut x = 1u32;
        let noise: Vec<[i16; 2]> = (0..128).map(|_| [0; 2].map(|_: i16| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            if x >> 16 & 1 == 0 { i16::MIN } else { i16::MAX }
        })).collect();
        for mode in [Mode::Mono, Mode::Stereo, Mode::Joint] {
            for pool in 0..=255 {
                let f = Format { mode, ..USUAL };
                let (mut e, mut out) = (Encoder::new(f), [0; FRAME_MAX]);
                for s in [&noise[..], &[[i16::MIN; 2]; 128], &[], &noise[..3]] {
                    let n = e.frame(s, pool, &mut out);
                    assert_eq!(Reference::new().frame(&out, &mut vec![]), (f, n));
                }
            }
        }
        // Silence is silence.
        assert!(decoded(&encoded(USUAL, 51, &[[0; 2]; 1280])).iter().flatten().all(|v| v.abs() < 0.5));
    }

    fn ffmpeg(args: &[&str], b: &[u8]) -> Option<Vec<u8>> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let run = Command::new("ffmpeg").args(["-v", "error"]).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
        let Ok(mut run) = run else {
            eprintln!("no ffmpeg: not compared");
            return None;
        };
        run.stdin.take().unwrap().write_all(b).unwrap();
        Some(run.wait_with_output().unwrap().stdout)
    }

    #[test]
    fn msbc_there_and_back() {
        let db = |sound: &[i16], got: &[i16]| {
            let far = |late: usize| sound.iter().zip(&got[late..]).skip(100).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>();
            let bad = (0..200).map(far).fold(f64::MAX, f64::min);
            10.0 * (sound.iter().skip(100).map(|a| (*a as f64).powi(2)).sum::<f64>() / bad).log10()
        };
        let decode = |b: &[u8]| {
            let mut d = Decoder::new();
            b.chunks_exact(MSBC_BYTES).flat_map(|f| d.frame(f.try_into().unwrap()).unwrap()).collect::<Vec<i16>>()
        };
        for hz in [300.0, 1000.0, 3100.0] {
            let s = sound(16_000, [hz, hz], 12_000.0, 40 * MSBC_SAMPLES);
            let one: Vec<i16> = s.iter().map(|s| s[0]).collect();
            let b = encoded(MSBC, MSBC_POOL, &s);
            assert_eq!(b.len(), 40 * MSBC_BYTES);
            assert!(db(&one[..4400], &decode(&b)) > 30.0, "{hz}: {}", db(&one[..4400], &decode(&b)));
            // Another's decoder, and another's encoder.
            let pcm: Vec<u8> = one.iter().flat_map(|s| s.to_le_bytes()).collect();
            let theirs = ffmpeg(&["-f", "sbc", "-i", "-", "-f", "s16le", "-"], &b).map(|p| p.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>());
            if let Some(t) = theirs {
                assert!(db(&one[..4400], &t) > 30.0, "{hz}: {}", db(&one[..4400], &t));
                let b = ffmpeg(&["-f", "s16le", "-ar", "16000", "-ac", "1", "-i", "-", "-c:a", "sbc", "-msbc", "1", "-f", "sbc", "-"], &pcm).unwrap();
                assert!(b.len() >= 39 * MSBC_BYTES);
                assert!(db(&one[..4000], &decode(&b)) > 30.0);
            }
        }
        // Any bytes with a check that is right: no panic.
        let mut x = 1u32;
        for _ in 0..5000 {
            let mut f = [0u8; MSBC_BYTES].map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (x >> 16) as u8
            });
            f[0] = 0xAD;
            f[3] = crc(&[&f[1..3], &f[4..8]]);
            assert!(Decoder::new().frame(&f).is_some());
            f[3] ^= 1;
            assert!(Decoder::new().frame(&f).is_none());
        }
    }

    /// Another's decoder hears the same, where there is one.
    #[test]
    fn ffmpeg_hears_the_same() {
        let s = sound(48_000, [440.0, 1500.0], 20_000.0, 9600);
        let b = encoded(USUAL, 51, &s);
        let Some(out) = ffmpeg(&["-f", "sbc", "-i", "-", "-f", "s16le", "-"], &b) else { return };
        let theirs: Vec<[f64; 2]> = out.chunks_exact(4).map(|b| [0, 2].map(|i| i16::from_le_bytes([b[i], b[i + 1]]) as f64)).collect();
        let ours = decoded(&b);
        assert!(theirs.len() >= 9600 - 128);
        let far = theirs.iter().zip(&ours).flat_map(|(a, b)| [a[0] - b[0], a[1] - b[1]]).fold(0.0f64, |m, d| m.max(d.abs()));
        // Its numbers are whole ones too.
        assert!(far <= 8.0, "up to {far} apart");
        assert!(clean(&s, &theirs) > 40.0);
    }
}
