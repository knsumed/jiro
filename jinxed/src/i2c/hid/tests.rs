use super::super::designware::tests::Chip;
use super::super::designware::{Bus, Family, Regs};
use super::*;
use crate::usb::hid::tests::TOUCHPAD;
use crate::usb::hid::{Input, Kind, Out};
use crate::usb::pad::Id;

/// A touchpad on a bus, and the way to it.
struct Laptop {
    chip: Chip,
    bus: Bus,
}

impl Link for Laptop {
    fn transfer(&mut self, out: &[u8], into: &mut [u8]) -> Result<(), Fault> {
        self.bus.transfer(&mut self.chip, (0x2C, true), out, into)
    }
    fn wait(&mut self, ms: u32) {
        self.chip.wait(ms * 1000);
    }
}

fn descriptor(words: [u16; 13]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).chain([0; 4]).collect()
}

const WORDS: [u16; 13] = [30, 0x100, TOUCHPAD.len() as u16, 0x21, 0x24, 17, 0x25, 17, 0x22, 0x23, 0x06CB, 0x1234, 1];

fn laptop(words: [u16; 13]) -> Laptop {
    let mut chip = Chip::new(Family::Tiger, 0x2C);
    chip.slave.registers = vec![(0x20, descriptor(words)), (0x21, TOUCHPAD.to_vec())];
    let mut bus = Bus::new(Family::Tiger, [None; 2]);
    bus.start(&mut chip).unwrap();
    Laptop { chip, bus }
}

/// From the bus to the pointer.
#[test]
fn a_touchpad_from_its_descriptor_to_the_pointer() {
    let mut l = laptop(WORDS);
    let mut buf = Box::new([0; DESCRIPTION]);
    let (d, len) = start(&mut l, 0x20, &mut buf).unwrap();
    assert_eq!((&buf[..len], d.vendor, d.product, d.longest), (TOUCHPAD, 0x06CB, 0x1234, 17));
    assert_eq!(l.chip.slave.told, [vec![0x22, 0, 0, 8], vec![0x22, 0, 0, 1]], "power, reset");
    let mut input = Box::new(Input::new());
    assert!(input.start(Kind::Other, &buf[..len], None, Id::default()) && input.touchpad);
    l.chip.slave.told.clear();
    for k in 0..4 {
        let Some((id, b, n)) = input.modes(k) else { break };
        l.transfer(d.report(To::Feature, id, &b[..n]).bytes(), &mut []).unwrap();
    }
    assert_eq!(l.chip.slave.told, [vec![0x22, 0, 0x33, 3, 0x23, 0, 4, 0, 3, 3], vec![0x22, 0, 0x36, 3, 0x23, 0, 4, 0, 6, 3]]);
    // A finger to the right, one report every 10 ms.
    let mut far = 0;
    let mut read = [0; 17];
    for k in 0..40u16 {
        let x = (1000 + 30 * k).to_le_bytes();
        l.chip.slave.reports.push_back([&[1, 3, x[0], x[1], 0, 4, 0, 0, 0, 0, 0][..], &(100 * k).to_le_bytes(), &[1, 0]].concat());
        l.transfer(&[], &mut read).unwrap();
        let r = report(&read).unwrap();
        input.report(r, 10 * k as u64, None, &mut |o| if let Out::Pointer(p) = o { far += p.dx as i32 });
        l.wait(8);
    }
    assert!(far > 100, "{far}");
    l.transfer(&[], &mut read).unwrap();
    assert_eq!(report(&read), None, "nothing new");
}

#[test]
fn a_sleepy_one_and_those_that_lie() {
    let mut buf = Box::new([0; DESCRIPTION]);
    let mut l = laptop(WORDS);
    l.chip.slave.deaf = 1;
    assert!(start(&mut l, 0x20, &mut buf).is_ok(), "it wakes at the first try");
    l.chip.slave.deaf = 99;
    assert_eq!(start(&mut l, 0x20, &mut buf), Err(Failed::Bus(Fault::Nobody)));
    for (i, v) in [(0, 29), (1, 0x200), (2, 0), (2, 4097), (5, 2), (5, 0)] {
        let mut w = WORDS;
        w[i] = v;
        assert_eq!(start(&mut laptop(w), 0x20, &mut buf), Err(Failed::Descriptor), "{i}: {v}");
    }
    assert_eq!(start(&mut laptop([0xFFFF; 13]), 0x20, &mut buf), Err(Failed::Descriptor));
}

#[test]
fn reports_and_commands() {
    for (b, r) in [
        (&[5, 0, 1, 2, 3, 0, 0][..], Some(&[1, 2, 3][..])),
        (&[0, 0, 1, 2], None),
        (&[2, 0, 1, 2], None),
        (&[1, 0, 1, 2], None),
        (&[0xFF, 0xFF, 1, 2], None),
        (&[5, 0, 1, 2], None),
        (&[5], None),
        (&[], None),
    ] {
        assert_eq!(report(b), r, "{b:?}");
    }
    let d = Device { output: (0x25, 6), command: 0x22, data: 0x23, ..Device::default() };
    assert_eq!(d.report(To::Output, 1, &[1, 7]).bytes(), [0x25, 0, 4, 0, 1, 7]);
    assert_eq!(d.report(To::Output, 1, &[1, 7, 0, 0, 0]).bytes(), [0x22, 0, 0x21, 3, 0x23, 0, 7, 0, 1, 7, 0, 0, 0], "longer than its register takes");
    assert_eq!(d.report(To::Feature, 0x20, &[0x20, 7]).bytes(), [0x22, 0, 0x3F, 3, 0x20, 0x23, 0, 4, 0, 0x20, 7]);
    assert_eq!(d.report(To::Feature, 255, &[255; 8]).bytes().len(), 17, "the longest");
    assert_eq!(d.power(false).bytes(), [0x22, 0, 1, 8]);
}
