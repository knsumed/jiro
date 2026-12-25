use super::*;
use crate::keyboard::{Decoder, Key};
use crate::usb::report::MAX_FIELDS;

const NO_ID: Id = Id { vendor: 0, product: 0, version: 0 };

fn input(kind: Kind, desc: &[u8]) -> Box<Input> {
    let mut i = Box::new(Input::new());
    assert!(i.start(kind, desc, None, NO_ID));
    i
}

/// What the reports come to, one after another.
fn sent(i: &mut Input, reports: &[&[u8]]) -> Vec<Out> {
    let mut v = vec![];
    for r in reports {
        i.report(r, 0, None, &mut |o| v.push(o));
    }
    v
}

fn bytes(out: Vec<Out>) -> Vec<u8> {
    out.into_iter().map(|o| if let Out::Key(b) = o { b } else { panic!("{o:?}") }).collect()
}

/// The keys jinxed's PS/2 decoder makes of a boot keyboard's reports.
fn typed(reports: &[[u8; 8]]) -> Vec<Key> {
    let mut i = input(Kind::Keyboard, &[]);
    let reports: Vec<&[u8]> = reports.iter().map(|r| &r[..]).collect();
    let mut d = Decoder::new();
    bytes(sent(&mut i, &reports)).into_iter().filter_map(|b| d.feed(b)).collect()
}

fn packets(i: &mut Input, reports: &[&[u8]]) -> Vec<Packet> {
    sent(i, reports).into_iter().map(|o| if let Out::Pointer(p) = o { p } else { panic!("{o:?}") }).collect()
}

const A: u8 = 0x04;
const B: u8 = 0x05;
const C: u8 = 0x06;

#[test]
fn only_new_presses_are_typed() {
    assert_eq!(typed(&[[0, 0, A, 0, 0, 0, 0, 0], [0, 0, A, B, 0, 0, 0, 0], [0; 8]]), [Key::Char('a'), Key::Char('b')]);
}

#[test]
fn shift_and_ctrl_work() {
    let one = 0x1E;
    assert_eq!(typed(&[[0x02, 0, one, 0, 0, 0, 0, 0], [0; 8]]), [Key::Char('!')]);
    assert_eq!(typed(&[[0x01, 0, C, 0, 0, 0, 0, 0], [0; 8]]), [Key::CtrlC]);
    assert_eq!(typed(&[[0x10, 0, C, 0, 0, 0, 0, 0], [0; 8]]), [Key::CtrlC], "right ctrl");
    assert_eq!(typed(&[[0x02, 0, 0, 0, 0, 0, 0, 0], [0, 0, A, 0, 0, 0, 0, 0]]), [Key::Char('a')], "shift let go");
}

#[test]
fn arrows_and_enter() {
    assert_eq!(typed(&[[0, 0, 0x52, 0, 0, 0, 0, 0], [0, 0, 0x28, 0, 0, 0, 0, 0], [0; 8]]), [Key::Up, Key::Enter]);
}

#[test]
fn print_screen_and_super() {
    assert_eq!(typed(&[[0, 0, 0x46, 0, 0, 0, 0, 0], [0; 8]]), [Key::PrintScreen]);
    let l = 0x0F;
    assert_eq!(typed(&[[0x08, 0, l, 0, 0, 0, 0, 0], [0; 8], [0, 0, l, 0, 0, 0, 0, 0]]), [Key::Lock, Key::Char('l')]);
    assert_eq!(typed(&[[0x80, 0, l, 0, 0, 0, 0, 0], [0; 8]]), [Key::Lock], "right super");
}

#[test]
fn a_held_key_repeats_and_is_let_go_of() {
    let mut i = input(Kind::Keyboard, &[]);
    let (mut out, r) = (vec![], [0, 0, A, 0, 0, 0, 0, 0]);
    for now in [1000, 1010] {
        i.report(&r, now, None, &mut |o| out.push(o));
    }
    assert_eq!(bytes(core::mem::take(&mut out)), [0x1E]);
    assert!(!i.repeat(1499, &mut |o| out.push(o)));
    assert!(i.repeat(1500, &mut |o| out.push(o)) && !i.repeat(1520, &mut |o| out.push(o)) && i.repeat(1540, &mut |o| out.push(o)));
    i.release(1600, &mut |o| out.push(o));
    assert!(!i.repeat(3000, &mut |o| out.push(o)));
    assert_eq!(bytes(out), [0x1E, 0x1E, 0x9E]);
    // Caps Lock and Shift do not.
    for r in [[0, 0, 0x39, 0, 0, 0, 0, 0], [2, 0, 0, 0, 0, 0, 0, 0]] {
        i.report(&r, 0, None, &mut |_| {});
        assert!(!i.repeat(9999, &mut |_| {}));
    }
}

