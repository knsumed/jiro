use super::*;

const PIPE: Pipe = Pipe { addr: 3, endpoint: 0, into: false, speed: hub::FULL, mps: 64, tt: (0, 0) };

fn built(t: &Transfer) -> Vec<Td> {
    let mut v = vec![];
    let n = build(t, |i| 0x1000 + 16 * i as u64, |i, d| {
        assert_eq!(i, v.len());
        v.push(d);
    });
    assert_eq!(n, v.len());
    v
}

/// The controller did it: with `code`, `left` bytes not moved.
fn done(d: &mut Td, code: u32, left: u32) {
    d[0] = d[0] & !NOT_DONE | code << 28;
    d[1] = if left == 0 { 0 } else { d[3] + 1 - left };
}

#[test]
fn endpoints() {
    assert_eq!(ed(&PIPE), 3 | 64 << 16);
    assert_eq!(ed(&Pipe { endpoint: 1, into: true, speed: hub::LOW, mps: 8, ..PIPE }), 3 | 1 << 7 | 2 << 11 | 1 << 13 | 8 << 16);
}

#[test]
fn a_control_transfer() {
    let t = Transfer { pipe: PIPE, setup: Some((0x80, 0x5000)), bufs: &[0x6010], len: 255, toggle: false };
    let mut v = built(&t);
    assert_eq!(v[0], [0xF2E0_0000, 0x5000, 0x1010, 0x5007]);
    assert_eq!(v[1], [0xF3F4_0000, 0x6010, 0x1020, 0x610E]);
    assert_eq!(v[2], [0xF3E8_0000, 0, 0x1030, 0], "status out");
    assert_eq!(look(&t, 3, || 0x1000, |i| v[i]), None);
    done(&mut v[0], 0, 0);
    done(&mut v[1], 0, 255 - 34);
    assert_eq!(look(&t, 3, || 0x1020, |i| v[i]), None);
    done(&mut v[2], 0, 0);
    assert_eq!(look(&t, 3, || 0x1030, |i| v[i]), Some(End::Done(34, false)));
    done(&mut v[1], 4, 255);
    assert_eq!(look(&t, 3, || 0x1020 | HALTED, |i| v[i]), Some(End::Stall));
    done(&mut v[0], 5, 8);
    assert_eq!(look(&t, 3, || 0x1010 | HALTED, |i| v[i]), Some(End::Broken));
    let v = built(&Transfer { setup: Some((0, 0x5000)), bufs: &[], len: 0, ..t });
    assert_eq!((v.len(), v[1][0] >> 19 & 3), (2, 2), "status in");
}

#[test]
fn a_disk_s_data() {
    let bufs: Vec<u64> = (0..16).map(|i| 0x10_0000 + 0x2000 * i).collect();
    let t = Transfer { pipe: Pipe { endpoint: 2, into: true, ..PIPE }, setup: None, bufs: &bufs, len: 65536, toggle: true };
    let mut v = built(&t);
    assert_eq!((v.len(), v[3][1], v[3][3]), (16, 0x10_6000, 0x10_6FFF));
    assert!(v[..15].iter().all(|d| d[0] & ROUND == 0) && v[15][0] & ROUND != 0);
    for d in &mut v {
        done(d, 0, 0);
    }
    assert_eq!(look(&t, 16, || 0x1100 | CARRY, |i| v[i]), Some(End::Done(65536, true)));
    // The device had less: the queue stopped at the third page.
    v = built(&t);
    done(&mut v[0], 0, 0);
    done(&mut v[1], 0, 0);
    done(&mut v[2], 9, 4096 - 512);
    assert_eq!(look(&t, 16, || 0x1030 | HALTED, |i| v[i]), Some(End::Done(8192 + 512, false)));
    // A buffer that does not start its page (the status of a command).
    let v = built(&Transfer { bufs: &[0x7100], len: 13, ..t });
    assert_eq!((v.len(), v[0][1], v[0][3]), (1, 0x7100, 0x710C));
}
