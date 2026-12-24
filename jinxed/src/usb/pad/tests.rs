use super::*;

/// A gamepad: 12 buttons, a hat, X Y Z Rz of 8 bits.
pub const PAD: &[u8] = &[
    0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x05, 0x09, 0x19, 1, 0x29, 12, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 12, 0x81, 2, 0x05, 0x01, 0x09, 0x39,
    0x15, 0, 0x25, 7, 0x75, 4, 0x95, 1, 0x81, 0x42, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x15, 0, 0x26, 0xFF, 0, 0x75, 8, 0x95, 4,
    0x81, 2, 0xC0,
];
const ID: Id = Id { vendor: 0x1234, product: 0x5678, version: 0x111 };

fn new() -> Box<Pad> {
    Box::new(Pad::EMPTY)
}

/// The events since `seen`, without their time.
fn since(p: &Pad, seen: &mut u32) -> Vec<(u16, u16, i32)> {
    let mut v = vec![];
    while let Some((e, s)) = p.next(*seen) {
        *seen = s;
        v.push((e.kind, e.code, e.value));
    }
    v
}

fn ask(p: &Pad, nr: u8, n: usize) -> Vec<u8> {
    let mut b = vec![0xAA; n];
    let n = p.answer(nr, &mut b).unwrap();
    b.truncate(n);
    b
}

#[test]
fn a_hid_gamepad() {
    let (mut p, mut l, mut seen) = (new(), Layout::new(), 0);
    assert!(l.read(PAD) && p.hid(ID, &l));
    assert!(!p.report(&l, 0, &[0, 0xF0, 128, 128, 128, 128], 5), "at rest");
    // Buttons 1 and 12, the hat to the right, the stick up.
    assert!(p.report(&l, 0, &[1, 0x28, 128, 0, 128, 128], 6));
    assert_eq!(since(&p, &mut seen), [(1, 0x130, 1), (1, 0x13B, 1), (3, 0x10, 1), (3, 1, 0), (0, 0, 0)]);
    assert!(p.report(&l, 0, &[0, 0x40, 128, 0, 128, 255], 7));
    assert_eq!(since(&p, &mut seen), [(1, 0x130, 0), (1, 0x13B, 0), (3, 0x10, 0), (3, 0x11, 1), (3, 5, 255), (0, 0, 0)]);
    assert!(!p.report(&l, 0, &[0], 8), "a short report changes only what it has");
    assert!(!p.report(&l, 3, &[0xFF; 6], 8), "another id's");
    assert_eq!(ask(&p, 0x06, 100), b"Gamepad\0");
    p.rename("a pad\n\u{e9}".as_bytes());
    assert_eq!((ask(&p, 0x06, 100), ask(&p, 0x06, 3)), (b"a pad???\0".to_vec(), b"a p".to_vec()));
    assert_eq!(ask(&p, 0x02, 8), [3, 0, 0x34, 0x12, 0x78, 0x56, 0x11, 1]);
    assert_eq!(ask(&p, 0x20, 4), [0b1011, 0, 0, 0]);
    let keys = ask(&p, 0x21, 96);
    assert_eq!((keys[0x26], keys[0x27], keys[0x28]), (0xFF, 0x0F, 0));
    assert_eq!(ask(&p, 0x23, 8), [0b10_0111, 0, 3, 0, 0, 0, 0, 0]);
    let abs = ask(&p, 0x45, 24);
    assert_eq!(abs.chunks(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>(), [255, 0, 255, 0, 15, 0]);
    assert_eq!(p.answer(0x08, &mut [0; 9]), None, "no serial number");
}

#[test]
fn an_xbox_360_pad() {
    let (mut p, mut seen) = (new(), 0);
    p.xbox_360(ID);
    let mut r = [0u8; 20];
    r[1] = 0x14;
    assert!(p.xbox_report(&r, 1), "a stick at rest is one less than 0 up");
    since(&p, &mut seen);
    (r[2], r[3], r[5]) = (1 | 8, 0x11, 200);
    r[8..10].copy_from_slice(&32767i16.to_le_bytes());
    assert!(p.xbox_report(&r, 2));
    assert_eq!(since(&p, &mut seen), [(1, 0x136, 1), (1, 0x130, 1), (3, 0x10, 1), (3, 0x11, -1), (3, 5, 200), (3, 1, -32768), (0, 0, 0)]);
    assert!(!p.xbox_report(&[1, 3, 0], 3) && !p.xbox_report(&r[..13], 3));
}

#[test]
fn one_that_reads_too_late_is_told() {
    let (mut p, mut l) = (new(), Layout::new());
    l.read(PAD);
    p.hid(ID, &l);
    for i in 0..KEPT as u32 {
        p.report(&l, 0, &[i as u8 & 1 ^ 1, 0xF0, 128, 128, 128, 128], 0);
    }
    assert_eq!(p.count as usize, 2 * KEPT);
    assert_eq!(since(&p, &mut 0), [(0, 3, 0)]);
    assert_eq!(since(&p, &mut (KEPT as u32)).len(), KEPT);
}

#[test]
fn buttons_and_axes_past_the_usual() {
    // A joystick: 20 buttons, two sliders, a pedal, a four-way hat.
    let mut l = Layout::new();
    l.read(&[
        0x05, 1, 0x09, 4, 0xA1, 1, 0x05, 9, 0x19, 1, 0x29, 20, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 20, 0x81, 2, 0x05, 1, 0x09, 0x39, 0x15, 1, 0x25, 4,
        0x75, 4, 0x95, 1, 0x81, 0x42, 0x09, 0x36, 0x09, 0x36, 0x15, 0x80, 0x25, 0x7F, 0x75, 8, 0x95, 2, 0x81, 2, 0x05, 2, 0x09, 0xC5, 0x95, 1, 0x81, 2,
    ]);
    let (mut p, mut seen) = (new(), 0);
    assert!(p.hid(ID, &l));
    p.report(&l, 0, &[0, 0, 0x08 | 0x20, 5, 6, 0xF9], 0);
    // Button 20 is TRIGGER_HAPPY4; 2 of 4 is right.
    assert_eq!(since(&p, &mut seen), [(1, 0x2C3, 1), (3, 0x10, 1), (3, 6, 5), (3, 7, 6), (3, 10, -7), (0, 0, 0)]);
    assert_eq!(button(0x1_0004, 1), Some(0x120));
    assert_eq!(button(0x1_0004, 81), None);
    assert_eq!(button(0x1_0004, 0), None);
}

#[test]
fn events_for_both_kinds_of_programs() {
    let e = Event { at: 0, kind: 3, code: 0x10, value: -1 };
    let (b, n) = event(&e, 2_000_345_678, false);
    assert_eq!((n, &b[..]), (24, &[2, 0, 0, 0, 0, 0, 0, 0, 89, 1, 0, 0, 0, 0, 0, 0, 3, 0, 0x10, 0, 255, 255, 255, 255][..]));
    let (b, n) = event(&e, 2_000_345_678, true);
    assert_eq!(b[..n], [2, 0, 0, 0, 89, 1, 0, 0, 3, 0, 0x10, 0, 255, 255, 255, 255]);
}
