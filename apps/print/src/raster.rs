//! Pages as printers without a driver read them, 8 bits a colour: PWG Raster
//! (PWG 5102.4) and Apple's URF, whose head is known from CUPS's
//! `cups/raster-stream.c` (Apache 2.0; read, not copied). Both pack lines
//! the same way.

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pwg,
    Urf,
}

/// How the printer wants its pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Form {
    pub kind: Kind,
    /// Three colours a pixel, not one grey.
    pub colour: bool,
    pub dpi: u32,
    /// The paper, in pixels.
    pub w: u32,
    pub h: u32,
}

/// What comes before the first of `pages` pages.
pub fn start(f: &Form, pages: u32) -> Vec<u8> {
    match f.kind {
        Kind::Pwg => b"RaS2".to_vec(),
        Kind::Urf => [&b"UNIRAST\0"[..], &pages.to_be_bytes()].concat(),
    }
}

/// Adds the page `px` (0xRRGGBB, `f.w` a line), one of `pages`; each of its
/// pixels is `double` of the paper's each way.
pub fn page(f: &Form, pages: u32, px: &[u32], double: usize, out: &mut Vec<u8>) {
    let bytes = if f.colour { 3 } else { 1 };
    match f.kind {
        Kind::Pwg => {
            let at = out.len();
            out.resize(at + 1796, 0);
            let h = &mut out[at..];
            h[..9].copy_from_slice(b"PwgRaster");
            // The paper in points.
            let point = |n: u32| (n * 72 + f.dpi / 2) / f.dpi;
            let words = [
                (276, f.dpi), (280, f.dpi), (340, 1), (352, point(f.w)), (356, point(f.h)), (372, f.w), (376, f.h),
                (384, 8), (388, 8 * bytes), (392, f.w * bytes), (400, if f.colour { 19 } else { 18 }), (420, bytes),
                (452, pages), (456, 1), (460, 1), (480, 0xFF_FFFF),
            ];
            for (at, v) in words {
                h[at..at + 4].copy_from_slice(&v.to_be_bytes());
            }
        }
        Kind::Urf => {
            // Bits, colours, one side, normal, any paper from anywhere.
            out.extend([8 * bytes as u8, f.colour as u8, 1, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
            for v in [f.w, f.h, f.dpi, 0, 0] {
                out.extend(v.to_be_bytes());
            }
        }
    }
    let row = (f.w as usize).div_ceil(double);
    let mut line = Vec::new();
    let mut y = 0;
    while y < f.h as usize {
        let of = |y: usize| &px[y / double * row..][..row];
        let mut same = 1;
        while same < 256 && y + same < f.h as usize && of(y + same) == of(y) {
            same += 1;
        }
        line.clear();
        for x in 0..f.w as usize {
            let c = of(y)[x / double];
            if f.colour {
                line.extend(&c.to_be_bytes()[1..]);
            } else {
                line.push(grey(c));
            }
        }
        out.push((same - 1) as u8);
        pack(&line, bytes as usize, out);
        y += same;
    }
}

pub fn grey(c: u32) -> u8 {
    let [_, r, g, b] = c.to_be_bytes().map(u32::from);
    ((r * 77 + g * 151 + b * 28) >> 8) as u8
}

/// A line: n-1 and a pixel n times over, or 257-n and n pixels.
fn pack(line: &[u8], bytes: usize, out: &mut Vec<u8>) {
    let n = line.len() / bytes;
    let at = |i: usize| &line[i * bytes..(i + 1) * bytes];
    let mut i = 0;
    while i < n {
        let same = (i + 1..n).take(127).take_while(|&k| at(k) == at(i)).count() + 1;
        if same > 1 {
            out.push((same - 1) as u8);
            out.extend(at(i));
            i += same;
            continue;
        }
        let end = (i + 1..n).take(127).find(|&k| k + 1 < n && at(k) == at(k + 1)).unwrap_or((i + 128).min(n));
        // One alone is one time over.
        out.push(if end - i == 1 { 0 } else { (257 - (end - i)) as u8 });
        out.extend(&line[i * bytes..end * bytes]);
        i = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(mut b: &[u8], w: usize, h: usize, bytes: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < w * h * bytes {
            let (lines, start) = (b[0] as usize + 1, out.len());
            b = &b[1..];
            while out.len() - start < w * bytes {
                let n = b[0] as usize;
                if n < 128 {
                    (0..=n).for_each(|_| out.extend(&b[1..1 + bytes]));
                    b = &b[1 + bytes..];
                } else {
                    assert_ne!(n, 128);
                    out.extend(&b[1..1 + (257 - n) * bytes]);
                    b = &b[1 + (257 - n) * bytes..];
                }
            }
            let line = out[start..].to_vec();
            assert_eq!(line.len(), w * bytes, "a line ends where it ends");
            (1..lines).for_each(|_| out.extend(&line));
        }
        assert!(b.is_empty() && out.len() == w * h * bytes);
        out
    }

    #[test]
    fn pages_come_back_as_they_were() {
        let mut seed = 1u32;
        for (w, h) in [(1, 1), (300, 700), (129, 3), (513, 2)] {
            for colour in [false, true] {
                for double in [1, 2] {
                    let (rw, rh) = ((w as usize).div_ceil(double), (h as usize).div_ceil(double));
                    let px: Vec<u32> = (0..rw * rh).map(|i| {
                        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                        if i / rw % 300 > 2 { 0xFFFFFF } else if i % 200 < 100 { seed >> 8 } else { (seed >> 30) * 0x10203 }
                    }).collect();
                    let bytes = if colour { 3 } else { 1 };
                    let f = Form { kind: Kind::Pwg, colour, dpi: 300, w, h };
                    let mut out = Vec::new();
                    page(&f, 1, &px, double, &mut out);
                    let want: Vec<u8> = (0..(w * h) as usize).flat_map(|i| {
                        let c = px[i / w as usize / double * rw + i % w as usize / double];
                        if colour { c.to_be_bytes()[1..].to_vec() } else { [grey(c)].to_vec() }
                    }).collect();
                    assert!(unpack(&out[1796..], w as usize, h as usize, bytes) == want);
                    let mut urf = Vec::new();
                    page(&Form { kind: Kind::Urf, ..f }, 1, &px, double, &mut urf);
                    assert!(urf[32..] == out[1796..]);
                }
            }
        }
        assert_eq!((grey(0xFFFFFF), grey(0)), (255, 0));
    }
}