#[test]
fn too_many_keys_changes_nothing() {
    assert_eq!(typed(&[[0, 0, 1, 1, 1, 1, 1, 1]]), []);
    assert_eq!(typed(&[[0, 0, A, 0, 0, 0, 0, 0], [0, 0, 1, 1, 1, 1, 1, 1], [0, 0, A, 0, 0, 0, 0, 0]]), [Key::Char('a')]);
}

#[test]
fn a_boot_mouse_with_a_wheel_or_none() {
    let mut i = input(Kind::Mouse, &[]);
    assert!(i.pointer && !i.keys);
    let got = packets(&mut i, &[&[1, 5, 0xFB], &[0, 0, 0, 1], &[4, 0, 0, 0xFE]]);
    assert_eq!(got[0], Packet { left: true, dx: 5, dy: -5, ..Packet::default() }, "three bytes only");
    assert_eq!(got[1], Packet { dz: -1, ..Packet::default() }, "away from the user is up");
    assert_eq!(got[2], Packet { middle: true, dz: 2, ..Packet::default() });
}

/// Five buttons, 12-bit moves, a wheel and one sideways (AC Pan).
const BIG_MOUSE: &[u8] = &[
    0x05, 1, 0x09, 2, 0xA1, 1, 0x85, 1, 0x09, 1, 0xA1, 0, 0x05, 9, 0x19, 1, 0x29, 5, 0x15, 0, 0x25, 1, 0x95, 5, 0x75, 1, 0x81, 2, 0x95, 1, 0x75, 3,
    0x81, 1, 0x05, 1, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0xF8, 0x26, 0xFF, 0x07, 0x75, 12, 0x95, 2, 0x81, 6, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F,
    0x75, 8, 0x95, 1, 0x81, 6, 0x05, 0x0C, 0x0A, 0x38, 0x02, 0x95, 1, 0x81, 6, 0xC0, 0xC0,
];

#[test]
fn side_buttons_and_a_wheel_sideways() {
    let mut i = input(Kind::Mouse, BIG_MOUSE);
    assert_eq!(i.longest(), 7);
    let got = packets(&mut i, &[&[1, 0x18, 0xFF, 0x2F, 0x00, 0, 3], &[1, 0, 0, 0, 0, 0, 0xFF]]);
    assert_eq!(got[0], Packet { back: true, forward: true, dx: -1, dy: 2, dh: 3, ..Packet::default() });
    assert_eq!(got[1], Packet { dh: -1, ..Packet::default() });
}

/// QEMU's usb-tablet: 3 buttons, X and Y from 0 to 0x7FFF, a wheel.
const TABLET: &[u8] = &[
    0x05, 1, 0x09, 2, 0xA1, 1, 0x09, 1, 0xA1, 0, 0x05, 9, 0x19, 1, 0x29, 3, 0x15, 0, 0x25, 1, 0x95, 3, 0x75, 1, 0x81, 2, 0x95, 1, 0x75, 5, 0x81, 1,
    0x05, 1, 0x09, 0x30, 0x09, 0x31, 0x15, 0, 0x26, 0xFF, 0x7F, 0x35, 0, 0x46, 0xFF, 0x7F, 0x75, 16, 0x95, 2, 0x81, 2, 0x05, 1, 0x09, 0x38, 0x15,
    0x81, 0x25, 0x7F, 0x35, 0, 0x45, 0, 0x75, 8, 0x95, 1, 0x81, 6, 0xC0, 0xC0,
];

#[test]
fn a_tablet_says_where() {
    let mut i = input(Kind::Other, TABLET);
    let got = packets(&mut i, &[&[1, 0xFF, 0x7F, 0, 0, 0], &[0, 0, 0x40, 0xFF, 0xFF, 1]]);
    assert_eq!(got[0], Packet { left: true, at: Some((0xFFFF, 0)), ..Packet::default() });
    assert_eq!(got[1], Packet { at: Some((0x8000, 0xFFFF)), dz: -1, ..Packet::default() }, "past the edge is the edge");
}

