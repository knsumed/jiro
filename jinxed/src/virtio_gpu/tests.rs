use super::*;

fn answer(kind: u32, fields: &[u32]) -> Vec<u8> {
    let mut v = kind.to_le_bytes().to_vec();
    v.resize(HEADER, 0);
    v.extend(fields.iter().flat_map(|w| w.to_le_bytes()));
    v
}

#[test]
fn commands() {
    let r = Request::new(SUBMIT_3D, 7, &[100, 0]).fenced(0x1_0000_0002);
    assert_eq!(r.words(), [0x207, 1, 2, 1, 7, 0, 100, 0]);
    let r = to_host_2d(3, Rect::new(10, 2, 30, 40), 1280);
    assert_eq!(r.words()[6..], [10, 2, 30, 40, (2 * 1280 + 10) * 4, 0, 3, 0]);
    // Never a coordinate the device would take for a huge one.
    assert_eq!(flush(3, Rect::new(-5, -5, 0, 0)).words()[6..], [0, 0, 0, 0, 3, 0]);
    assert_eq!(cursor(MOVE_CURSOR, 2, (-1, 9)).words()[6..], [0, 0, 9, 0, 2, 0, 0, 0]);
    assert_eq!(Request::new(CTX_CREATE, 1, &[0; 18]).words().len() * 4, REQUEST);
}

#[test]
fn answers() {
    assert_eq!(done(0x1100), Ok(()));
    assert_eq!(done(0x1201), Err(Refused::NoMemory));
    assert_eq!((done(0), done(0x1200), done(0x1105)), (Err(Refused::Failed), Err(Refused::Failed), Err(Refused::Failed)));
    assert_eq!(screen_size(&answer(0x1101, &[0, 0, 1024, 768, 1, 0])), Some((1024, 768)));
    assert_eq!(screen_size(&answer(0x1101, &[0, 0, 1024, 768, 0, 0])), None, "off");
    assert_eq!(screen_size(&answer(0x1100, &[0, 0, 1024, 768, 1, 0])), None);
    assert_eq!(screen_size(&answer(0x1101, &[0, 0])), None, "cut");
    assert_eq!(screen_size(&[]), None);
    assert_eq!(capset(&answer(0x1102, &[2, 2, 1384])), Some(Capset { id: 2, version: 2, len: 1384 }));
    assert_eq!(capset(&answer(0x1102, &[0, 2, 1384])), None);
}

/// A block as QEMU makes it: 1280x800 at 75 Hz, "QEMU Monitor".
fn block() -> [u8; 128] {
    let mut b = [0u8; 128];
    b[1..7].fill(0xFF);
    // 1280 + 448 by 800 + 40, 108.86 MHz.
    b[54..62].copy_from_slice(&[0x86, 0x2A, 0x00, 0xC0, 0x51, 0x20, 0x28, 0x30]);
    b[75] = 0xFC;
    b[77..90].copy_from_slice(b"QEMU Monitor\n");
    sum(&mut b);
    b
}

fn sum(b: &mut [u8; 128]) {
    b[127] = 0;
    b[127] = b.iter().fold(0u8, |s, v| s.wrapping_sub(*v));
}

#[test]
fn a_monitor() {
    let m = edid(&block()).unwrap();
    assert_eq!((m.best, m.hz, m.name()), ((1280, 800), 75, "QEMU Monitor"));
    let mut a = answer(0x1104, &[128, 0]);
    a.extend(block());
    assert_eq!(monitor(&a), Some(m));
    // It says it is longer than what came, or shorter than one is.
    for n in [1025u32, u32::MAX, 127, 0] {
        a[HEADER..HEADER + 4].copy_from_slice(&n.to_le_bytes());
        assert_eq!(monitor(&a), None);
    }
}

#[test]
fn bad_monitors() {
    let mut b = block();
    b[60] ^= 1;
    assert_eq!(edid(&b), None, "its sum is wrong");
    assert_eq!(edid(&b[..100]), None);
    assert_eq!(edid(&[0; 128]), None);
    // Sizes of nothing, and a name that is not text.
    let mut b = block();
    b[56..62].fill(0);
    b[77] = 0x1B;
    sum(&mut b);
    let m = edid(&b).unwrap();
    assert_eq!((m.best, m.hz, m.name()), ((0, 0), 0, ""));
    let mut b = block();
    b[54..126].fill(0xFF);
    sum(&mut b);
    assert_eq!(edid(&b).unwrap().best, (4095, 4095));
}

#[test]
fn sizes() {
    let m = Modes::new([(1366, 768), (1280, 800)], |w, h| w * h * 4 <= 16 << 20);
    assert_eq!(m.as_slice()[0], (800, 600));
    assert!(m.as_slice().windows(2).all(|p| p[0] < p[1]));
    assert!(m.as_slice().contains(&(1366, 768)) && m.as_slice().contains(&(2560, 1440)) && !m.as_slice().contains(&(3840, 2160)));
    assert_eq!(Modes::new([(1000, 700), (1001, 701)], |_, _| true).as_slice().len(), MAX_MODES);
    // What cannot be drawn is not offered.
    assert_eq!(Modes::new([(640, 480), (70000, 800)], |_, _| true).as_slice().len(), SIZES.len());
    assert_eq!(Modes::new([(0, 0); 2], |_, _| false), Modes::NONE);
    assert_eq!(nearest((100, 5000)), (800, 2400));
    assert!(SIZES.iter().all(|s| s.0 % 8 == 0 && possible(s.0, s.1)));
}

#[test]
fn the_ring() {
    let mut r = Ring { size: 100, head: 0 };
    assert_eq!(r.take(60, 0), Some(0));
    assert_eq!(r.take(60, 0), None);
    assert_eq!(r.take(40, 0), Some(60));
    assert_eq!(r.take(1, 0), None, "full");
    // The first is done; what is left at the end is too short for the next.
    assert_eq!(r.take(50, 60), Some(100));
    assert_eq!(r.take(60, 100), None);
    assert_eq!(r.take(60, r.head), Some(200), "nothing is in use");
    assert_eq!(r.take(40, 200), Some(260));
    assert_eq!(r.take(1, 200), None);
    assert_eq!(r.take(101, r.head), None);
}
