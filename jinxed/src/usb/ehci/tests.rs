use super::*;

const PIPE: Pipe = Pipe { addr: 3, endpoint: 0, into: false, speed: hub::HIGH, mps: 64, tt: (0, 0) };
const STOP: u64 = 0x2000;

fn built(t: &Transfer) -> Vec<Td> {
    let mut v = vec![];
    let n = build(t, STOP, |i| 0x1000 + TD_SIZE as u64 * i as u64, |i, d| {
        assert_eq!(i, v.len());
        v.push(d);
    });
    assert_eq!(n, v.len());
    v
}

fn done(d: &mut Td, left: u32) {
    d[2] = d[2] & !(ACTIVE | 0x7FFF << 16) | left << 16;
}

#[test]
fn queues() {
    assert_eq!(queue(&PIPE, false), (0x4040_6003, 1 << 30));
    assert_eq!(queue(&Pipe { endpoint: 2, mps: 512, ..PIPE }, false).0, 0x4200_6203);
    // A mouse on the PC itself: asked each frame it is linked to.
    assert_eq!(queue(&Pipe { endpoint: 1, into: true, ..PIPE }, true), (0x0040_6103, 1 << 30 | 1));
}

#[test]
fn split_transactions() {
    // A low-speed keyboard on port 4 of the high-speed hub with address 9.
    let keys = Pipe { addr: 5, endpoint: 1, into: true, speed: hub::LOW, mps: 8, tt: (9, 4) };
    let (what, how) = queue(&keys, true);
    assert_eq!(what, 5 | 1 << 8 | 1 << 12 | 1 << 14 | 8 << 16);
    assert_eq!(how, 0x01 | 0x1C << 8 | 9 << 16 | 4 << 23 | 1 << 30, "start in one, complete in the three after the next");
    // Its endpoint 0, and a full-speed one's: marked as control ones.
    assert_eq!(queue(&Pipe { endpoint: 0, ..keys }, false), (5 | 1 << 12 | 1 << 14 | 8 << 16 | 1 << 27, 9 << 16 | 4 << 23 | 1 << 30));
    assert_eq!(queue(&Pipe { endpoint: 0, speed: hub::FULL, mps: 64, ..keys }, false).0, 5 | 1 << 14 | 64 << 16 | 1 << 27);
    // A full-speed stick's bulk endpoint there: not.
    assert_eq!(queue(&Pipe { endpoint: 2, speed: hub::FULL, mps: 64, ..keys }, false).0, 5 | 2 << 8 | 1 << 14 | 64 << 16);
    // The TT is the hub's: a high-speed device behind the hub has none.
    assert_eq!(queue(&Pipe { speed: hub::HIGH, ..keys }, true).1, 1 | 1 << 30);
}

#[test]
fn a_control_transfer() {
    let t = Transfer { pipe: PIPE, setup: Some((0x80, 0x5000)), bufs: &[0x6000], len: 255, toggle: false };
    let mut v = built(&t);
    assert_eq!(v[0], [0x1040, 0x1080, 0x0008_0E80, 0x5000, 0, 0, 0, 0]);
    assert_eq!(v[1], [0x1080, 0x1080, 0x80FF_0D80, 0x6000, 0, 0, 0, 0]);
    assert_eq!(v[2], [NONE, STOP as u32, 0x8000_0C80, 0, 0, 0, 0, 0]);
    let look = |v: &[Td]| look(&t, 3, |i| v[i][2]);
    done(&mut v[0], 0);
    done(&mut v[1], 200);
    assert_eq!(look(&v), None, "short, and its status still to come");
    done(&mut v[2], 0);
    assert_eq!(look(&v), Some(End::Done(55, true)));
    v[1][2] |= HALTED;
    assert_eq!(look(&v), Some(End::Stall));
    v[1][2] |= 8;
    assert_eq!(look(&v), Some(End::Stall), "refused at the second try");
    v[1][2] &= !TRIES;
    assert_eq!(look(&v), Some(End::Broken));
}

#[test]
fn a_disk_s_data() {
    let bufs: Vec<u64> = (0..16).map(|i| 0x10_0000 + 0x2000 * i).collect();
    let t = Transfer { pipe: Pipe { endpoint: 1, into: true, mps: 512, ..PIPE }, setup: None, bufs: &bufs, len: 65536, toggle: true };
    let mut v = built(&t);
    assert_eq!(v.len(), 4);
    assert_eq!(v[1], [0x1080, STOP as u32, 0xC000_0D80, 0x10_8000, 0x10_A000, 0x10_C000, 0x10_E000, 0x11_0000]);
    assert_eq!((v[3][3], v[3][7]), (0x11_8000, 0), "no page after the last");
    let look = |v: &[Td], t: &Transfer| look(t, v.len(), |i| v[i][2]);
    done(&mut v[0], 0);
    assert_eq!(look(&v, &t), None);
    done(&mut v[1], 16384 - 1000);
    assert_eq!(look(&v, &t), Some(End::Done(17384, true)), "32 packets, then 2");
    // One packet, short or not, or empty: the other toggle.
    for (len, left) in [(13, 0), (512, 0), (512, 100), (512, 512)] {
        let t = Transfer { len, ..t };
        let mut v = built(&t);
        assert_eq!(v.len(), 1);
        done(&mut v[0], left);
        assert_eq!(look(&v, &t), Some(End::Done(len - left, false)));
    }
}
