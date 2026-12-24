//! What virtio keyboards, mice and tablets say (virtio 1.2, 5.8): Linux's
//! input events, turned into what jinxed's other devices give.

use crate::mouse::Packet;
use crate::usb::hid::{Out, CAPS_LOCK, NUM_LOCK, SCROLL_LOCK};
use crate::wl::keys;

pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;
pub const EV_LED: u16 = 0x11;
const BTN_LEFT: u16 = 0x110;
const BTN_TOUCH: u16 = 0x14A;
const REL_WHEEL: u16 = 8;
const REL_HWHEEL: u16 = 6;

/// An event: its type, code and value.
pub type Event = (u16, u16, i32);

pub fn event(b: &[u8; 8]) -> Event {
    (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]), i32::from_le_bytes([b[4], b[5], b[6], b[7]]))
}

pub fn bytes((kind, code, value): Event) -> [u8; 8] {
    let ([a, b], [c, d], [e, f, g, h]) = (kind.to_le_bytes(), code.to_le_bytes(), value.to_le_bytes());
    [a, b, c, d, e, f, g, h]
}

/// The events that show `on` (`hid::CAPS_LOCK`...), and their end.
pub fn lights(on: u8) -> [Event; 4] {
    let led = |code, bit| (EV_LED, code, (on & bit != 0) as i32);
    [led(0, NUM_LOCK), led(1, CAPS_LOCK), led(2, SCROLL_LOCK), (0, 0, 0)]
}

/// One device's events so far.
#[derive(Clone, Copy)]
pub struct Input {
    /// What its X and Y go from and to.
    pub range: [(i32, i32); 2],
    /// The buttons down, and what moved since the last packet.
    packet: Packet,
    place: [i32; 2],
    any: bool,
}

impl Input {
    pub const EMPTY: Input = Input { range: [(0, 0); 2], packet: Packet::NOTHING, place: [0; 2], any: false };

    pub fn feed(&mut self, (kind, code, value): Event, out: &mut impl FnMut(Out)) {
        let p = &mut self.packet;
        let add = |a: i16| a.saturating_add(value.clamp(-0x7FFF, 0x7FFF) as i16);
        let turn = |a: i8, v: i32| a.saturating_add(v.clamp(-0x7F, 0x7F) as i8);
        match (kind, code) {
            (EV_KEY, BTN_TOUCH) => p.left = value != 0,
            (EV_KEY, BTN_LEFT..=0x114) => {
                let bit = 1 << (code - BTN_LEFT);
                p.set_buttons(if value != 0 { p.buttons() | bit } else { p.buttons() & !bit });
            }
            // 2: held down, again.
            (EV_KEY, _) => {
                if let Some((e0, sc)) = keys::scancode(code as u32) {
                    if e0 {
                        out(Out::Key(0xE0));
                    }
                    out(Out::Key(if value == 0 { sc | 0x80 } else { sc }));
                }
                return;
            }
            (EV_REL, 0) => p.dx = add(p.dx),
            (EV_REL, 1) => p.dy = add(p.dy),
            // Up is more.
            (EV_REL, REL_WHEEL) => p.dz = turn(p.dz, value.saturating_neg()),
            (EV_REL, REL_HWHEEL) => p.dh = turn(p.dh, value),
            (EV_ABS, 0 | 1) => {
                let (min, max) = self.range[code as usize];
                if max <= min {
                    return;
                }
                let span = max as i64 - min as i64;
                self.place[code as usize] = ((value.clamp(min, max) as i64 - min as i64) * 0xFFFF / span) as i32;
                p.at = Some((self.place[0] as u16, self.place[1] as u16));
            }
            // The end of a change.
            (0, 0) if self.any => {
                self.any = false;
                let mut next = Packet::NOTHING;
                next.set_buttons(p.buttons());
                out(Out::Pointer(core::mem::replace(p, next)));
                return;
            }
            _ => return,
        }
        self.any = true;
    }
}

#[cfg(test)]
mod tests;
