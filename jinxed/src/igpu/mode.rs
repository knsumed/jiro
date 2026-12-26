//! The timings of a screen: as its EDID gives them, and as the display
//! engine's registers want them.

/// Widths and heights of a picture and what is around it, and its clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    /// kHz.
    pub clock: u32,
    /// Pixels shown, where the pulse starts and ends, all.
    pub across: [u16; 4],
    /// The same, in lines.
    pub down: [u16; 4],
    /// The pulses go up.
    pub up: (bool, bool),
}

const fn cea(clock: u32, across: [u16; 4], down: [u16; 4], up: bool) -> Mode {
    Mode { clock, across, down, up: (up, up) }
}

/// Those that televisions name by number (CTA-861).
const NUMBERED: [(u8, Mode); 8] = [
    (97, cea(594_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], true)),
    (95, cea(297_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], true)),
    (94, cea(297_000, [3840, 4896, 4984, 5280], [2160, 2168, 2178, 2250], true)),
    (16, cea(148_500, [1920, 2008, 2052, 2200], [1080, 1084, 1089, 1125], true)),
    (31, cea(148_500, [1920, 2448, 2492, 2640], [1080, 1084, 1089, 1125], true)),
    (4, cea(74_250, [1280, 1390, 1430, 1650], [720, 725, 730, 750], true)),
    (19, cea(74_250, [1280, 1720, 1760, 1980], [720, 725, 730, 750], true)),
    (1, cea(25_175, [640, 656, 752, 800], [480, 490, 492, 525], false)),
];

/// The CTA extension of an EDID: blocks of data, then descriptions.
fn extension(edid: &[u8]) -> Option<&[u8]> {
    edid.get(128..256).filter(|e| e[0] == 2 && e[1] >= 3)
}

/// Its blocks: the kind, and what is in it.
fn blocks(edid: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let e = extension(edid).unwrap_or(&[0; 3]);
    let end = (e[2] as usize).clamp(4, 127);
    let mut at = 4;
    core::iter::from_fn(move || {
        let head = *e.get(at).filter(|_| at < end)?;
        let next = at + 1 + (head & 0x1F) as usize;
        let block = &e[at + 1..next.min(end)];
        at = next;
        Some((head >> 5, block))
    })
}

/// The highest clock, in kHz, a screen takes by HDMI or DVI: what HDMI's own
/// block says, else what a cable for one link is made for.
pub fn hdmi_most(edid: &[u8]) -> u32 {
    let own = blocks(edid).find(|(kind, b)| *kind == 3 && b.starts_with(&[3, 0xC, 0]));
    own.and_then(|(_, b)| b.get(6)).filter(|v| **v != 0).map_or(165_000, |v| *v as u32 * 5000)
}

impl Mode {
    pub fn size(&self) -> (u32, u32) {
        (self.across[0] as u32, self.down[0] as u32)
    }

    pub fn hz(&self) -> u32 {
        let all = self.across[3] as u32 * self.down[3] as u32;
        (self.clock * 1000 + all / 2).checked_div(all).unwrap_or(0)
    }

    /// One of an EDID's 18-byte descriptions, if it is of a mode that makes
    /// sense and has all its lines at once.
    fn described(d: &[u8]) -> Option<Mode> {
        let clock = u16::from_le_bytes([d[0], d[1]]) as u32 * 10;
        if clock == 0 || d[17] & 0x80 != 0 {
            return None;
        }
        let of = |low: u8, high: u8| low as u16 | (high as u16 & 0xF) << 8;
        let (w, h) = (of(d[2], d[4] >> 4), of(d[5], d[7] >> 4));
        let x = w + (d[8] as u16 | (d[11] as u16 >> 6) << 8);
        let y = h + ((d[10] >> 4) as u16 | (d[11] as u16 >> 2 & 3) << 4);
        let across = [w, x, x + (d[9] as u16 | (d[11] as u16 >> 4 & 3) << 8), w + of(d[3], d[4])];
        let down = [h, y, y + ((d[10] & 0xF) as u16 | (d[11] as u16 & 3) << 4), h + of(d[6], d[7])];
        let up = (d[17] & 0x1A == 0x1A, d[17] & 0x1C == 0x1C);
        let m = Mode { clock, across, down, up };
        m.sound().then_some(m)
    }

