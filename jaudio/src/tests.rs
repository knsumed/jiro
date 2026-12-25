//! The decoders against ffmpeg's (tests/fixtures, made by
//! tools/make-audio-fixtures.py), and against damaged files.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::trig::{sin, turn};
use crate::{Error, Frame, Resampler, Sound, FULL};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(std::format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(b: Vec<u8>) -> Result<Sound, Error> {
    Sound::open(Box::new(b))
}

fn all(s: &mut Sound) -> Vec<Frame> {
    let mut v = Vec::new();
    while s.next(&mut v).unwrap() {}
    v
}

/// No sample is further off than `most`, and on average not than 1/8 of it.
fn close(a: &[Frame], b: &[Frame], most: i32) {
    assert_eq!(a.len(), b.len());
    let off = || a.iter().flatten().zip(b.iter().flatten()).map(|(a, b)| (a - b).abs());
    let (max, sum) = (off().max().unwrap(), off().map(|v| v as i64).sum::<i64>());
    assert!(max <= most, "{max} off");
    assert!(sum / (a.len() as i64 * 2) <= most as i64, "{sum} off together");
}

#[test]
fn sounds_as_ffmpeg_has_them() {
    for (name, rate) in [("tagged.mp3", 44_100), ("low.mp3", 16_000), ("mono.mp3", 32_000), ("tagged.ogg", 44_100), ("mono.ogg", 8000)] {
        let mut ours = open(fixture(name)).unwrap();
        let mut theirs = open(fixture(&std::format!("{name}.flac"))).unwrap();
        assert_eq!((ours.rate, theirs.rate), (rate, rate), "{name}");
        let (a, b) = (all(&mut ours), all(&mut theirs));
        // Theirs has 16 bits: 1/2 of 256, and what is rounded otherwise.
        close(&a, &b, 260);
        assert_eq!(ours.frames, a.len() as u64, "{name}");
        assert_eq!(ours.position(), a.len() as u64);
        assert!(a.iter().any(|f| f[0].abs() > FULL / 8));
        // From the middle.
        for to in [0, a.len() / 3, a.len() / 2, a.len() - 10] {
            ours.seek(to as u64).unwrap();
            assert_eq!(ours.position(), to as u64);
            let c = all(&mut ours);
            if !name.ends_with("mp3") {
                close(&c, &a[to..], 0);
            }
        }
        // Past the end.
        ours.seek(u64::MAX / 2).unwrap();
        assert!(all(&mut ours).is_empty(), "{name}");
    }
}

#[test]
fn what_files_say_of_themselves() {
    for name in ["tagged.mp3", "tagged.flac", "tagged.ogg"] {
        let mut s = open(fixture(name)).unwrap();
        let t = &s.tags;
        assert_eq!((&*t.title, &*t.artist, &*t.album, t.track), ("Été à Genève", "The Oscillators", "Fixtures", 3), "{name}");
        assert_eq!(s.cover(), (name != "tagged.ogg").then(|| fixture("cover.png")), "{name}");
    }
}

fn chunk(name: &[u8; 4], b: &[u8]) -> Vec<u8> {
    let mut v = name.to_vec();
    v.extend((b.len() as u32).to_le_bytes());
    v.extend(b);
    if b.len() % 2 == 1 {
        v.push(0);
    }
    v
}

fn wav(tag: u16, channels: u16, bits: u16, data: &[u8]) -> Vec<u8> {
    let block = channels * bits.div_ceil(8);
    let mut f = Vec::new();
    for v in [tag, channels] {
        f.extend(v.to_le_bytes());
    }
    f.extend(44_100u32.to_le_bytes());
    f.extend((44_100 * block as u32).to_le_bytes());
    f.extend(block.to_le_bytes());
    f.extend(bits.to_le_bytes());
    let mut all = b"WAVE".to_vec();
    all.extend(chunk(b"fmt ", &f));
    let mut info = b"INFO".to_vec();
    info.extend(chunk(b"INAM", b"A title\0"));
    all.extend(chunk(b"LIST", &info));
    all.extend(chunk(b"data", data));
    chunk(b"RIFF", &all)
}

#[test]
fn wav_of_each_kind() {
    let one = |w: Vec<u8>| {
        let mut s = open(w).unwrap();
        assert_eq!(s.tags.title, "A title");
        all(&mut s)
    };
    assert_eq!(one(wav(1, 1, 8, &[128, 255, 0])), [[0; 2], [127 << 16; 2], [-FULL; 2]]);
    assert_eq!(one(wav(1, 2, 16, &[0, 1, 0, 0x80])), [[1 << 16, -FULL]]);
    assert_eq!(one(wav(1, 1, 24, &[1, 2, 3])), [[0x03_0201; 2]]);
    assert_eq!(one(wav(3, 1, 32, &(-0.5f32).to_le_bytes())), [[-FULL / 2; 2]]);
    assert_eq!(one(wav(3, 1, 32, &f32::NAN.to_le_bytes())), [[0; 2]]);
    assert_eq!(one(wav(3, 1, 64, &0.25f64.to_le_bytes())), [[FULL / 4; 2]]);
    assert_eq!(one(wav(7, 1, 8, &[0xFF, 0x80])), [[0; 2], [32_124 << 8; 2]]);
    assert_eq!(one(wav(6, 1, 8, &[0xD5, 0xAA])), [[8 << 8; 2], [32_256 << 8; 2]]);
    assert!(matches!(open(wav(2, 1, 4, &[0; 8])), Err(Error::Unsupported)));
}

/// Tones at another rate are the same tones, and nothing else.
#[test]
fn resampling_keeps_tones() {
    for (from, to) in [(44_100u32, 48_000u32), (8000, 48_000), (96_000, 48_000), (22_050, 48_000), (192_000, 48_000), (48_000, 48_000)] {
        for hz in [440, 3000] {
            let tone = |rate: u32, i: u64| (sin(turn(i * hz % rate as u64, rate as u64)) >> 8) as i32;
            let new: Vec<Frame> = (0..from as u64 / 2).map(|i| [tone(from, i), -tone(from, i)]).collect();
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            for part in new.chunks(777) {
                r.push(part, &mut out);
            }
            let (want, had) = (to as usize / 2, out.len());
            r.end(&mut out);
            assert!(had <= want && out.len().abs_diff(want) < 2, "{from}: {} of {want}", out.len());
            out.truncate(had);
            // Past the start: 90 dB under a tone at half of full scale.
            let off = out.iter().enumerate().skip(400).map(|(i, f)| (f[0] - tone(to, i as u64)).abs().max((f[0] + f[1]).abs())).max().unwrap();
            assert!(off < FULL / 2 / 30_000, "{from} at {hz}: {off}");
        }
    }
}

/// What does not fit the lower rate is gone, not somewhere else.
#[test]
fn resampling_down_leaves_nothing_behind() {
    let mut r = Resampler::new(96_000, 48_000);
    let new: Vec<Frame> = (0..48_000u64).map(|i| [(sin(turn(i * 30_000 % 96_000, 96_000)) >> 8) as i32; 2]).collect();
    let mut out = Vec::new();
    r.push(&new, &mut out);
    let most = out[400..].iter().map(|f| f[0].abs()).max().unwrap();
    assert!(most < FULL / 2 / 10_000, "{most}");
}

struct Dice(u64);

impl Dice {
    fn next(&mut self, n: usize) -> usize {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }
}

/// Files with wrong bytes, cut, or in the wrong order: no panic, an end, and
/// not more sound than a file of that size can hold.
/// `ROUNDS=n` for more of them.
#[test]
fn damaged_files_do_no_harm() {
    let rounds = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(20);
    let mut files: Vec<_> = ["tagged.mp3", "low.mp3", "mono.mp3", "tagged.ogg", "mono.ogg", "tagged.flac"].iter().map(|n| fixture(n)).collect();
    files.push(wav(1, 2, 16, &[77; 999]));
    let mut dice = Dice(0x1234_5678_9ABC_DEF1);
    for round in 0..rounds {
        for (kind, file) in files.iter().enumerate() {
            let mut b = file.clone();
            // The headers are where the harm would be: half of all go there.
            for _ in 0..1 + dice.next(12) {
                let near = if dice.next(2) == 0 { b.len().min(6000) } else { b.len() };
                let at = dice.next(near);
                match dice.next(6) {
                    0 => b.truncate(at.max(1)),
                    1 => {
                        let n = dice.next(300).min(b.len() - at);
                        b.drain(at..at + n);
                    }
                    2 => {
                        let n = dice.next(300).min(b.len() - at);
                        let piece = b[at..at + n].to_vec();
                        let to = dice.next(b.len());
                        b.splice(to..to, piece);
                    }
                    3 => b[at] = [0, 0xFF, 0x7F, 0x80][dice.next(4)],
                    4 => b[at] ^= 1 << dice.next(8),
                    _ => b[at] = dice.next(256) as u8,
                }
                if b.is_empty() {
                    b.push(0);
                }
            }
            if kind == 3 || kind == 4 {
                checksums(&mut b);
            }
            let size = b.len();
            let Ok(mut s) = open(b) else { continue };
            s.cover();
            let mut out = Vec::new();
            for seek in [None, Some(5000), Some(u64::MAX)] {
                if let Some(to) = seek {
                    let _ = s.seek(to);
                }
                let mut n = 0;
                while let Ok(true) = s.next(&mut out) {
                    // The most is FLAC's: 65535 of one value in 14 bytes.
                    n += out.len();
                    assert!(n <= size * 65_535 / 8, "round {round} of file {kind}");
                    out.clear();
                }
            }
        }
    }
}

/// Makes the pages' sums right again: what is wrong is to be read.
fn checksums(b: &mut [u8]) {
    let mut at = 0;
    while let Some(i) = b[at..].windows(4).position(|w| w == b"OggS") {
        at += i;
        crate::ogg::sign(&mut b[at..]);
        at += 4;
    }
}

#[test]
fn a_page_cut_by_the_end_of_the_view_is_found() {
    let mut p = b"OggS\0".to_vec();
    p.resize(26, 0);
    p.push(255);
    p.resize(27 + 255 + 255 * 255, 255);
    crate::ogg::sign(&mut p);
    let b = [vec![0; 1000], p, vec![0; 100_000]].concat();
    let mut input = crate::Input::new(Box::new(b));
    let end = input.size;
    assert_eq!(crate::ogg::find(&mut input, 0, end, None).map(|p| p.at), Some(1000));
}