/// A touch screen: for each of two fingers a tip switch, an id, X and Y.
const TOUCH_SCREEN: &[u8] = &[
    0x05, 0x0D, 0x09, 4, 0xA1, 1, 0x85, 1, 0x09, 0x22, 0xA1, 2, 0x09, 0x42, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 1, 0x81, 2, 0x95, 7, 0x81, 3, 0x05, 1,
    0x26, 0xFF, 0x0F, 0x75, 16, 0x95, 1, 0x09, 0x30, 0x81, 2, 0x09, 0x31, 0x81, 2, 0xC0, 0x05, 0x0D, 0x09, 0x22, 0xA1, 2, 0x09, 0x42, 0x25, 1,
    0x75, 1, 0x95, 1, 0x81, 2, 0x95, 7, 0x81, 3, 0x05, 1, 0x26, 0xFF, 0x0F, 0x75, 16, 0x95, 1, 0x09, 0x30, 0x81, 2, 0x09, 0x31, 0x81, 2, 0xC0, 0xC0,
];

#[test]
fn a_touch_screen_is_a_pointer() {
    let mut i = input(Kind::Other, TOUCH_SCREEN);
    let got = packets(&mut i, &[&[1, 1, 0xFF, 0x0F, 0, 0, 0, 9, 9, 9, 9], &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]]);
    assert_eq!(got[0], Packet { left: true, at: Some((0xFFFF, 0)), ..Packet::default() }, "the first finger's");
    assert_eq!(got[1], Packet::default(), "let go of where it was");
}

/// A keyboard with a bit for each key (report 1), six more by number
/// (report 2, as some have beside it) and media keys (report 3).
#[test]
fn a_pen_that_says_how_hard_it_is_pressed() {
    let mut i = input(Kind::Mouse, PEN_PARTNER_REPORT);
    assert_eq!(i.longest(), 7);
    let far = |x: u8, y: u8, b: u8, press: i8| [2, 0, x, 0, y, b, press as u8];
    let got = packets(&mut i, &[&far(0, 0, 0, -127), &far(0x13, 0x0E, 0, 0), &far(0x13, 0x0E, 0x40, -127), &[1, 9, 9, 9]]);
    let at = |x: u32, y: u32| Some(((x * 0xFFFF / 5040) as u16, (y * 0xFFFF / 3780) as u16));
    assert_eq!(got, [
        Packet { at: Some((0, 0)), ..Packet::NOTHING },
        Packet { at: at(0x1300, 0x0E00), left: true, ..Packet::NOTHING },
        Packet { at: at(0x1300, 0x0E00), right: true, ..Packet::NOTHING },
    ]);
}

const NKRO: &[u8] = &[
    0x05, 1, 0x09, 6, 0xA1, 1, 0x85, 1, 0x05, 7, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 8, 0x81, 2, 0x19, 4, 0x29, 0x67, 0x95,
    0x64, 0x81, 2, 0x95, 4, 0x81, 1, 0x05, 8, 0x19, 1, 0x29, 3, 0x95, 3, 0x91, 2, 0x95, 5, 0x91, 1, 0x85, 2, 0x05, 7, 0x19, 0, 0x29, 0x65, 0x25,
    0x65, 0x75, 8, 0x95, 6, 0x81, 0, 0xC0, 0x05, 0x0C, 0x09, 1, 0xA1, 1, 0x85, 3, 0x19, 0, 0x2A, 0x3C, 2, 0x26, 0x3C, 2, 0x75, 16, 0x95, 1, 0x81, 0,
    0xC0,
];

#[test]
fn a_bit_for_each_key_and_media_keys() {
    let mut i = input(Kind::Keyboard, NKRO);
    let mut all = [0u8; 15];
    all[0] = 1;
    // Usages 4 to 11: a to h, all eight at once.
    all[2] = 0xFF;
    assert_eq!(bytes(sent(&mut i, &[&all])), [0x12, 0x1E, 0x20, 0x21, 0x22, 0x23, 0x2E, 0x30]);
    // The other report's nothing does not let go of them; nor does media.
    assert_eq!(bytes(sent(&mut i, &[&[2, 0, 0, 0, 0, 0, 0], &[3, 0xE9, 0], &[3, 0xE2, 0], &[3, 0, 0]])), [0xE0, 0x30, 0xE0, 0xB0, 0xE0, 0x20, 0xE0, 0xA0]);
    all[2] = 0xFE;
    assert_eq!(bytes(sent(&mut i, &[&all])), [0x9E]);
}

