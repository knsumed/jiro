use super::*;
use std::cell::RefCell;

const KEYS: Pipe = Pipe { addr: 5, endpoint: 1, into: true, speed: hub::LOW, mps: 8, tt: (0, 0) };
const DISK: Pipe = Pipe { addr: 6, endpoint: 2, into: false, speed: hub::FULL, mps: 64, tt: (0, 0) };

fn built(t: &Transfer) -> Vec<Td> {
    let mut v = vec![];
    let n = build(t, |i| 0x1000 + 16 * i as u64, |i, d| {
        assert_eq!(i, v.len());
        v.push(d);
    });
    assert_eq!(n, v.len());
    v
}

/// The controller did descriptor `i`: it moved `n` bytes.
fn done(v: &mut [Td], i: usize, n: u32) {
    v[i][1] = v[i][1] & !(0xFF << 16 | 0x7FF) | n.wrapping_sub(1) & 0x7FF;
}

#[test]
fn a_control_transfer() {
    let t = Transfer { pipe: Pipe { endpoint: 0, ..KEYS }, setup: Some((0x80, 0x5000)), bufs: &[0x6000], len: 18, toggle: false };
    let mut v = built(&t);
    assert_eq!(v.len(), 5);
    assert_eq!(v[0], [0x1010 | 4, 0x1C80_0000, 0x2D | 5 << 8 | 7 << 21, 0x5000], "setup, 8 bytes, low speed, three tries");
    assert_eq!(v[1], [0x1020 | 4, 0x3C80_0000, 0x69 | 5 << 8 | 1 << 19 | 7 << 21, 0x6000]);
    assert_eq!((v[3][2] >> 21, v[3][2] >> 19 & 1, v[3][3]), (1, 1, 0x6010), "the last two bytes");
    assert_eq!((v[4][0], v[4][2]), (NONE, 0xE1 | 5 << 8 | 1 << 19 | 0x7FF << 21), "nothing, out");
    assert_eq!(look(true, 5, 0, |i| v[i]), Look::Wait(0));
    done(&mut v, 0, 8);
    done(&mut v, 1, 8);
    assert_eq!(look(true, 5, 0, |i| v[i]), Look::Wait(2));
    // Short: 10 bytes in all, on to the status.
    done(&mut v, 2, 2);
    assert_eq!(look(true, 5, 2, |i| v[i]), Look::Status(4));
    assert_eq!(look(true, 5, 4, |i| v[i]), Look::Wait(4));
    done(&mut v, 4, 0);
    assert_eq!(look(true, 5, 4, |i| v[i]), Look::End(End::Done(10, true)));
    // None at all: setup, status in.
    let v = built(&Transfer { setup: Some((0, 0x5000)), bufs: &[], len: 0, ..t });
    assert_eq!((v.len(), v[1][2] & 0xFF), (2, IN));
}

#[test]
fn a_disk_s_data() {
    let bufs: Vec<u64> = (0..16).map(|i| 0x10_0000 + 0x2000 * i).collect();
    let t = Transfer { pipe: DISK, setup: None, bufs: &bufs, len: 65536, toggle: true };
    let mut v = built(&t);
    assert_eq!((v.len(), most(&DISK), most(&KEYS), most(&Pipe { mps: 1023, ..DISK })), (1024, 65536, 8192, 65472));
    assert_eq!((v[63][3], v[64][3], v[64][2] >> 19 & 1), (0x10_0FC0, 0x10_2000, 1));
    let count = RefCell::new(0);
    for i in 0..1024 {
        done(&mut v, i, 64);
    }
    let end = look(false, 1024, 1000, |i| {
        *count.borrow_mut() += 1;
        v[i]
    });
    assert_eq!(end, Look::End(End::Done(65536, true)));
    // 100 bytes: two packets, so the toggle is as before; 64: the other.
    for (len, toggle) in [(100, true), (64, false)] {
        let mut v = built(&Transfer { len, ..t });
        let n = v.len();
        for i in 0..n {
            done(&mut v, i, (len - 64 * i as u32).min(64));
        }
        assert_eq!(look(false, n, 0, |i| v[i]), Look::End(End::Done(len, toggle)));
    }
}

#[test]
fn refused_and_broken() {
    let t = Transfer { pipe: KEYS, setup: None, bufs: &[0x6000], len: 24, toggle: false };
    let mut v = built(&t);
    done(&mut v, 0, 8);
    v[1][1] = v[1][1] & !ACTIVE | STALLED;
    assert_eq!(look(false, 3, 0, |i| v[i]), Look::End(End::Stall));
    v[1][1] |= 1 << 18;
    assert_eq!(look(false, 3, 0, |i| v[i]), Look::End(End::Broken));
    // A report shorter than asked: what came, and the next toggle.
    done(&mut v, 1, 3);
    assert_eq!(look(false, 3, 0, |i| v[i]), Look::End(End::Done(11, false)));
}

#[test]
fn sizes_that_lie() {
    let bufs = [0x1000, 0x9000];
    let t = |mps, len| Transfer { pipe: Pipe { mps, ..DISK }, setup: None, bufs: &bufs, len, toggle: false };
    assert_eq!(build(&t(1000, 8192), |_| 0, |_, _| panic!()), 0, "packets over the end of a page");
    assert_eq!(build(&t(1, 8192), |_| 0, |_, _| panic!()), 0, "too many");
    assert_eq!(build(&t(64, 0), |_| 0, |_, _| panic!()), 0);
    for d in built(&t(64, u32::MAX)) {
        let at = d[3] as u64;
        assert!(bufs.iter().any(|b| (*b..b + 4096 - 63).contains(&at)));
    }
}
