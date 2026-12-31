//! What a card's driver reads one bit at a time: the EEPROM with the card's
//! address (Microwire, 93C46 to 93C86) and the registers of a PHY (MDIO,
//! IEEE 802.3 clause 22). The caller's closures move one bit each.

/// The bits of an EEPROM's word number: 6 for a 93C46, 10 for a 93C86.
const WIDTHS: core::ops::RangeInclusive<u32> = 6..=11;
/// Start bit, then "read".
const READ: [bool; 3] = [true, true, false];

/// Reads the EEPROM's first words into `out`. `select` turns the chip on
/// or off; `clock` gives it one bit and returns the one it says after the
/// clock's edge. False if no chip answers.
pub fn eeprom(out: &mut [u16], mut select: impl FnMut(bool), mut clock: impl FnMut(bool) -> bool) -> bool {
    let begin = |select: &mut dyn FnMut(bool), clock: &mut dyn FnMut(bool) -> bool| {
        select(true);
        for b in READ {
            clock(b);
        }
    };
    // It says 0 once it has the whole word number: that tells its size.
    begin(&mut select, &mut clock);
    let width = (1..=*WIDTHS.end()).find(|_| !clock(false)).filter(|w| WIDTHS.contains(w));
    select(false);
    let Some(width) = width else { return false };
    for (word, v) in out.iter_mut().enumerate() {
        begin(&mut select, &mut clock);
        for i in (0..width).rev() {
            clock(word >> i & 1 != 0);
        }
        *v = (0..16).fold(0, |v, _| v << 1 | clock(false) as u16);
        select(false);
    }
    true
}

/// Reads register `reg` of PHY `phy`: None if none is there. `out` sends a
/// bit, `input` takes one before its clock's edge.
pub fn mdio(phy: u8, reg: u8, mut out: impl FnMut(bool), mut input: impl FnMut() -> bool) -> Option<u16> {
    for _ in 0..32 {
        out(true);
    }
    // Start, read, which PHY, which register.
    let head = 0b0110 << 10 | (phy as u16 & 31) << 5 | reg as u16 & 31;
    for i in (0..14).rev() {
        out(head >> i & 1 != 0);
    }
    // The wire changes hands: the PHY, if any, pulls it down.
    input();
    let there = !input();
    let v = (0..16).fold(0, |v, _| v << 1 | input() as u16);
    // One more clock, and it lets go of it.
    input();
    there.then_some(v)
}

/// A PHY's status register, and in it: the link is up; it is a PHY.
pub const BMSR: u8 = 1;

pub fn is_phy(bmsr: u16) -> bool {
    // It can do 10 or 100 Mb/s, and has more registers than two.
    bmsr != 0xFFFF && bmsr & 0x7800 != 0
}

pub fn link(bmsr: u16) -> bool {
    is_phy(bmsr) && bmsr & 1 << 2 != 0
}

/// Both ends agreed on full duplex: from what this end offers (register 4)
/// and what the other does (5), the best they share.
pub fn full_duplex(ours: u16, theirs: u16) -> bool {
    match ours & theirs {
        both if both & 1 << 8 != 0 => true,
        both if both & 1 << 7 != 0 => false,
        both => both & 1 << 6 != 0,
    }
}

/// What both ends of a cable agreed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Speed {
    pub mbit: u16,
    pub full: bool,
}

/// From register 17 of Atheros' and Marvell's PHYs: None until they agree.
pub fn speed_of_17(v: u16) -> Option<Speed> {
    let mbit = [10, 100, 1000].get((v >> 14) as usize).filter(|_| v & 1 << 11 != 0)?;
    Some(Speed { mbit: *mbit, full: v & 1 << 13 != 0 })
}

