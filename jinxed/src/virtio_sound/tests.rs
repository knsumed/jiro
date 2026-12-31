use super::*;

/// What QEMU 8.2 says of a stream, both ways the same but for the direction.
fn said(formats: u64, rates: u64, direction: u8, channels: (u8, u8)) -> [u8; INFO] {
    let mut b = [0u8; INFO];
    b[8..16].copy_from_slice(&formats.to_le_bytes());
    b[16..24].copy_from_slice(&rates.to_le_bytes());
    (b[24], b[25], b[26]) = (direction, channels.0, channels.1);
    b
}

#[test]
fn streams() {
    let s = stream(3, &said(0x60, 0x3FFF, 0, (1, 2))).unwrap();
    assert_eq!((s.id, s.records, s.hz), (3, false, 48_000));
    assert_eq!(s.ready(6), [([0x101, 3, 6 * 1920, 1920, 0, 0x0007_0502], 6), ([0x102, 3, 0, 0, 0, 0], 2)]);
    assert_eq!(s.start().0[..2], [0x104, 3]);
    assert_eq!(s.stop().map(|r| r.0[0]), [0x105, 0x103]);
    let s = stream(0, &said(0x20, 1 << 6, 1, (2, 8))).unwrap();
    assert_eq!((s.records, s.hz), (true, 44_100));
    assert_eq!(s.ready(4)[0].0[5], 0x0006_0502);
}

#[test]
fn streams_of_no_use() {
    for b in [said(0x40, 0x80, 0, (1, 2)), said(0x20, 1, 0, (1, 2)), said(0x20, 0x80, 2, (1, 2)), said(0x20, 0x80, 0, (1, 1)), said(0x20, 0x80, 0, (3, 2)), [0; INFO]] {
        assert_eq!(stream(0, &b), None);
    }
}

#[test]
fn what_was_heard_is_never_more_than_a_message() {
    assert_eq!(heard(8 + BYTES, OK), BYTES as usize);
    assert_eq!(heard(8 + 7, OK), 4);
    assert_eq!(heard(u32::MAX, OK), BYTES as usize);
    assert_eq!(heard(3, OK), 0);
    assert_eq!(heard(8 + BYTES, 0x8003), 0);
}

#[test]
fn a_small_queue_has_fewer_messages() {
    assert_eq!([16, 32, 64].map(|size| slots(size, 16)), [5, 10, 16]);
    assert_eq!(slots(16, 5), 5);
}

#[test]
fn one_that_cannot_play_does_not_race() {
    let mut p = Pace::default();
    assert!((0..5).all(|_| p.more()));
    // 5 come back at once every 4 ms, for a second.
    let mut given = 0;
    for _ in 0..250 {
        p.pass(192);
        for _ in 0..5 {
            p.back(0x8003);
        }
        given += (0..5).filter(|_| p.more()).count();
    }
    assert!((90..=100).contains(&given), "{given}");
    p.back(OK);
    assert!((0..5).all(|_| p.more()));
}
