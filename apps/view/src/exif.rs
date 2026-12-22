//! How a camera was held: photos of phones are stored as the sensor saw
//! them, with the turn to make written in the file (EXIF).

/// Quarter turns to the right the JPEG `b` asks for; 0 for no JPEG, nothing
/// asked, and mirrored pictures.
pub fn turns(b: &[u8]) -> u8 {
    match orientation(b) {
        Some(6) => 1,
        Some(3) => 2,
        Some(8) => 3,
        _ => 0,
    }
}

fn orientation(b: &[u8]) -> Option<u16> {
    let mut rest = b.strip_prefix(&[0xFF, 0xD8])?;
    loop {
        let [0xFF, kind, a, b, ..] = *rest else { return None };
        let len = u16::from_be_bytes([a, b]) as usize;
        let part = rest.get(4..2 + len)?;
        if let (0xE1, Some(tiff)) = (kind, part.strip_prefix(b"Exif\0\0")) {
            return in_tiff(tiff);
        }
        // The picture itself starts: nothing said.
        if kind == 0xDA {
            return None;
        }
        rest = &rest[2 + len..];
    }
}

fn in_tiff(t: &[u8]) -> Option<u16> {
    let big = t.starts_with(b"MM");
    let n16 = |at: usize| {
        let b = t.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let b = t.get(4..8)?.try_into().ok()?;
    let list = if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) } as usize;
    let count = n16(list)? as usize;
    let at = (0..count).map(|i| list + 2 + 12 * i).find(|at| n16(*at) == Some(0x0112))?;
    n16(at + 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn photo(big: bool, how: u16) -> Vec<u8> {
        let two = |n: u16| if big { n.to_be_bytes() } else { n.to_le_bytes() };
        let four = |n: u32| if big { n.to_be_bytes() } else { n.to_le_bytes() };
        let mut t = Vec::from(if big { *b"MM\0*" } else { *b"II*\0" });
        t.extend(four(8));
        t.extend(two(2));
        for (tag, v) in [(0x0100, 7), (0x0112, how)] {
            t.extend([two(tag), two(3)].concat());
            t.extend(four(1));
            t.extend([two(v), two(0)].concat());
        }
        let mut b = Vec::from([0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 1, 0xFF, 0xE1]);
        b.extend((t.len() as u16 + 8).to_be_bytes());
        b.extend(b"Exif\0\0");
        b.extend(t);
        b
    }

    #[test]
    fn the_turn_of_a_photo() {
        for (how, n) in [(1, 0), (3, 2), (6, 1), (8, 3), (2, 0), (9, 0)] {
            assert_eq!((turns(&photo(true, how)), turns(&photo(false, how))), (n, n));
        }
        // Cut anywhere, or with any byte wrong, it only says nothing.
        let b = photo(true, 6);
        for i in 0..b.len() {
            turns(&b[..i]);
            for v in [0, 1, 0x7F, 0xFF] {
                let mut c = b.clone();
                c[i] = v;
                turns(&c);
            }
        }
        assert_eq!(turns(b"\x89PNG"), 0);
    }
}
