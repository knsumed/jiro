//! WAV: PCM of 8 to 32 bits, floats, A-law and mu-law.

use alloc::vec::Vec;

use crate::{stereo, tags, Error, Frame, Input, Tags, FULL, RATES};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    /// This many bytes each.
    Int(usize),
    Float32,
    Float64,
    ALaw,
    MuLaw,
}

pub struct Wav {
    format: Format,
    channels: usize,
    /// Bytes of a sample of every channel.
    frame: usize,
    from: u64,
    to: u64,
    at: u64,
}

/// Frames given at once.
const AT_ONCE: usize = 1024;

impl Wav {
    pub fn open(input: &mut Input, start: u64, tags: &mut Tags) -> Result<(Wav, u32, u64), Error> {
        let head = input.array::<12>(start).ok_or(Error::Damaged)?;
        if &head[8..] != b"WAVE" {
            return Err(Error::Unknown);
        }
        let mut at = start + 12;
        let (mut shape, mut data) = (None, None);
        // Each chunk takes 8 bytes at least, but a file of nothing else is
        // not worth reading to its end.
        for _ in 0..256 {
            let Some(h) = input.array::<8>(at) else { break };
            let len = u32::from_le_bytes(h[4..].try_into().unwrap()) as u64;
            let body = at + 8;
            match &h[..4] {
                b"fmt " => shape = Some(Self::shape(input, body, len)?),
                b"data" => {
                    // A recording that was cut, or a stream, says 0 or -1.
                    let end = if len == 0 || len >= u32::MAX as u64 - 8 { input.size } else { (body + len).min(input.size) };
                    data = Some((body, end));
                }
                b"LIST" => tags::riff_list(input, body, len, tags),
                b"id3 " | b"ID3 " => {
                    tags::id3v2(input, body, tags);
                }
                _ => {}
            }
            at = body + len + len % 2;
        }
        let ((format, channels, rate), (from, to)) = shape.zip(data).ok_or(Error::Damaged)?;
        let bytes = match format {
            Format::Int(n) => n,
            Format::Float32 => 4,
            Format::Float64 => 8,
            Format::ALaw | Format::MuLaw => 1,
        };
        let frame = bytes * channels;
        let to = to - (to - from) % frame as u64;
        Ok((Wav { format, channels, frame, from, to, at: from }, rate, (to - from) / frame as u64))
    }

    fn shape(input: &mut Input, at: u64, len: u64) -> Result<(Format, usize, u32), Error> {
        let f = input.array::<16>(at).filter(|_| len >= 16).ok_or(Error::Damaged)?;
        let word = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]);
        let (mut tag, channels, bits, block) = (word(0), word(2) as usize, word(14), word(12) as usize);
        let rate = u32::from_le_bytes(f[4..8].try_into().unwrap());
        if tag == 0xFFFE {
            // WAVE_FORMAT_EXTENSIBLE: the kind is at the start of a GUID.
            let sub = input.array::<2>(at + 24).filter(|_| len >= 40).ok_or(Error::Damaged)?;
            tag = u16::from_le_bytes(sub);
        }
        if channels == 0 || !RATES.contains(&rate) {
            return Err(Error::Damaged);
        }
        let format = match (tag, bits) {
            (1, 1..=32) => Format::Int(bits.div_ceil(8) as usize),
            (3, 32) => Format::Float32,
            (3, 64) => Format::Float64,
            (6, 8) => Format::ALaw,
            (7, 8) => Format::MuLaw,
            _ => return Err(Error::Unsupported),
        };
        let bytes = if let Format::Int(n) = format { n } else { bits as usize / 8 };
        if channels > 64 || block != bytes * channels {
            return Err(Error::Unsupported);
        }
        Ok((format, channels, rate))
    }

    pub fn next(&mut self, input: &mut Input, out: &mut Vec<Frame>) -> Result<bool, Error> {
        let n = ((self.to - self.at) as usize / self.frame).min(AT_ONCE);
        let data = input.view(self.at, n * self.frame);
        let mut c = [0; 64];
        let mut got = 0;
        for f in data.chunks_exact(self.frame) {
            let each = f.chunks_exact(self.frame / self.channels);
            for (c, b) in c.iter_mut().zip(each) {
                *c = sample(self.format, b);
            }
            out.push(stereo(&c[..self.channels]));
            got += self.frame as u64;
        }
        self.at += got;
        Ok(got > 0)
    }

    pub fn seek(&mut self, to: u64) -> u64 {
        let to = to.min((self.to - self.from) / self.frame as u64);
        self.at = self.from + to * self.frame as u64;
        to
    }
}

fn sample(format: Format, b: &[u8]) -> i32 {
    match (format, b) {
        (Format::Int(1), &[a]) => (a as i32 - 128) << 16,
        (Format::Int(_), &[a, b]) => (i16::from_le_bytes([a, b]) as i32) << 8,
        (Format::Int(_), &[a, b, c]) => i32::from_le_bytes([0, a, b, c]) >> 8,
        (Format::Int(_), &[a, b, c, d]) => i32::from_le_bytes([a, b, c, d]) >> 8,
        (Format::Float32, &[a, b, c, d]) => from_float(u32::from_le_bytes([a, b, c, d])),
        (Format::Float64, &[a, b, c, d, e, f, g, h]) => {
            let v = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
            // The same number as a 32-bit float: a shorter fraction, and
            // another middle for the exponent.
            let exp = ((v >> 52 & 0x7FF) as i32 - 1023 + 127).clamp(0, 254) as u32;
            from_float((v >> 63) as u32 * 0x8000_0000 | exp << 23 | (v >> 29) as u32 & 0x7F_FFFF)
        }
        (Format::ALaw, &[a]) => {
            let a = a ^ 0x55;
            let (exp, low) = (a >> 4 & 7, ((a & 15) as i32) << 4 | 8);
            let v = if exp == 0 { low } else { (low | 0x100) << (exp - 1) };
            if a & 0x80 != 0 { v << 8 } else { -(v << 8) }
        }
        (Format::MuLaw, &[a]) => {
            let a = !a;
            let v = (((a & 15) as i32) << 3 | 0x84) << (a >> 4 & 7);
            if a & 0x80 != 0 { -((v - 0x84) << 8) } else { (v - 0x84) << 8 }
        }
        _ => 0,
    }
}

/// A 32-bit float as a sample; what is far past full scale is cut, and no
/// number is silence.
fn from_float(bits: u32) -> i32 {
    let exp = (bits >> 23 & 0xFF) as i32;
    let part = (bits & 0x7F_FFFF | 0x80_0000) as i32;
    // The fraction has 23 bits, as a sample.
    let v = match exp - 127 {
        128 => 0,
        up @ 0.. if up <= 3 => part << up,
        0.. => 8 * FULL,
        down if down >= -24 => part >> -down,
        _ => 0,
    };
    if bits >> 31 != 0 { -v } else { v }
}
