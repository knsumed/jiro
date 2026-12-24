use super::*;
use crate::keyboard::{Decoder, Key};
use crate::mouse::{Decoder as MouseDecoder, Packet};

/// The keys jinxed's PS/2 decoder makes of the reports, one after another.
fn typed(reports: &[[u8; 8]]) -> Vec<Key> {
    let mut d = Decoder::new();
    let mut keys = vec![];
    let mut prev = [0u8; 8];
    for r in reports {
        let mut bytes = vec![];
        super::keys(&prev, r, &mut |b| bytes.push(b));
        for b in bytes {
            keys.extend(d.feed(b));
        }
        prev = *r;
    }
    keys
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
fn a_held_key_is_not_typed_again_by_the_reports() {
    let r = [0, 0, A, 0, 0, 0, 0, 0];
    assert_eq!(typed(&[r, r, r]), [Key::Char('a')]);
    assert_eq!(held(&r), Some(A));
    assert_eq!(held(&[0x02, 0, 0x39, 0, 0, 0, 0, 0]), None);
}

#[test]
fn too_many_keys_changes_nothing() {
    assert_eq!(typed(&[[0, 0, 1, 1, 1, 1, 1, 1]]), []);
}

#[test]
fn mouse_reports_become_ps2_packets() {
    let mut d = MouseDecoder::new();
    let mut got = None;
    let (bytes, n) = mouse(&[1, 5, 0xFB], false);
    for &b in &bytes[..n] {
        got = got.or(d.feed(b));
    }
    // 0xFB: 5 up, which the decoder gives in screen terms.
    assert_eq!(got, Some(Packet { left: true, right: false, middle: false, dx: 5, dy: -5, dz: 0 }));
}

#[test]
fn the_wheel_of_a_usb_mouse() {
    let packets = |report: &[u8]| {
        let mut d = MouseDecoder::with_wheel(true);
        let (bytes, n) = mouse(report, true);
        bytes[..n].iter().filter_map(|&b| d.feed(b)).collect::<Vec<_>>()
    };
    // USB: +1 is up (away from the user); jinxed's dz is positive down.
    assert_eq!(packets(&[0, 0, 0, 1]), vec![Packet { dz: -1, ..Packet::default() }]);
    assert_eq!(packets(&[0, 0, 0, 0xFF]), vec![Packet { dz: 1, ..Packet::default() }]);
    assert_eq!(packets(&[0, 0, 0, 0x80]), vec![Packet { dz: 7, ..Packet::default() }], "clamped");
    // A 3-byte report: no wheel, still a 4-byte packet.
    assert_eq!(packets(&[2, 1, 1]), vec![Packet { dx: 1, dy: 1, right: true, ..Packet::default() }]);
}

#[test]
fn letting_go_of_everything_releases_shift() {
    // What jinxed sends when a keyboard stalls or is unplugged with shift down.
    assert_eq!(typed(&[[0x02, 0, A, 0, 0, 0, 0, 0], [0; 8], [0, 0, A, 0, 0, 0, 0, 0], [0; 8]]), [Key::Char('A'), Key::Char('a')]);
}
