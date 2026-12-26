use super::*;

/// 100 by 60 mm.
const SIZE: (i32, i32) = (10000, 6000);

/// A pad, and the time: a frame every 8 ms.
struct Hand {
    t: Touch,
    now: u64,
    screen: bool,
    taste: Taste,
}

impl Hand {
    fn new() -> Hand {
        Hand { t: Touch::new(), now: 1000, screen: false, taste: TASTE }
    }

    fn put(&mut self, fingers: &[(u32, i32, i32)], buttons: u8) -> Vec<Packet> {
        let c: Vec<Contact> = fingers.iter().map(|&(id, x, y)| Contact { id, x, y, palm: id >= 100 }).collect();
        let mut v = vec![];
        self.now += 8;
        if self.screen {
            self.t.screen(&c, SIZE, self.now, &mut |p| v.push(p));
        } else {
            self.t.pad((&c, SIZE), buttons, self.now, 80, self.taste, &mut |p| v.push(p));
        }
        v
    }

    /// `n` frames, all fingers moving by `d` in each.
    fn drag(&mut self, fingers: &[(u32, i32, i32)], d: (i32, i32), n: i32, buttons: u8) -> Vec<Packet> {
        (0..=n).flat_map(|i| self.put(&fingers.iter().map(|f| (f.0, f.1 + d.0 * i, f.2 + d.1 * i)).collect::<Vec<_>>(), buttons)).collect()
    }

    fn wait(&mut self, ms: u64) -> Vec<Packet> {
        let mut v = vec![];
        for _ in 0..ms / 10 {
            self.now += 10;
            self.t.tick(self.now, &mut |p| v.push(p));
        }
        v
    }
}

fn buttons(v: &[Packet]) -> Vec<u8> {
    v.iter().map(Packet::buttons).collect()
}

fn way(v: &[Packet]) -> (i32, i32) {
    v.iter().fold((0, 0), |s, p| (s.0 + p.dx as i32, s.1 + p.dy as i32))
}

#[test]
fn one_finger_moves_the_pointer_faster_than_it_moves() {
    let mut h = Hand::new();
    // 20 mm at 12 mm a second, then 20 mm at 250.
    let slow = way(&h.drag(&[(1, 2000, 2000)], (10, 0), 200, 0));
    h.put(&[], 0);
    let fast = way(&h.drag(&[(2, 2000, 2000)], (200, 0), 10, 0));
    assert!((90..=100).contains(&slow.0) && slow.1 == 0, "{slow:?}: 5 pixels a mm, less the first roll");
    assert!((350..=400).contains(&fast.0), "{fast:?}");
    assert_eq!(h.put(&[], 0), [], "lifted after it moved: no tap");
    assert_eq!(way(&h.put(&[(3, 9000, 100)], 0)), (0, 0), "another place is no move");
}

#[test]
fn taps_click() {
    let mut h = Hand::new();
    h.put(&[(1, 5000, 3000)], 0);
    assert_eq!(buttons(&h.put(&[], 0)), [LEFT]);
    assert_eq!(buttons(&h.wait(300)), [0]);
    for (n, b) in [(2, RIGHT), (3, MIDDLE)] {
        h.put(&[(1, 3000, 3000)], 0);
        h.put(&[(1, 3000, 3000), (2, 5000, 3000), (3, 7000, 3000)][..n], 0);
        h.put(&[(2, 5000, 3000)], 0);
        assert_eq!(buttons(&h.put(&[], 0)), [b, 0], "{n} fingers");
    }
    // Too long.
    h.put(&[(1, 5000, 3000)], 0);
    h.now += 300;
    assert_eq!(h.put(&[], 0), []);
}

#[test]
fn a_tap_and_a_finger_drag() {
    let mut h = Hand::new();
    h.put(&[(1, 5000, 3000)], 0);
    let mut v = h.put(&[], 0);
    v.extend(h.wait(100));
    v.extend(h.drag(&[(2, 5000, 3000)], (100, 0), 30, 0));
    v.extend(h.wait(300));
    assert!(v.len() > 10 && buttons(&v).iter().all(|&b| b == LEFT) && way(&v).0 > 100);
    assert_eq!(buttons(&h.put(&[], 0)), [0], "let go of at once");
    // Twice is a double click.
    h.put(&[(1, 5000, 3000)], 0);
    let mut v = h.put(&[], 0);
    h.put(&[(1, 5000, 3000)], 0);
    v.extend(h.put(&[], 0));
    v.extend(h.wait(300));
    assert_eq!(buttons(&v), [LEFT, 0, LEFT, 0]);
}