/// The same from the registers any PHY has, for one that says it is done:
/// what this end offers (4) and the other (5), and for a gigabit (9, 10).
/// None if they have nothing in common.
pub fn agreed(ours: u16, theirs: u16, ours_fast: u16, theirs_fast: u16) -> Option<Speed> {
    // The other end's bits are two places further.
    let fast = ours_fast & theirs_fast >> 2;
    if fast & 0b11 << 8 != 0 {
        return Some(Speed { mbit: 1000, full: fast & 1 << 9 != 0 });
    }
    let mbit = match ours & theirs {
        both if both & 0b11 << 7 != 0 => 100,
        both if both & 0b11 << 5 != 0 => 10,
        _ => return None,
    };
    Some(Speed { mbit, full: full_duplex(ours, theirs) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A Microwire EEPROM with word numbers of `width` bits.
    struct Chip {
        width: usize,
        words: Vec<u16>,
        sent: Vec<bool>,
        on: bool,
    }

    impl Chip {
        fn clock(&mut self, b: bool) -> bool {
            assert!(self.on, "a clock with the chip off");
            self.sent.push(b);
            let n = self.sent.len();
            let last = 3 + self.width;
            if n < last {
                return true;
            }
            let word = self.sent[3..last].iter().fold(0, |v, &b| v << 1 | b as usize);
            assert_eq!(self.sent[..3], READ);
            n != last && self.words[word] >> (15 - (n - last - 1) % 16) & 1 != 0
        }
    }

    #[test]
    fn eeproms_of_both_sizes() {
        for width in [6, 8] {
            let words = (0..1 << width).map(|w| 0x8001 ^ (w * 0x111) as u16).collect();
            let chip = RefCell::new(Chip { width, words, sent: vec![], on: false });
            let select = |on| {
                let mut c = chip.borrow_mut();
                c.sent.clear();
                c.on = on;
            };
            let mut out = [0; 13];
            assert!(eeprom(&mut out, select, |b| chip.borrow_mut().clock(b)));
            assert_eq!((out[0], out[1], out[12]), (0x8001, 0x8110, 0x8001 ^ 0xCCC));
            assert!(!chip.borrow().on);
        }
    }

    #[test]
    fn what_two_ends_agree_on() {
        let speed = |mbit, full| Some(Speed { mbit, full });
        assert_eq!(agreed(0x1E1, 0xCDE1, 0x300, 0x3800), speed(1000, true));
        assert_eq!(agreed(0x1E1, 0xCDE1, 0x300, 0x0400), speed(1000, false));
        assert_eq!(agreed(0x1E1, 0xCDE1, 0x200, 0x0400), speed(100, true));
        assert_eq!(agreed(0x1E1, 0xCDE1, 0, 0x3800), speed(100, true));
        assert_eq!(agreed(0x1E1, 0x00E1, 0x300, 0), speed(100, false));
        assert_eq!(agreed(0x1E1, 0x0061, 0x300, 0), speed(10, true));
        assert_eq!(agreed(0x1E1, 0x0021, 0x300, 0), speed(10, false));
        assert_eq!(agreed(0x1E1, 1, 0x300, 0), None);
    }

    #[test]
    fn no_eeprom() {
        // Nothing drives the wire: all ones, or all zeros.
        assert!(!eeprom(&mut [0; 3], |_| {}, |_| true));
        assert!(!eeprom(&mut [0; 3], |_| {}, |_| false));
    }

    #[test]
    fn a_phy_answers() {
        let mut sent = vec![];
        // The wire's turn, 16 bits, and the end.
        let mut bits = [true, false].into_iter().chain((0..16).rev().map(|i| 0x786Du16 >> i & 1 != 0)).chain([true]);
        let v = mdio(1, BMSR, |b| sent.push(b), || bits.next().unwrap());
        assert_eq!(v, Some(0x786D));
        assert_eq!(bits.next(), None);
        assert!(sent[..32].iter().all(|&b| b));
        let head: String = sent[32..].iter().map(|&b| if b { '1' } else { '0' }).collect();
        assert_eq!(head, "01100000100001");
        assert_eq!(mdio(1, BMSR, |_| {}, || true), None);
    }

    #[test]
    fn what_a_phy_says() {
        assert!(link(0x786D) && !link(0x7869) && !link(0xFFFF) && !link(0));
        assert!(is_phy(0x7809) && !is_phy(0xFFFF) && !is_phy(0));
        assert!(full_duplex(0x01E1, 0x45E1));
        assert!(!full_duplex(0x01E1, 0x40E1), "100 half before 10 full");
        assert!(full_duplex(0x01E1, 0x4061));
        assert!(!full_duplex(0x01E1, 0), "nothing said: half");
        assert_eq!(speed_of_17(0xA800), Some(Speed { mbit: 1000, full: true }));
        assert_eq!(speed_of_17(0x4800), Some(Speed { mbit: 100, full: false }));
        assert_eq!((speed_of_17(0xA000), speed_of_17(0xFFFF)), (None, None));
    }
}