#[test]
fn lights() {
    let i = input(Kind::Keyboard, &[]);
    assert_eq!(i.lights(CAPS_LOCK), Some((0, [2, 0, 0, 0, 0, 0, 0, 0], 1)));
    assert_eq!(i.lights(NUM_LOCK | SCROLL_LOCK), Some((0, [5, 0, 0, 0, 0, 0, 0, 0], 1)));
    assert_eq!(input(Kind::Keyboard, NKRO).lights(NUM_LOCK), Some((1, [1, 1, 0, 0, 0, 0, 0, 0], 2)));
    assert_eq!(input(Kind::Mouse, &[]).lights(7), None);
}

#[test]
fn keypad_and_locks() {
    for (usage, code) in [(0x53, 0x45), (0x59, 0x4F), (0x62, 0x52), (0x63, 0x53), (0x57, 0x4E), (0x45, 0x58), (0x68, 0), (0xFF, 0)] {
        assert_eq!(scancode(usage), code, "{usage:#x}");
    }
    assert_eq!((scancode(0x54), scancode(0x58), scancode(0x65)), (E0 | 0x35, E0 | 0x1C, E0 | 0x5D));
}

#[test]
fn a_gamepad_goes_to_its_pad() {
    // Two buttons and X.
    const PAD: &[u8] = &[0x05, 1, 0x09, 5, 0xA1, 1, 0x05, 9, 0x19, 1, 0x29, 8, 0x25, 1, 0x75, 1, 0x95, 8, 0x81, 2, 0x05, 1, 0x09, 0x30, 0x25, 0x7F, 0x75, 8, 0x95, 1, 0x81, 2, 0xC0];
    let (mut i, mut p) = (Box::new(Input::new()), Box::new(Pad::EMPTY));
    assert!(!i.start(Kind::Other, PAD, None, NO_ID), "nowhere to put it");
    assert!(i.start(Kind::Other, PAD, Some(&mut p), NO_ID));
    assert!(!i.keys && !i.pointer);
    assert!(i.report(&[1, 0x40], 0, Some(&mut p), &mut |o| panic!("{o:?}")));
    assert_eq!(p.count, 2, "the button; the stick was there already, or the end");
}

#[test]
fn what_jinxed_has_no_use_for() {
    let mut i = Input::new();
    assert!(!i.start(Kind::Other, &[], None, NO_ID));
    // A UPS (page 0x84), a pad with only vendor bytes.
    assert!(!i.start(Kind::Other, &[0x05, 0x84, 0x09, 4, 0xA1, 1, 0x09, 0x24, 0x75, 8, 0x95, 1, 0x81, 2, 0xC0], None, NO_ID));
    // A keyboard whose descriptor is nonsense still types.
    assert!(i.start(Kind::Keyboard, &[1, 2, 3], None, NO_ID) && i.keys);
}

#[test]
fn a_device_with_several_inputs() {
    // A keyboard, its media keys, a mouse's other setting (not taken), an
    // Xbox 360 pad's first interface; an endpoint out before the one in.
    let desc = [
        &[9u8, 2, 0, 0, 4, 1, 0, 0xA0, 50][..],
        &[9, 4, 0, 0, 1, 3, 1, 1, 0], &[9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0], &[7, 5, 0x81, 3, 8, 0, 10],
        &[9, 4, 1, 0, 2, 3, 0, 0, 0], &[9, 0x21, 0x11, 1, 0, 1, 0x22, 0x23, 1], &[7, 5, 2, 3, 64, 0, 1], &[7, 5, 0x82, 3, 64, 0, 1], &[7, 5, 0x83, 3, 64, 0, 1],
        &[9, 4, 1, 1, 1, 3, 1, 2, 0], &[7, 5, 0x84, 3, 8, 0, 10],
        &[9, 4, 2, 0, 1, 0xFF, 0x5D, 1, 0], &[7, 5, 0x85, 3, 32, 0, 4],
    ].concat();
    let all = interfaces(&desc);
    let i = |kind, boot, number, endpoint, desc_len| Some(Interface { kind, boot, number, endpoint, desc_len, version: if desc_len > 0 { 0x111 } else { 0 } });
    assert_eq!(all, [
        i(Kind::Keyboard, true, 0, (1, 8, 10), 63),
        i(Kind::Other, false, 1, (2, 64, 1), 0x123),
        i(Kind::Xbox, false, 2, (5, 32, 4), 0),
        None,
    ]);
    // Cut anywhere, or with lengths that lie: no more than was there.
    for n in 0..desc.len() {
        assert!(interfaces(&desc[..n]).iter().flatten().count() <= 3);
        let mut d = desc.clone();
        d[n] = 0;
        interfaces(&d);
        d[n] = 0xFF;
        interfaces(&d);
    }
}