#[test]
fn three_fingers_up_once() {
    let mut h = Hand::new();
    let fingers = [(1, 3000, 6000), (2, 5000, 6000), (3, 7000, 6000)];
    let v = h.drag(&fingers, (5, -50), 60, 0);
    assert_eq!((v.iter().filter(|p| p.up).count(), way(&v), v.iter().any(|p| p.dz != 0)), (1, (0, 0), false));
    assert_eq!(h.put(&[], 0), [], "no tap");
    let v = h.drag(&fingers, (50, 5), 60, 0);
    assert!(!v.iter().any(|p| p.up), "sideways");
}

#[test]
fn two_fingers_scroll_one_way() {
    let mut h = Hand::new();
    let v = h.drag(&[(1, 3000, 5000), (2, 5000, 5000)], (5, -50), 40, 0);
    assert_eq!(way(&v), (0, 0));
    assert_eq!(v.iter().map(|p| p.dz as i32).sum::<i32>(), 8, "20 mm up, further down the page");
    let far = v.iter().filter_map(|p| p.glide).fold((0, 0), |s, g| (s.0 + g.0 as i32, s.1 + g.1 as i32));
    assert!(far.0 == 0 && (150..=160).contains(&far.1), "{far:?}");
    assert_eq!(h.put(&[(1, 3000, 3000)], 0).iter().map(|p| p.glide).collect::<Vec<_>>(), [Some((0, 0))], "the end of it");
    assert_eq!(h.put(&[], 0), [], "no tap");
    let v = h.drag(&[(1, 3000, 5000), (2, 5000, 5000)], (50, 10), 40, 0);
    assert_eq!((v.iter().map(|p| p.dh as i32).sum::<i32>(), v.iter().any(|p| p.dz != 0)), (-8, false));
}

#[test]
fn the_pad_pressed() {
    let mut h = Hand::new();
    for (fingers, b) in [
        (&[(1, 3000, 3000)][..], LEFT),
        (&[(1, 8000, 3000)], LEFT),
        (&[(1, 8000, 5800)], RIGHT),
        (&[(1, 2000, 5800)], LEFT),
        (&[(1, 3000, 3000), (2, 5000, 3000)], RIGHT),
        (&[(1, 3000, 3000), (2, 2000, 5900)], LEFT),
        (&[(1, 3000, 3000), (2, 5000, 3000), (3, 7000, 3000)], MIDDLE),
        (&[], LEFT),
    ] {
        h.put(fingers, 0);
        assert_eq!(buttons(&h.put(fingers, 1)), [b], "{fingers:?}");
        assert_eq!(buttons(&h.put(fingers, 0)), [0]);
        h.wait(300);
        assert_eq!(h.put(&[], 0), [], "no tap besides");
    }
    // Pressed with a thumb, moved with another finger.
    h.put(&[(1, 2000, 5900)], 1);
    let v: Vec<Packet> = (0..20).flat_map(|i| h.put(&[(1, 2000, 5900), (2, 4000 + 50 * i, 3000)], 1)).collect();
    assert!(way(&v).0 > 50 && buttons(&v).iter().all(|&b| b == LEFT));
    h.put(&[], 0);
    // The ones beside it.
    assert_eq!(buttons(&h.put(&[], 2)), [LEFT]);
    assert_eq!(buttons(&h.put(&[], 4)), [RIGHT]);
}

#[test]
fn a_palm_does_nothing() {
    let mut h = Hand::new();
    assert_eq!(h.drag(&[(100, 1000, 3000)], (100, 0), 10, 0), []);
    let v = h.drag(&[(100, 1000, 3000), (1, 5000, 3000)], (100, 0), 10, 0);
    assert!(way(&v).0 > 10 && v.iter().all(|p| p.glide.is_none()), "one finger beside it is one finger");
    assert_eq!(h.put(&[], 0), []);
    // Once a palm, always.
    let c = |palm, x| Contact { id: 7, x, y: 0, palm };
    let mut v = vec![];
    for (i, palm) in [false, true, false, false, false].into_iter().enumerate() {
        h.t.pad((&[c(palm, 1000 * i as i32)], SIZE), 0, h.now + i as u64, 80, TASTE, &mut |p| v.push(p));
    }
    h.t.pad((&[], SIZE), 0, h.now + 9, 80, TASTE, &mut |p| v.push(p));
    assert_eq!(v, []);
}

