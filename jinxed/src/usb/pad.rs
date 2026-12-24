//! Gamepads and joysticks, as Linux programs know them: buttons and axes
//! by the numbers of Linux's input events, the events since, and what
//! `EVIOCG*` asks (`/dev/input/eventN`). The numbers a button or an axis
//! gets are the ones Linux gives, since games find a pad's layout by them.

use super::report::{Field, Layout};

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
const SYN_DROPPED: u16 = 3;

/// Bytes of a set of key numbers (up to 0x2FF), and of axis numbers.
const KEYS: usize = 96;
const AXES: usize = 64;
const HAT_X: u16 = 0x10;
const HAT_Y: u16 = 0x11;

/// Events kept for whoever reads them.
pub const KEPT: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Event {
    /// jinxed's ms.
    pub at: u64,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Axis {
    there: bool,
    value: i32,
    min: i32,
    max: i32,
    fuzz: i32,
    flat: i32,
}

const NO_AXIS: Axis = Axis { there: false, value: 0, min: 0, max: 0, fuzz: 0, flat: 0 };

/// Where an axis of a HID gamepad comes from: its field, which value of
/// it, and its number.
#[derive(Clone, Copy)]
struct From {
    field: u8,
    index: u16,
    code: u8,
}

/// What it is: Linux's `struct input_id`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Id {
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

pub struct Pad {
    pub used: bool,
    /// Tells it from the next one in its place.
    pub gen: u16,
    id: Id,
    name: [u8; 80],
    has: [u8; KEYS],
    down: [u8; KEYS],
    axes: [Axis; AXES],
    from: [From; 32],
    n_from: usize,
    events: [Event; KEPT],
    /// Events so far; the last `KEPT` of them are in `events`.
    pub count: u32,
    changed: bool,
}

/// The application a pad's fields are in.
pub fn is_pad(app: u32) -> bool {
    matches!(app, 0x1_0004 | 0x1_0005 | 0x1_0008)
}

/// Linux's number for button `usage` (1...) of a pad.
fn button(app: u32, usage: u32) -> Option<u16> {
    let n = u16::try_from(usage.checked_sub(1)?).ok()?;
    let code = match (app, n) {
        (0x1_0005, 0..=15) => 0x130 + n,
        (_, 0..=15) => 0x120 + n,
        _ => 0x2C0 + n - 16,
    };
    ((code as usize) < KEYS * 8).then_some(code)
}

/// Linux's number for a value of a pad that is no button.
fn axis(usage: u32) -> Option<u8> {
    Some(match usage {
        // X, Y, Z, Rx, Ry, Rz, slider, dial, wheel, in this order.
        0x1_0030..=0x1_0038 => (usage & 0xF) as u8,
        0x2_00BA => 7,
        0x2_00BB => 6,
        0x2_00C4 => 9,
        0x2_00C5 => 10,
        0x2_00C8 => 8,
        _ => return None,
    })
}

/// A hat's position (0 up, then clockwise; out of 0-7: let go) as x, y.
fn hat(p: i32) -> (i32, i32) {
    const AT: [(i32, i32); 8] = [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];
    usize::try_from(p).ok().and_then(|p| AT.get(p)).copied().unwrap_or((0, 0))
}

/// `struct input_event` of a 64-bit program, or of an i386 one (16 bytes).
pub fn event(e: &Event, ns: u64, short: bool) -> ([u8; 24], usize) {
    let mut b = [0u8; 24];
    let (s, us) = (ns / 1_000_000_000, ns / 1000 % 1_000_000);
    let at = if short {
        b[..4].copy_from_slice(&(s as u32).to_le_bytes());
        b[4..8].copy_from_slice(&(us as u32).to_le_bytes());
        8
    } else {
        b[..8].copy_from_slice(&s.to_le_bytes());
        b[8..16].copy_from_slice(&us.to_le_bytes());
        16
    };
    b[at..at + 2].copy_from_slice(&e.kind.to_le_bytes());
    b[at + 2..at + 4].copy_from_slice(&e.code.to_le_bytes());
    b[at + 4..at + 8].copy_from_slice(&e.value.to_le_bytes());
    (b, at + 8)
}

impl Pad {
    /// All zeros.
    pub const EMPTY: Pad = Pad {
        used: false,
        gen: 0,
        id: Id { vendor: 0, product: 0, version: 0 },
        name: [0; 80],
        has: [0; KEYS],
        down: [0; KEYS],
        axes: [NO_AXIS; AXES],
        from: [From { field: 0, index: 0, code: 0 }; 32],
        n_from: 0,
        events: [Event { at: 0, kind: 0, code: 0, value: 0 }; KEPT],
        count: 0,
        changed: false,
    };

    /// A new pad in this place (made in place: it is large).
    fn start(&mut self, id: Id) {
        (self.used, self.gen) = (true, self.gen.wrapping_add(1));
        (self.id, self.n_from, self.count, self.changed) = (id, 0, 0, false);
        self.rename(b"Gamepad");
        (self.has, self.down) = ([0; KEYS], [0; KEYS]);
        self.axes = [NO_AXIS; AXES];
    }

    /// What it calls itself: ASCII, at most 79 of it.
    pub fn rename(&mut self, name: &[u8]) {
        self.name = [0; 80];
        for (to, from) in self.name[..79].iter_mut().zip(name) {
            *to = if matches!(from, b' '..=b'~') { *from } else { b'?' };
        }
    }

    fn add_axis(&mut self, code: u8, min: i32, max: i32, fuzz: i32, flat: i32) {
        // At rest until its first report: the middle, or a trigger's 0.
        let value = 0.clamp(min.min(max), max.max(min));
        self.axes[code as usize % AXES] = Axis { there: true, value, min, max, fuzz, flat };
    }

    fn add_key(&mut self, code: u16) {
        self.has[code as usize / 8] |= 1 << (code % 8);
    }

    /// A HID gamepad, with what `l` says of its reports. False if nothing
    /// in it is a pad's.
    pub fn hid(&mut self, id: Id, l: &Layout) -> bool {
        self.start(id);
        for (k, f) in l.fields().iter().enumerate().filter(|(_, f)| f.input && is_pad(f.app)) {
            for i in 0..f.count.min(128) as u32 {
                let Some(u) = l.usage(f, i) else { continue };
                if u >> 16 == 9 {
                    if let Some(c) = button(f.app, u & 0xFFFF) {
                        self.add_key(c);
                    }
                    continue;
                }
                // The hat's two axes come from one value.
                let code = if u == 0x1_0039 { HAT_X as u8 } else { let Some(c) = axis(u) else { continue }; c };
                // Taken already (two sliders): the next one free.
                let Some(code) = (code..AXES as u8).find(|&c| !self.axes[c as usize].there) else { continue };
                if f.array || self.n_from == self.from.len() {
                    continue;
                }
                self.from[self.n_from] = From { field: k as u8, index: i as u16, code };
                self.n_from += 1;
                if u == 0x1_0039 {
                    self.add_axis(code, -1, 1, 0, 0);
                    self.add_axis((code + 1).min(AXES as u8 - 1), -1, 1, 0, 0);
                } else {
                    let span = f.max.saturating_sub(f.min);
                    self.add_axis(code, f.min, f.max, span >> 8, span >> 4);
                    // Sticks rest in the middle.
                    self.axes[code as usize].value = f.min.saturating_add(span / 2 + span % 2);
                }
            }
        }
        self.used = self.n_from > 0 || self.has != [0; KEYS];
        self.used
    }

    /// An Xbox 360 pad (wired: `xbox`).
    pub fn xbox_360(&mut self, id: Id) {
        self.start(id);
        for &(_, _, code) in &XBOX {
            self.add_key(code);
        }
        for code in [0, 1, 3, 4] {
            self.add_axis(code, -32768, 32767, 16, 128);
        }
        for code in [2, 5] {
            self.add_axis(code, 0, 255, 0, 0);
        }
        for code in [HAT_X, HAT_Y] {
            self.add_axis(code as u8, -1, 1, 0, 0);
        }
    }

    fn push(&mut self, at: u64, kind: u16, code: u16, value: i32) {
        self.events[self.count as usize % KEPT] = Event { at, kind, code, value };
        self.count = self.count.wrapping_add(1);
    }

    fn key(&mut self, now: u64, code: u16, down: bool) {
        let (byte, bit) = (code as usize / 8, 1 << (code % 8));
        if self.has.get(byte).is_some_and(|b| b & bit != 0) && (self.down[byte] & bit != 0) != down {
            self.down[byte] ^= bit;
            self.changed = true;
            self.push(now, EV_KEY, code, down as i32);
        }
    }

    fn axis(&mut self, now: u64, code: u16, v: i32) {
        let a = &mut self.axes[code as usize % AXES];
        if a.there && a.value != v {
            a.value = v;
            self.changed = true;
            self.push(now, EV_ABS, code, v);
        }
    }

    /// The end of a report: true if something changed.
    fn sync(&mut self, now: u64) -> bool {
        let changed = core::mem::take(&mut self.changed);
        if changed {
            self.push(now, EV_SYN, 0, 0);
        }
        changed
    }

    /// Report `id` of a HID gamepad, `data` after the id.
    pub fn report(&mut self, l: &Layout, id: u8, data: &[u8], now: u64) -> bool {
        let mine = |f: &&Field| f.input && f.id == id && is_pad(f.app);
        for f in l.fields().iter().filter(mine) {
            if f.array {
                // The buttons on now, by number: those not there went up.
                let mut on = [0u8; KEYS];
                for i in 0..f.count as u32 {
                    let Some(v) = f.value(data, i).filter(|v| (f.min..=f.max).contains(v)) else { continue };
                    let u = l.usage(f, v.wrapping_sub(f.min) as u32).filter(|u| u >> 16 == 9);
                    if let Some(c) = u.and_then(|u| button(f.app, u & 0xFFFF)) {
                        on[c as usize / 8] |= 1 << (c % 8);
                    }
                }
                let last = f.max.saturating_sub(f.min).clamp(0, 127) as u32;
                for c in (0..=last).filter_map(|i| l.usage(f, i).filter(|u| u >> 16 == 9)).filter_map(|u| button(f.app, u & 0xFFFF)) {
                    self.key(now, c, on[c as usize / 8] & 1 << (c % 8) != 0);
                }
                continue;
            }
            for i in 0..f.count.min(128) as u32 {
                let code = l.usage(f, i).filter(|u| u >> 16 == 9).and_then(|u| button(f.app, u & 0xFFFF));
                if let (Some(c), Some(v)) = (code, f.value(data, i)) {
                    self.key(now, c, v != 0);
                }
            }
        }
        for k in 0..self.n_from {
            let From { field, index, code } = self.from[k];
            let Some(f) = l.fields().get(field as usize).filter(mine) else { continue };
            let Some(v) = f.value(data, index as u32) else { continue };
            if self.axes[code as usize].min == -1 && l.usage(f, index as u32) == Some(0x1_0039) {
                // Eight directions, or four, over the hat's own numbers.
                let span = (f.max as i64 - f.min as i64 + 1).max(1);
                let p = (v as i64 - f.min as i64) * 8;
                let (x, y) = if (f.min..=f.max).contains(&v) { hat(p.div_euclid(span) as i32) } else { (0, 0) };
                self.axis(now, code as u16, x);
                self.axis(now, code as u16 + 1, y);
            } else {
                self.axis(now, code as u16, v);
            }
        }
        self.sync(now)
    }

    /// A report of a wired Xbox 360 pad.
    pub fn xbox_report(&mut self, r: &[u8], now: u64) -> bool {
        // Type 0, 20 bytes: others tell of the headset and the lights.
        if r.len() < 14 || r[0] != 0 || r[1] != 0x14 {
            return false;
        }
        for &(byte, bit, code) in &XBOX {
            self.key(now, code, r[byte] & bit != 0);
        }
        let dir = |less: u8, more: u8| (r[2] & more != 0) as i32 - (r[2] & less != 0) as i32;
        self.axis(now, HAT_X, dir(4, 8));
        self.axis(now, HAT_Y, dir(1, 2));
        self.axis(now, 2, r[4] as i32);
        self.axis(now, 5, r[5] as i32);
        let stick = |at: usize| i16::from_le_bytes([r[at], r[at + 1]]);
        self.axis(now, 0, stick(6) as i32);
        // Up is more in the report, less in Linux.
        self.axis(now, 1, !stick(8) as i32);
        self.axis(now, 3, stick(10) as i32);
        self.axis(now, 4, !stick(12) as i32);
        self.sync(now)
    }

    /// The event after `seen` of them, and how many were seen then. One
    /// that fell behind is told so, and goes on with the newest.
    pub fn next(&self, seen: u32) -> Option<(Event, u32)> {
        let behind = self.count.wrapping_sub(seen);
        if behind == 0 {
            return None;
        }
        if behind as usize > KEPT {
            let at = self.events[self.count.wrapping_sub(1) as usize % KEPT].at;
            return Some((Event { at, kind: EV_SYN, code: SYN_DROPPED, value: 0 }, self.count));
        }
        Some((self.events[seen as usize % KEPT], seen.wrapping_add(1)))
    }

    /// The answer to the reading ioctl `nr` of type 'E' in `out` (what fits
    /// of it): its length, or None for one that has none.
    pub fn answer(&self, nr: u8, out: &mut [u8]) -> Option<usize> {
        let mut put = |b: &[u8]| {
            let n = b.len().min(out.len());
            out[..n].copy_from_slice(&b[..n]);
            Some(n)
        };
        match nr {
            // The version of the interface, and who made it (on USB).
            0x01 => put(&0x01_0001u32.to_le_bytes()),
            0x02 => {
                let i = self.id;
                let mut b = [0u8; 8];
                for (k, v) in [3, i.vendor, i.product, i.version].into_iter().enumerate() {
                    b[2 * k..2 * k + 2].copy_from_slice(&v.to_le_bytes());
                }
                put(&b)
            }
            0x06 => put(&self.name[..self.name.iter().position(|&b| b == 0).unwrap_or(79) + 1]),
            // No properties.
            0x09 => put(&[0; 8]),
            0x18 => put(&self.down),
            // No lights, sounds or switches.
            0x19..=0x1B => put(&[0; 8]),
            0x20 => put(&[1 << EV_SYN | 1 << EV_KEY | 1 << EV_ABS, 0, 0, 0, 0, 0, 0, 0]),
            0x21 => put(&self.has),
            0x23 => {
                let mut b = [0u8; AXES / 8];
                for (i, _) in self.axes.iter().enumerate().filter(|(_, a)| a.there) {
                    b[i / 8] |= 1 << (i % 8);
                }
                put(&b)
            }
            0x22 | 0x24..=0x3F => put(&[0; 16]),
            0x40..=0x7F => {
                let a = self.axes[nr as usize - 0x40];
                let mut b = [0u8; 24];
                for (k, v) in [a.value, a.min, a.max, a.fuzz, a.flat, 0].into_iter().enumerate() {
                    b[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
                }
                put(&b)
            }
            // How many effects it plays at once: none.
            0x84 => put(&[0; 4]),
            _ => None,
        }
    }
}

/// The buttons of an Xbox 360 pad: their byte and bit in a report, and
/// Linux's number.
const XBOX: [(usize, u8, u16); 11] = [
    (2, 0x10, 0x13B), // start
    (2, 0x20, 0x13A), // back
    (2, 0x40, 0x13D), // left stick
    (2, 0x80, 0x13E), // right stick
    (3, 0x01, 0x136), // left bumper
    (3, 0x02, 0x137), // right bumper
    (3, 0x04, 0x13C), // the Xbox button
    (3, 0x10, 0x130), // A
    (3, 0x20, 0x131), // B
    (3, 0x40, 0x133), // X
    (3, 0x80, 0x134), // Y
];

#[cfg(test)]
mod tests;
