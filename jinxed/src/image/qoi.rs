//! QOI ("quite OK image", qoiformat.org): runs, recent colours and small
//! differences, in RGB or RGBA.

use super::{argb, be32, check_size, Error, Format, Info};
use crate::gfx::Color;

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let (w, h) = (be32(b, 4)?, be32(b, 8)?);
    check_size(w, h)?;
    Ok(Info { format: Format::Qoi, w, h, scratch: 0, moving: false })
}

pub fn decode(b: &[u8], out: &mut [Color]) -> Result<(), Error> {
    let mut src = b.get(14..).ok_or(Error::Damaged)?.iter().copied();
    let mut next = || src.next().ok_or(Error::Damaged);
    let mut seen = [[0u8; 4]; 64];
    let mut p = [0, 0, 0, 255u8];
    let mut run = 0;
    for px in out {
        if run > 0 {
            run -= 1;
        } else {
            match next()? {
                0xFE => (p[0], p[1], p[2]) = (next()?, next()?, next()?),
                0xFF => p = [next()?, next()?, next()?, next()?],
                op => match op >> 6 {
                    0 => p = seen[op as usize],
                    1 => {
                        for (c, s) in p.iter_mut().zip([4, 2, 0]) {
                            *c = c.wrapping_add(op >> s & 3).wrapping_sub(2);
                        }
                    }
                    2 => {
                        let (g, d) = ((op & 63).wrapping_sub(32), next()?);
                        p[0] = p[0].wrapping_add(g).wrapping_add(d >> 4).wrapping_sub(8);
                        p[1] = p[1].wrapping_add(g);
                        p[2] = p[2].wrapping_add(g).wrapping_add(d & 15).wrapping_sub(8);
                    }
                    _ => run = op & 63,
                },
            }
            let at = p.iter().zip([3, 5, 7, 11]).map(|(&c, k)| c as usize * k).sum::<usize>() % 64;
            seen[at] = p;
        }
        *px = argb(p[3], p[0], p[1], p[2]);
    }
    Ok(())
}