#[test]
fn as_its_owner_likes_it() {
    let mut h = Hand { taste: Taste { speed: 2, tap: false, natural: false }, ..Hand::new() };
    h.put(&[(1, 5000, 3000)], 0);
    assert_eq!(h.put(&[], 0), [], "no tapping");
    let fast = way(&h.drag(&[(1, 2000, 2000)], (10, 0), 200, 0));
    h.put(&[], 0);
    let v = h.drag(&[(1, 3000, 5000), (2, 5000, 5000)], (0, -50), 40, 0);
    assert_eq!(v.iter().map(|p| p.dz as i32).sum::<i32>(), -8, "the other way");
    h.put(&[], 0);
    h.taste.speed = 0;
    let slow = way(&h.drag(&[(1, 2000, 2000)], (10, 0), 200, 0));
    assert!(fast.0 > 2 * slow.0 && slow.0 > 40, "{fast:?} {slow:?}");
}

#[test]
fn a_screen() {
    let mut h = Hand { screen: true, ..Hand::new() };
    assert_eq!(h.put(&[(1, 5000, 3000)], 0), [], "two may come");
    let at = Some((0x7FFF, 0x7FFF));
    assert_eq!(h.put(&[], 0), [Packet { at, left: true, ..Packet::default() }, Packet::default()], "a tap");
    h.put(&[(1, 5000, 3000)], 0);
    assert_eq!(h.wait(200), [Packet { at, left: true, ..Packet::default() }], "held");
    assert_eq!(h.put(&[(1, 10000, 6000)], 0), [Packet { at: Some((0xFFFF, 0xFFFF)), left: true, ..Packet::default() }]);
    assert_eq!(h.put(&[], 0), [Packet::default()]);
    h.put(&[(1, 5000, 3000)], 0);
    let v = h.drag(&[(1, 5000, 3000), (2, 7000, 3000)], (0, 50), 40, 0);
    assert_eq!(v[0], Packet { at, ..Packet::default() }, "what is there scrolls");
    assert_eq!((v.iter().map(|p| p.dz as i32).sum::<i32>(), buttons(&v).iter().any(|&b| b != 0)), (-8, false));
    assert_eq!(h.put(&[], 0), [Packet { glide: Some((0, 0)), ..Packet::default() }]);
}

#[test]
fn taste_is_kept_as_text() {
    for speed in 0..3 {
        for (tap, natural) in [(false, false), (true, false), (false, true), (true, true)] {
            let t = Taste { speed, tap, natural };
            assert_eq!(Taste::parse(&t.write()), t);
        }
    }
    assert_eq!(Taste::parse(b"speed 9\ntap\n\xff\nnatural 0"), Taste { natural: false, ..TASTE });
    assert_eq!(Taste::parse(b""), TASTE);
    assert_eq!(Taste::now(), TASTE);
}

/// Any fingers anywhere, at any time: at the end nothing is held down.
#[test]
fn any_fingers() {
    let mut seed = 5u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for screen in [false, true] {
        let (mut t, mut now, mut last) = (Touch::new(), 0, Packet::default());
        for _ in 0..100_000 {
            now += next() as u64 % 40;
            let c: Vec<Contact> = (0..next() % 7).map(|_| Contact { id: next() % 6, x: next() as i32 & 0xFFFF, y: next() as i32 & 0xFFFF, palm: next() % 9 == 0 }).collect();
            let size = (next() as i32 & 0xFFFF, next() as i32 & 0xFFFF);
            let out = &mut |p: Packet| last = p;
            if screen {
                t.screen(&c, size, now, out);
            } else {
                t.pad((&c, size), next() as u8 & 7, now, next(), TASTE, out);
            }
            t.tick(now, out);
        }
        t.release(&mut |p| last = p);
        assert_eq!(last.buttons(), 0);
    }
}
