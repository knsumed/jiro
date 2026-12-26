//! Models of the display engine's registers.

mod engine;

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::pwm::Pwm;
use super::*;
use crate::device::Regs;

/// Registers that hold what is written, and what was written, in order.
#[derive(Default)]
struct Model {
    regs: BTreeMap<u64, u32>,
    log: Vec<(u64, u32)>,
}

#[derive(Clone, Copy)]
struct Card(&'static RefCell<Model>);

fn card(regs: &[(u64, u32)]) -> Card {
    Card(Box::leak(Box::new(RefCell::new(Model { regs: regs.iter().copied().collect(), log: vec![] }))))
}

impl Regs for Card {
    fn r8(&self, _: u64) -> u8 {
        panic!("one byte of a register")
    }
    fn w8(&self, _: u64, _: u8) {
        panic!("one byte of a register")
    }
    fn r16(&self, _: u64) -> u16 {
        panic!("half a register")
    }
    fn w16(&self, _: u64, _: u16) {
        panic!("half a register")
    }
    fn r32(&self, at: u64) -> u32 {
        self.0.borrow().regs.get(&at).copied().unwrap_or(0)
    }
    fn w32(&self, at: u64, v: u32) {
        let mut m = self.0.borrow_mut();
        m.regs.insert(at, v);
        m.log.push((at, v));
    }
    fn delay(&self, _: u32) {}
}

#[test]
fn the_chips_that_are_known() {
    for (id, f) in [(0x1616, Family::Broadwell), (0x9BF6, Family::Skylake), (0x3EA0, Family::Skylake), (0x9A49, Family::TigerLake), (0x46D4, Family::AlderLakeP), (0xA780, Family::AlderLakeS)] {
        assert_eq!(family(id), Some(f), "{id:x}");
    }
    // Haswell; QEMU's.
    assert_eq!((family(0x0A16), family(0x1111)), (None, None));
}

#[test]
fn the_panels_pulses_of_each_kind() {
    const ON: u32 = 1 << 31;
    // Broadwell, by the CPU's length; Sunrise Point; Cannon Point; Ice
    // Lake's second; AMD with 12 bits of 16.
    let all: [(u16, Option<Family>, &[(u64, u32)], u64, u32); 6] = [
        // Comet Lake's bridge that is a Kaby Lake's (i915: PCH_SPT).
        (0xA3C8, Some(Family::Skylake), &[(0xC8250, ON), (0xC8254, 1000 << 16 | 600)], 0xC8254, 1000 << 16 | 500),
        (0x9CC3, Some(Family::Broadwell), &[(0xC8250, ON), (0x48250, ON), (0xC8254, 1000 << 16), (0x48254, 600)], 0x48254, 500),
        (0x9D4E, Some(Family::Skylake), &[(0xC8250, ON), (0xC8254, 1000 << 16 | 600)], 0xC8254, 1000 << 16 | 500),
        (0x9D84, Some(Family::Skylake), &[(0xC8250, ON), (0xC8254, 96000), (0xC8258, 57600)], 0xC8258, 48000),
        (0x3482, Some(Family::IceLake), &[(0xC8350, ON), (0xC8354, 96000), (0xC8358, 57600)], 0xC8358, 48000),
        (0, None, &[(0x17520, ON | 1 << 30 | 0x9600), (0x17528, 12 << 16 | 0xFA0)], 0x17520, ON | 1 << 30 | 0x7D00),
    ];
    for (bridge, family, regs, at, half) in all {
        let c = card(regs);
        let p = family.map_or_else(|| Pwm::amd(c), |f| Pwm::intel(c, f, bridge)).expect("lit");
        assert_eq!(p.percent(), 60, "{bridge:x}");
        p.set(50);
        assert_eq!((c.r32(at), p.percent()), (half, 50), "{bridge:x}");
        p.set(0);
        assert!(p.percent() >= 4, "never dark");
        p.set(255);
        assert_eq!(p.percent(), 100);
        // Nothing but that length was written.
        assert!(c.0.borrow().log.iter().all(|(to, v)| *to == at && (v ^ half) & if at == 0xC8258 || at == 0xC8358 { 0 } else { !0xFFFF } == 0), "{bridge:x}");
        // Lost in a sleep: as the firmware had it.
        c.0.borrow_mut().regs.clear();
        let n = c.0.borrow().log.len();
        p.set(50);
        assert_eq!(c.0.borrow().log.len(), n, "no pulses: nothing to change");
        p.woken();
        assert_eq!(p.percent(), 60, "{bridge:x}");
        // On already: nothing is written.
        let n = c.0.borrow().log.len();
        p.woken();
        assert_eq!(c.0.borrow().log.len(), n);
    }
    // Not lit, or not there.
    assert!(Pwm::intel(card(&[(0xC8254, 1000 << 16 | 600)]), Family::Skylake, 0x9D4E).is_none());
    let gone = [0xC8250, 0xC8254, 0xC8258, 0xC8350, 0xC8354, 0xC8358].map(|at| (at, !0));
    assert!(Pwm::intel(card(&gone), Family::TigerLake, 0xA082).is_none());
}

#[test]
fn a_start_the_driver_spoils_is_the_last_with_it() {
    use super::trial::{good, Trial, GOOD_MS};
    // Never by itself.
    for text in [&b""[..], b"off\n", b"yes", b"ON", b"on on", &[0xFF; 9]] {
        assert_eq!((Trial::read(text), Trial::read(text).next()), (Trial::Off, None));
    }
    for t in [Trial::Off, Trial::On, Trial::Trying] {
        assert_eq!(Trial::read(t.text().as_bytes()), t);
    }
    // Kept, then a start that ends before it was seen to be good, then one
    // without the driver, and it stays off.
    let first = Trial::On.next();
    assert_eq!(first, Some(Trial::Trying));
    assert_eq!(first.and_then(Trial::next), Some(Trial::Off));
    assert_eq!(Trial::Off.next(), None);
    // Good: open, for a while, and used after that.
    assert!(good(1000, true, 1000 + GOOD_MS));
    assert!(!good(1000, false, 1000 + GOOD_MS) && !good(1000, true, 999 + GOOD_MS) && !good(u64::MAX, true, 5));
}