#[test]
fn any_descriptor_any_report() {
    let mut seed = 99u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let real = [BIG_MOUSE, TABLET, TOUCH_SCREEN, NKRO, BOOT_KEYBOARD, TOUCHPAD, HYBRID];
    let (mut i, mut p) = (Box::new(Input::new()), Box::new(Pad::EMPTY));
    for round in 0..20_000 {
        let mut d = real[next() as usize % real.len()].to_vec();
        for _ in 0..next() % 6 {
            let at = next() as usize % d.len();
            d[at] = next() as u8;
        }
        i.start(Kind::Other, &d, Some(&mut p), NO_ID);
        for _ in 0..4 {
            let r: Vec<u8> = (0..next() % 24).map(|k| if k == 0 { next() as u8 % 4 } else { next() as u8 }).collect();
            let mut n = 0;
            i.report(&r, round, Some(&mut p), &mut |_| n += 1);
            assert!(n <= 1024);
            i.lights(r.len() as u8);
        }
        i.release(round, &mut |_| {});
        assert!(i.down.iter().all(|d| *d == [0; 4]));
    }
    assert!(MAX_FIELDS < 256, "fits in the pad's field numbers");
}

/// The touchpad of Microsoft's sample (Windows hardware documentation,
/// "Touchpad sample report descriptors"), its finger twice in a report:
/// flags and number, X and Y, for each; then the clock, the count and the
/// buttons. It is a mouse (report 5) until told otherwise (report 3).
pub const TOUCHPAD: &[u8] = &[
    0x05, 0x0D, 0x09, 0x05, 0xA1, 0x01, 0x85, 0x01, 0x09, 0x22, 0xA1, 0x02, 0x15, 0x00, 0x25, 0x01, 0x09, 0x47, 0x09, 0x42, 0x95, 0x02, 0x75, 0x01,
    0x81, 0x02, 0x95, 0x01, 0x75, 0x02, 0x25, 0x02, 0x09, 0x51, 0x81, 0x02, 0x75, 0x01, 0x95, 0x04, 0x81, 0x03, 0x05, 0x01, 0x15, 0x00, 0x26, 0xFF,
    0x0F, 0x75, 0x10, 0x55, 0x0E, 0x65, 0x13, 0x09, 0x30, 0x35, 0x00, 0x46, 0x90, 0x01, 0x95, 0x01, 0x81, 0x02, 0x46, 0x13, 0x01, 0x09, 0x31, 0x81,
    0x02, 0xC0, 0x05, 0x0D, 0x09, 0x22, 0xA1, 0x02, 0x15, 0x00, 0x25, 0x01, 0x09, 0x47, 0x09, 0x42, 0x95, 0x02, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
    0x75, 0x02, 0x25, 0x02, 0x09, 0x51, 0x81, 0x02, 0x75, 0x01, 0x95, 0x04, 0x81, 0x03, 0x05, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x0F, 0x75, 0x10, 0x55,
    0x0E, 0x65, 0x13, 0x09, 0x30, 0x35, 0x00, 0x46, 0x90, 0x01, 0x95, 0x01, 0x81, 0x02, 0x46, 0x13, 0x01, 0x09, 0x31, 0x81, 0x02, 0xC0, 0x55, 0x0C,
    0x66, 0x01, 0x10, 0x47, 0xFF, 0xFF, 0x00, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x01, 0x05, 0x0D, 0x09, 0x56, 0x81, 0x02, 0x09,
    0x54, 0x25, 0x7F, 0x95, 0x01, 0x75, 0x08, 0x81, 0x02, 0x05, 0x09, 0x09, 0x01, 0x09, 0x02, 0x09, 0x03, 0x25, 0x01, 0x75, 0x01, 0x95, 0x03, 0x81,
    0x02, 0x95, 0x05, 0x81, 0x03, 0x05, 0x0D, 0x85, 0x02, 0x09, 0x55, 0x09, 0x59, 0x75, 0x04, 0x95, 0x02, 0x25, 0x0F, 0xB1, 0x02, 0x06, 0x00, 0xFF,
    0x85, 0x08, 0x09, 0xC5, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0x00, 0x01, 0xB1, 0x02, 0xC0, 0x05, 0x0D, 0x09, 0x0E, 0xA1, 0x01, 0x85,
    0x03, 0x09, 0x22, 0xA1, 0x02, 0x09, 0x52, 0x15, 0x00, 0x25, 0x0A, 0x75, 0x08, 0x95, 0x01, 0xB1, 0x02, 0xC0, 0x09, 0x22, 0xA1, 0x00, 0x85, 0x06,
    0x09, 0x57, 0x09, 0x58, 0x75, 0x01, 0x95, 0x02, 0x25, 0x01, 0xB1, 0x02, 0x95, 0x06, 0xB1, 0x03, 0xC0, 0xC0, 0x05, 0x01, 0x09, 0x02, 0xA1, 0x01,
    0x85, 0x05, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, 0x95, 0x06, 0x81, 0x03,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x75, 0x10, 0x95, 0x02, 0x25, 0x0A, 0x81, 0x06, 0xC0, 0xC0,
];

