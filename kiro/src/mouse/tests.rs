use super::*;

fn feed(d: &mut Decoder, bytes: &[u8]) -> Vec<Packet> {
    bytes.iter().filter_map(|&b| d.feed(b)).collect()
}

#[test]
fn a_move_right_and_up() {
    let mut d = Decoder::new(0);
    assert_eq!(feed(&mut d, &[0x08, 5, 3]), vec![Packet { dx: 5, dy: -3, ..Packet::default() }]);
}

#[test]
fn negative_moves() {
    let mut d = Decoder::new(0);
    // x = -2, y = -256 (down 256 on screen)
    assert_eq!(feed(&mut d, &[0x38, 0xFE, 0x00]), vec![Packet { dx: -2, dy: 256, ..Packet::default() }]);
}

#[test]
fn buttons() {
    let mut d = Decoder::new(0);
    let p = feed(&mut d, &[0x0F, 0, 0]);
    assert_eq!(p, vec![Packet { left: true, right: true, middle: true, ..Packet::default() }]);
    let p = feed(&mut d, &[0x09, 0, 0]);
    assert!(p[0].left && !p[0].right && !p[0].middle);
}

#[test]
fn finds_its_way_after_a_lost_byte() {
    let mut d = Decoder::new(0);
    // The first packet lost its flags byte: 7 and 0 are dropped (no bit 3)
    // until a flags byte comes; the next good packet decodes.
    let got = feed(&mut d, &[7, 0, 0x08, 1, 1, 0x08, 2, 2]);
    assert_eq!(got.last(), Some(&Packet { dx: 2, dy: -2, ..Packet::default() }));
    assert!(got.len() <= 2);
}

#[test]
fn a_late_acknowledgement_is_skipped() {
    let mut d = Decoder::new(0);
    assert_eq!(feed(&mut d, &[0xFA, 0x38, 0x81, 0x81]), vec![Packet { dx: -127, dy: 127, ..Packet::default() }]);
}

#[test]
fn overflow_is_dropped() {
    let mut d = Decoder::new(0);
    assert!(feed(&mut d, &[0x48, 200, 0]).is_empty());
    assert!(feed(&mut d, &[0x88, 0, 200]).is_empty());
    assert_eq!(feed(&mut d, &[0x08, 1, 0]).len(), 1, "in step again after");
}

#[test]
fn wheel_packets_are_four_bytes() {
    let mut d = Decoder::new(3);
    // Down one click, then up two, with a move.
    let got = feed(&mut d, &[0x08, 0, 0, 0x01, 0x18, 0xFF, 2, 0xFE]);
    assert_eq!(got, vec![Packet { dz: 1, ..Packet::default() }, Packet { dx: -1, dy: -2, dz: -2, ..Packet::default() }]);
    // Buttons 4 and 5 in the high bits do not change the wheel.
    assert_eq!(feed(&mut d, &[0x08, 0, 0, 0x3F]), vec![Packet { dz: -1, ..Packet::default() }]);
}

#[test]
fn three_byte_packets_have_no_wheel() {
    let mut d = Decoder::new(0);
    assert_eq!(feed(&mut d, &[0x08, 1, 0, 0x08, 2, 0]).len(), 2);
    assert!(!d.has_wheel());
}

#[test]
fn a_wheel_decoder_finds_its_way_after_a_lost_byte() {
    let mut d = Decoder::new(3);
    let got = feed(&mut d, &[0, 0x01, 0x08, 3, 0, 0xFF]);
    assert_eq!(got, vec![Packet { dx: 3, dz: -1, ..Packet::default() }]);
}

#[test]
fn the_buttons_at_the_side() {
    let got = feed(&mut Decoder::new(4), &[0x0C, 0, 0, 0x1F, 0x08, 0, 0, 0x20]);
    assert_eq!(got, vec![Packet { middle: true, back: true, dz: -1, ..Packet::default() }, Packet { forward: true, ..Packet::default() }]);
    assert_eq!(got[0].buttons(), 0b01100);
}