    fn sound(&self) -> bool {
        let grows = |v: [u16; 4]| v[0] <= v[1] && v[1] < v[2] && v[2] <= v[3] && v[0] < v[3];
        grows(self.across) && grows(self.down) && (640..=8192).contains(&self.across[0]) && (480..=4320).contains(&self.down[0])
    }

    /// The best of the modes `edid` names that `can` be shown: the one the
    /// screen likes best, else the largest, of those of 50 Hz at least.
    pub fn best(edid: &[u8], can: impl Fn(&Mode) -> bool) -> Option<Mode> {
        let mut best: Option<Mode> = None;
        let mut try_one = |m: Mode, likes: bool| {
            // A smaller picture rather than one that crawls.
            let rank = |m: &Mode| (m.hz() >= 50, m.across[0] as u32 * m.down[0] as u32, m.clock);
            if can(&m) && best.is_none_or(|b| likes || rank(&m) > rank(&b)) {
                best = Some(m);
                return likes;
            }
            false
        };
        for (i, d) in edid.get(54..126)?.chunks_exact(18).enumerate() {
            if Mode::described(d).is_some_and(|m| try_one(m, i == 0)) {
                return best;
            }
        }
        for (_, block) in blocks(edid).filter(|b| b.0 == 2) {
            for v in block {
                // The top bit only says "native" for the first 64.
                let v = if *v > 192 { *v } else { *v & 0x7F };
                if let Some((_, m)) = NUMBERED.iter().find(|n| n.0 == v) {
                    try_one(*m, false);
                }
            }
        }
        if let Some(e) = extension(edid) {
            let end = (e[2] as usize).clamp(4, 127);
            if e[2] >= 4 {
                e[end..127].chunks_exact(18).filter_map(Mode::described).for_each(|m| {
                    try_one(m, false);
                });
            }
        }
        // Every screen has this one.
        best.or_else(|| Some(NUMBERED[7].1).filter(&can))
    }

    /// The transcoder's six: all and blank, pulse, across and then down.
    pub fn registers(&self) -> [u32; 6] {
        let pair = |a: u16, b: u16| (a as u32 - 1) | (b as u32 - 1) << 16;
        let three = |v: [u16; 4]| [pair(v[0], v[3]), pair(v[0], v[3]), pair(v[1], v[2])];
        let ([a, b, c], [d, e, f]) = (three(self.across), three(self.down));
        [a, b, c, d, e, f]
    }

    /// Back from them; the clock is not among them.
    pub fn read(r: [u32; 6]) -> Mode {
        let half = |v: u32| [(v & 0xFFFF) as u16 + 1, (v >> 16) as u16 + 1].map(|v| v.max(1));
        let four = |all: u32, pulse: u32| {
            let ([shown, all], [start, end]) = (half(all & 0x7FFF_7FFF), half(pulse & 0x7FFF_7FFF));
            [shown, start, end, all]
        };
        Mode { clock: 0, across: four(r[0], r[2]), down: four(r[3], r[5]), up: (false, false) }
    }
}

/// A picture of size `src` in the middle of a screen of size `dst`, as large
/// as it can be without being bent: x, y, width, height.
pub fn window(src: (u32, u32), dst: (u32, u32)) -> [u32; 4] {
    let (w, h) = if src.0 as u64 * dst.1 as u64 >= dst.0 as u64 * src.1 as u64 {
        (dst.0, (dst.0 as u64 * src.1 as u64 / src.0.max(1) as u64) as u32)
    } else {
        ((dst.1 as u64 * src.0 as u64 / src.1.max(1) as u64) as u32, dst.1)
    };
    let (w, h) = (w & !1, h & !1);
    [(dst.0 - w) / 2, (dst.1 - h) / 2, w, h]
}