/// The same, with one finger in a report and as many reports as fingers.
const HYBRID: &[u8] = &[
    0x05, 0x0D, 0x09, 0x05, 0xA1, 0x01, 0x85, 0x01, 0x09, 0x22, 0xA1, 0x02, 0x15, 0x00, 0x25, 0x01, 0x09, 0x47, 0x09, 0x42, 0x95, 0x02, 0x75, 0x01,
    0x81, 0x02, 0x95, 0x01, 0x75, 0x02, 0x25, 0x02, 0x09, 0x51, 0x81, 0x02, 0x75, 0x01, 0x95, 0x04, 0x81, 0x03, 0x05, 0x01, 0x15, 0x00, 0x26, 0xFF,
    0x0F, 0x75, 0x10, 0x55, 0x0E, 0x65, 0x13, 0x09, 0x30, 0x35, 0x00, 0x46, 0x90, 0x01, 0x95, 0x01, 0x81, 0x02, 0x46, 0x13, 0x01, 0x09, 0x31, 0x81,
    0x02, 0xC0, 0x55, 0x0C, 0x66, 0x01, 0x10, 0x47, 0xFF, 0xFF, 0x00, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x01, 0x05, 0x0D, 0x09,
    0x56, 0x81, 0x02, 0x09, 0x54, 0x25, 0x7F, 0x95, 0x01, 0x75, 0x08, 0x81, 0x02, 0x05, 0x09, 0x09, 0x01, 0x09, 0x02, 0x09, 0x03, 0x25, 0x01, 0x75,
    0x01, 0x95, 0x03, 0x81, 0x02, 0x95, 0x05, 0x81, 0x03, 0x05, 0x0D, 0x85, 0x02, 0x09, 0x55, 0x09, 0x59, 0x75, 0x04, 0x95, 0x02, 0x25, 0x0F, 0xB1,
    0x02, 0x06, 0x00, 0xFF, 0x85, 0x08, 0x09, 0xC5, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0x00, 0x01, 0xB1, 0x02, 0xC0, 0x05, 0x0D, 0x09,
    0x0E, 0xA1, 0x01, 0x85, 0x03, 0x09, 0x22, 0xA1, 0x02, 0x09, 0x52, 0x15, 0x00, 0x25, 0x0A, 0x75, 0x08, 0x95, 0x01, 0xB1, 0x02, 0xC0, 0x09, 0x22,
    0xA1, 0x00, 0x85, 0x06, 0x09, 0x57, 0x09, 0x58, 0x75, 0x01, 0x95, 0x02, 0x25, 0x01, 0xB1, 0x02, 0x95, 0x06, 0xB1, 0x03, 0xC0, 0xC0, 0x05, 0x01,
    0x09, 0x02, 0xA1, 0x01, 0x85, 0x05, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02,
    0x95, 0x06, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x75, 0x10, 0x95, 0x02, 0x25, 0x0A, 0x81, 0x06, 0xC0, 0xC0,
];

