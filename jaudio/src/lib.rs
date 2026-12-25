//! jaudio: sound files to samples, for arcane's programs: WAV, FLAC, MP3
//! (Layer III) and Ogg Vorbis, their tags, and a resampler.
//!
//! No floats: programs have no SSE on arcane, so floats would be made in
//! software. A sample is an `i32` where `FULL` is full scale; decoders of
//! lossy formats may go a little past it.
//!
//! Files are hostile: a damaged one gives an `Error` or silence where it is
//! damaged, never a panic nor a loop that does not end, and what it can make
//! a decoder take of memory is bounded (a few MiB).
//!
//! ```ignore
//! let mut s = Sound::open(Box::new(source))?;
//! let mut out = Vec::new();
//! while s.next(&mut out)? {
//!     play(&out);
//!     out.clear();
//! }
//! ```
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

mod bits;
mod flac;
mod mp3;
mod mp3_tables;
mod ogg;
mod resample;
mod tags;
mod trig;
mod vorbis;
mod wav;

pub use resample::Resampler;

/// Full scale.
pub const FULL: i32 = 1 << 23;
/// Left and right.
pub type Frame = [i32; 2];

/// The most a cover may take.
pub const COVER_MAX: usize = 16 << 20;
/// Rates a file may have.
const RATES: core::ops::RangeInclusive<u32> = 1000..=768_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a sound file jaudio knows.
    Unknown,
    /// One, of a kind (a codec, a number of bits) that it does not play.
    Unsupported,
    Damaged,
}

/// Where a file's bytes come from.
pub trait Source {
    fn size(&self) -> u64;
    /// Fills `buf` from `at` on; fewer bytes only at the end, or if it cannot
    /// be read.
    fn read(&mut self, at: u64, buf: &mut [u8]) -> usize;
}

impl Source for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read(&mut self, at: u64, buf: &mut [u8]) -> usize {
        let from = self.get(at.min(self.len() as u64) as usize..).unwrap_or(&[]);
        let n = from.len().min(buf.len());
        buf[..n].copy_from_slice(&from[..n]);
        n
    }
}

/// How much is read at once.
const WINDOW: usize = 64 << 10;

/// A source, and the part of it last read.
struct Input {
    src: Box<dyn Source>,
    size: u64,
    buf: Vec<u8>,
    at: u64,
}

impl Input {
    fn new(src: Box<dyn Source>) -> Input {
        Input { size: src.size(), src, buf: Vec::new(), at: 0 }
    }

    /// `n` bytes from `at` on, fewer at the end of the file.
    fn view(&mut self, at: u64, n: usize) -> &[u8] {
        let n = (self.size.saturating_sub(at)).min(n as u64) as usize;
        let held = at.checked_sub(self.at).filter(|o| o + n as u64 <= self.buf.len() as u64);
        let from = match held {
            Some(o) => o as usize,
            None => {
                let all = (self.size - at.min(self.size)).min(n.max(WINDOW) as u64) as usize;
                self.buf.resize(all, 0);
                let got = self.src.read(at, &mut self.buf);
                self.buf.truncate(got);
                self.at = at;
                0
            }
        };
        &self.buf[from.min(self.buf.len())..(from + n).min(self.buf.len())]
    }

    /// `N` bytes at `at`, if the file has them.
    fn array<const N: usize>(&mut self, at: u64) -> Option<[u8; N]> {
        self.view(at, N).try_into().ok()
    }

    /// The file from `at` on, `len` bytes, if it has them all and they are at
    /// most `max`.
    fn bytes(&mut self, at: u64, len: u64, max: usize) -> Option<Vec<u8>> {
        if len > max as u64 || at.checked_add(len)? > self.size {
            return None;
        }
        let mut v = alloc::vec![0; len as usize];
        (self.src.read(at, &mut v) == v.len()).then_some(v)
    }
}

/// What a file says of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 0: not said.
    pub track: u32,
    cover: Option<tags::Cover>,
}

enum Kind {
    Wav(wav::Wav),
    Flac(flac::Flac),
    Mp3(Box<mp3::Mp3>),
    Vorbis(Box<vorbis::Vorbis>),
}

/// An open sound file.
pub struct Sound {
    input: Input,
    kind: Kind,
    pub rate: u32,
    /// How many frames it has; 0 if that is not known.
    pub frames: u64,
    pub tags: Tags,
    /// The next frame `next` gives.
    at: u64,
}

