use super::*;

fn feed(d: &mut Decoder, bytes: &[u8]) -> Vec<Packet> {
    bytes.iter().filter_map(|&b| d.feed(b)).collect()
}

#[test]
fn a_move_right_and_up() {
    let mut d = Decoder::new();
    assert_eq!(feed(&mut d, &[0x08, 5, 3]), vec![Packet { dx: 5, dy: -3, ..Packet::default() }]);
}

#[test]
fn negative_moves() {
    let mut d = Decoder::new();
    // x = -2, y = -256 (down 256 on screen)
    assert_eq!(feed(&mut d, &[0x38, 0xFE, 0x00]), vec![Packet { dx: -2, dy: 256, ..Packet::default() }]);
}

#[test]
fn buttons() {
    let mut d = Decoder::new();
    let p = feed(&mut d, &[0x0F, 0, 0]);
    assert_eq!(p, vec![Packet { left: true, right: true, middle: true, ..Packet::default() }]);
    let p = feed(&mut d, &[0x09, 0, 0]);
    assert!(p[0].left && !p[0].right && !p[0].middle);
}

#[test]
fn finds_its_way_after_a_lost_byte() {
    let mut d = Decoder::new();
    // The first packet lost its flags byte: 7 and 0 are dropped (no bit 3)
    // until a flags byte comes; the next good packet decodes.
    let got = feed(&mut d, &[7, 0, 0x08, 1, 1, 0x08, 2, 2]);
    assert_eq!(got.last(), Some(&Packet { dx: 2, dy: -2, ..Packet::default() }));
    assert!(got.len() <= 2);
}

#[test]
fn a_late_acknowledgement_is_skipped() {
    let mut d = Decoder::new();
    assert_eq!(feed(&mut d, &[0xFA, 0x38, 0x81, 0x81]), vec![Packet { dx: -127, dy: 127, ..Packet::default() }]);
}

#[test]
fn overflow_is_dropped() {
    let mut d = Decoder::new();
    assert!(feed(&mut d, &[0x48, 200, 0]).is_empty());
    assert!(feed(&mut d, &[0x88, 0, 200]).is_empty());
    assert_eq!(feed(&mut d, &[0x08, 1, 0]).len(), 1, "in step again after");
}