/// A report of `TOUCHPAD`: up to two fingers (flags, number, x, y).
fn pad(fingers: &[(u8, u8, u16, u16)], clock: u16, count: u8, buttons: u8, room: usize) -> Vec<u8> {
    let mut r = vec![1];
    for k in 0..room {
        let f = fingers.get(k).copied().unwrap_or_default();
        r.push(f.0 | f.1 << 2);
        r.extend(f.2.to_le_bytes());
        r.extend(f.3.to_le_bytes());
    }
    r.extend(clock.to_le_bytes());
    r.extend([count, buttons]);
    r
}

#[test]
fn a_precision_touchpad() {
    let mut i = input(Kind::Other, TOUCHPAD);
    assert!(i.touchpad && i.pointer && !i.keys);
    assert_eq!(i.modes(0), Some((3, [3, 3, 0, 0, 0, 0, 0, 0], 2)), "fingers, not a mouse");
    assert_eq!(i.modes(1), Some((6, [6, 3, 0, 0, 0, 0, 0, 0], 2)), "its surface and its buttons");
    assert_eq!((i.modes(2), i.longest()), (None, 15));
    // Until it is, it is a mouse.
    assert_eq!(packets(&mut i, &[&[5, 1, 5, 0, 2, 0]]), [Packet { dx: 5, dy: 2, left: true, ..Packet::default() }]);
    packets(&mut i, &[&[5, 0, 0, 0, 0, 0]]);
    // One finger, 10 mm to the right, 5 up: of 4095, 4 inches wide.
    let reports: Vec<Vec<u8>> = (0..=20).map(|k| pad(&[(3, 0, 1000 + 20 * k, 2000 - 15 * k)], 100 * k, 1, 0, 2)).collect();
    let v = packets(&mut i, &reports.iter().map(|r| &r[..]).collect::<Vec<_>>());
    let far = v.iter().fold((0, 0), |s, p| (s.0 + p.dx, s.1 + p.dy));
    assert!(far.0 > 50 && far.1 < -20 && far.0 > -far.1, "{far:?}");
    // Lifted, then the pad pressed with a finger at the bottom right.
    let v = packets(&mut i, &[&pad(&[(2, 0, 0, 0)], 3000, 1, 0, 2), &pad(&[(3, 1, 4000, 4000)], 3100, 1, 1, 2), &pad(&[(2, 1, 0, 0)], 3200, 1, 0, 2)]);
    assert_eq!(v.iter().map(|p| p.buttons()).collect::<Vec<_>>(), [2, 0]);
    // A palm (no confidence) is nothing.
    assert_eq!(packets(&mut i, &[&pad(&[(2, 0, 9, 9)], 4000, 1, 0, 2), &pad(&[(2, 0, 900, 9)], 4100, 1, 0, 2), &pad(&[], 4200, 0, 0, 2)]), []);
}

/// Two fingers scroll the same whether they come in one report or in two.
#[test]
fn fingers_over_several_reports() {
    let mut whole = input(Kind::Other, TOUCHPAD);
    let mut parts = input(Kind::Other, HYBRID);
    let finger = |k: u16, n: u8| (3, n, 1000 + 1000 * n as u16, 3000 - 40 * k);
    let one: Vec<Vec<u8>> = (0..30).map(|k| pad(&[finger(k, 0), finger(k, 1)], 80 * k, 2, 0, 2)).collect();
    let two: Vec<Vec<u8>> = (0..30).flat_map(|k| [pad(&[finger(k, 0)], 80 * k, 2, 0, 1), pad(&[finger(k, 1)], 80 * k, 0, 0, 1)]).collect();
    let a = packets(&mut whole, &one.iter().map(|r| &r[..]).collect::<Vec<_>>());
    let b = packets(&mut parts, &two.iter().map(|r| &r[..]).collect::<Vec<_>>());
    assert!(a == b && a.iter().map(|p| p.dz as i32).sum::<i32>() > 5 && a.iter().all(|p| p.dx == 0 && p.buttons() == 0));
    // A moment cut short is forgotten when the clock goes on.
    packets(&mut parts, &[&pad(&[finger(30, 0)], 9000, 2, 0, 1)]);
    let v = packets(&mut parts, &[&pad(&[], 9100, 0, 0, 1)]);
    assert_eq!(v.iter().map(|p| p.glide).collect::<Vec<_>>(), [Some((0, 0))], "no finger is left");
    // Taken out while two scroll.
    let mut out = vec![];
    packets(&mut whole, &[&one[0]]);
    whole.release(0, &mut |o| out.push(o));
    assert_eq!(out, [Out::Pointer(Packet { glide: Some((0, 0)), ..Packet::default() })]);
}