impl Sound {
    /// Opens it whatever its name: its first bytes say what it is.
    pub fn open(src: Box<dyn Source>) -> Result<Sound, Error> {
        let mut input = Input::new(src);
        let mut tags = Tags::default();
        let start = tags::id3v2(&mut input, 0, &mut tags);
        let head = input.array::<4>(start).ok_or(Error::Unknown)?;
        let (kind, rate, frames) = match &head {
            b"RIFF" => {
                let (w, rate, frames) = wav::Wav::open(&mut input, start, &mut tags)?;
                (Kind::Wav(w), rate, frames)
            }
            b"fLaC" => {
                let (f, rate, frames) = flac::Flac::open(&mut input, start, &mut tags)?;
                (Kind::Flac(f), rate, frames)
            }
            b"OggS" => {
                let (v, rate, frames) = vorbis::Vorbis::open(&mut input, start, &mut tags)?;
                (Kind::Vorbis(Box::new(v)), rate, frames)
            }
            _ => {
                let (m, rate, frames) = mp3::Mp3::open(&mut input, start)?;
                tags::id3v1(&mut input, &mut tags);
                (Kind::Mp3(Box::new(m)), rate, frames)
            }
        };
        Ok(Sound { input, kind, rate, frames, tags, at: 0 })
    }

    /// Adds the next frames to `out` (some thousands at most). False at the
    /// end.
    pub fn next(&mut self, out: &mut Vec<Frame>) -> Result<bool, Error> {
        let had = out.len();
        let on = match &mut self.kind {
            Kind::Wav(w) => w.next(&mut self.input, out),
            Kind::Flac(f) => f.next(&mut self.input, out),
            Kind::Mp3(m) => m.next(&mut self.input, out),
            Kind::Vorbis(v) => v.next(&mut self.input, out),
        }?;
        self.at += (out.len() - had) as u64;
        Ok(on)
    }

    /// The frame that comes next.
    pub fn position(&self) -> u64 {
        self.at
    }

    /// Goes to frame `to`, or near it in an MP3.
    pub fn seek(&mut self, to: u64) -> Result<(), Error> {
        let to = if self.frames > 0 { to.min(self.frames) } else { to };
        self.at = match &mut self.kind {
            Kind::Wav(w) => w.seek(to),
            Kind::Flac(f) => f.seek(&mut self.input, to)?,
            Kind::Mp3(m) => m.seek(&mut self.input, to),
            Kind::Vorbis(v) => v.seek(&mut self.input, to)?,
        };
        Ok(())
    }

    /// The picture that comes with it: a JPEG or PNG file, usually.
    pub fn cover(&mut self) -> Option<Vec<u8>> {
        self.tags.cover?.read(&mut self.input)
    }
}

/// A frame's channels, in the order of FLAC and WAV files, as left and right.
fn stereo(c: &[i32]) -> Frame {
    // The ones that are not left nor right count 0.7 (-3 dB) on both sides,
    // and the sum is as loud as the others at most.
    let half = |v: i32| (v as i64 * 181) >> 8;
    let sum = |l: i32, r: i32, both: &[i32], ls: &[i32], rs: &[i32]| {
        let mid: i64 = both.iter().map(|v| half(*v)).sum();
        let l = l as i64 + mid + ls.iter().map(|v| half(*v)).sum::<i64>();
        let r = r as i64 + mid + rs.iter().map(|v| half(*v)).sum::<i64>();
        let parts = 256 + 181 * (both.len() + ls.len()) as i64;
        [(l * 256 / parts) as i32, (r * 256 / parts) as i32]
    };
    match *c {
        [] => [0; 2],
        [m] => [m; 2],
        [l, r] => [l, r],
        [l, r, c] => sum(l, r, &[c], &[], &[]),
        [l, r, bl, br] => sum(l, r, &[], &[bl], &[br]),
        [l, r, c, bl, br] => sum(l, r, &[c], &[bl], &[br]),
        [l, r, c, _lfe, bl, br] => sum(l, r, &[c], &[bl], &[br]),
        [l, r, c, _lfe, bc, sl, sr] => sum(l, r, &[c, bc], &[sl], &[sr]),
        [l, r, c, _lfe, bl, br, sl, sr, ..] => sum(l, r, &[c], &[bl, sl], &[br, sr]),
    }
}

#[cfg(test)]
mod tests;
