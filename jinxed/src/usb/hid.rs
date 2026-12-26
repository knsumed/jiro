//! Input devices (HID: keyboards, mice, tablets, touch screens, gamepads;
//! and wired Xbox 360 pads). A device's report descriptor says what its
//! reports are (`report`), or it has none that can be read and speaks the
//! boot protocol. Reports become what the PS/2 devices give: set 1
//! scancodes and mouse packets, so the rest of jinxed is the same for all; a
//! gamepad's go to `pad`.

use super::pad::{self, Id, Pad};
use super::report::{Field, Layout, MAX_IDS};
use crate::mouse::gestures::{Contact, Taste, Touch, MAX as FINGERS};
use crate::mouse::Packet;

/// The report descriptors of the boot protocol (HID 1.11, appendix B), for
/// a keyboard or a mouse that does not give its own.
const BOOT_KEYBOARD: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01,
    0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0x95, 0x06,
    0x75, 0x08, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x05, 0x07, 0x19, 0x00, 0x2A, 0xFF, 0x00, 0x81, 0x00, 0xC0,
];
const BOOT_MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
    0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0,
];

/// Wacom's first USB tablet (PenPartner) is a mouse until told to say where
/// its pen is: its vendor and product, and what its report 2 is then.
pub const PEN_PARTNER: (u16, u16) = (0x056A, 0);
pub const PEN_PARTNER_REPORT: &[u8] = &[
    0x05, 0x0D, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02, 0x05, 0x01, 0x15, 0x00, 0x75, 0x10, 0x95, 0x01, 0x26, 0xB0, 0x13, 0x09, 0x30, 0x81, 0x02, 0x26,
    0xC4, 0x0E, 0x09, 0x31, 0x81, 0x02, 0x05, 0x0D, 0x25, 0x01, 0x75, 0x06, 0x81, 0x03, 0x75, 0x01, 0x09, 0x44, 0x81, 0x02, 0x81, 0x03, 0x15, 0x81,
    0x25, 0x7F, 0x75, 0x08, 0x09, 0x30, 0x81, 0x02, 0xC0,
];

/// Extended (E0) scancodes, in a byte with the others.
const E0: u16 = 0xE000;

/// Set 1 make code for usage `u` of the keyboard page; `E0 | c` for the
/// extended keys; 0 for keys jinxed has no use for.
fn scancode(u: u8) -> u16 {
    const LETTERS: [u8; 26] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, // a-m
        0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // n-z
    ];
    /// The keypad's / to its =, from usage 0x54.
    const KEYPAD: [u16; 20] = [
        E0 | 0x35, 0x37, 0x4A, 0x4E, E0 | 0x1C, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52, 0x53, 0x56, E0 | 0x5D, 0, 0,
    ];
    match u {
        0x04..=0x1D => LETTERS[(u - 0x04) as usize] as u16,
        0x1E..=0x27 => (u - 0x1E + 0x02) as u16, // 1-9, 0
        0x28 => 0x1C,                             // enter
        0x29 => 0x01,                             // escape
        0x2A => 0x0E,                             // backspace
        0x2B => 0x0F,                             // tab
        0x2C => 0x39,                             // space
        0x2D => 0x0C,                             // - _
        0x2E => 0x0D,                             // = +
        0x2F => 0x1A,                             // [ {
        0x30 => 0x1B,                             // ] }
        0x31 => 0x2B,                             // \ |
        0x32 => 0x2B,                             // # ~ (ISO, same key)
        0x33 => 0x27,                             // ; :
        0x34 => 0x28,                             // ' "
        0x35 => 0x29,                             // ` ~
        0x36 => 0x33,                             // , <
        0x37 => 0x34,                             // . >
        0x38 => 0x35,                             // / ?
        0x39 => CAPS,
        0x3A..=0x43 => (u - 0x3A + 0x3B) as u16, // F1-F10
        0x44 => 0x57,                             // F11
        0x45 => 0x58,                             // F12
        0x46 => E0 | 0x37,                        // print screen
        0x47 => 0x46,                             // scroll lock
        0x49 => E0 | 0x52,                        // insert
        0x4A => E0 | 0x47,                        // home
        0x4B => E0 | 0x49,                        // page up
        0x4C => E0 | 0x53,                        // delete
        0x4D => E0 | 0x4F,                        // end
        0x4E => E0 | 0x51,                        // page down
        0x4F => E0 | 0x4D,                        // right
        0x50 => E0 | 0x4B,                        // left
        0x51 => E0 | 0x50,                        // down
        0x52 => E0 | 0x48,                        // up
        0x53 => NUM,
        // 0x64: < > (ISO, by left Shift); 0x65: menu.
        0x54..=0x67 => KEYPAD[(u - 0x54) as usize],
        0x7F => E0 | 0x20, // mute
        0x80 => E0 | 0x30, // volume up
        0x81 => E0 | 0x2E, // volume down
        0xE0 => 0x1D,      // left ctrl, shift, alt, super; then right
        0xE1 => 0x2A,
        0xE2 => 0x38,
        0xE3 => E0 | 0x5B,
        0xE4 => E0 | 0x1D,
        0xE5 => 0x36,
        0xE6 => E0 | 0x38,
        0xE7 => E0 | 0x5C,
        _ => 0,
    }
}

const CAPS: u16 = 0x3A;
const NUM: u16 = 0x45;

/// The same for usage `u` of the consumer page: the media keys, with the
/// scancodes PS/2 keyboards give them.
fn media(u: u16) -> u16 {
    match u {
        0x6F => E0 | 0x06,  // brighter
        0x70 => E0 | 0x05,  // darker
        0xB5 => E0 | 0x19,  // next
        0xB6 => E0 | 0x10,  // previous
        0xB7 => E0 | 0x24,  // stop
        0xB0 | 0xB1 | 0xCD => E0 | 0x22, // play, pause, both
        0xE2 => E0 | 0x20,  // mute
        0xE9 => E0 | 0x30,  // volume up
        0xEA => E0 | 0x2E,  // volume down
        0x18A => E0 | 0x6C, // mail
        0x192 => E0 | 0x21, // calculator
        0x221 => E0 | 0x65, // search
        0x223 => E0 | 0x32, // home page
        0x224 => E0 | 0x6A, // back
        0x225 => E0 | 0x69, // forward
        0x227 => E0 | 0x67, // reload
        _ => 0,
    }
}

/// Keys down, one bit each by scancode: the plain ones, then the extended.
type Keys = [u64; 4];

fn bit(code: u16) -> (usize, u64) {
    let i = (code & 0x7F) as usize | if code & E0 != 0 { 0x80 } else { 0 };
    (i / 64, 1 << (i % 64))
}

fn all(k: Keys) -> impl Iterator<Item = u16> {
    (0..256u16).filter(move |&i| k[i as usize / 64] & 1 << (i % 64) != 0).map(|i| i & 0x7F | if i >= 0x80 { E0 } else { 0 })
}

/// Shift, Ctrl, Alt and Super, either side.
fn is_modifier(code: u16) -> bool {
    (0xE0..=0xE7).any(|u| scancode(u) == code)
}

/// Bytes to send for `code` going down (make) or up (break).
fn push_code(code: u16, down: bool, out: &mut impl FnMut(Out)) {
    if code & E0 != 0 {
        out(Out::Key(0xE0));
    }
    out(Out::Key(code as u8 | if down { 0 } else { 0x80 }));
}

/// What a report came to: bytes for the keyboard queue, packets for the
/// pointer's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out {
    Key(u8),
    Pointer(Packet),
}

/// The three lights of a keyboard, as PS/2 numbers them.
pub const SCROLL_LOCK: u8 = 1;
pub const NUM_LOCK: u8 = 2;
pub const CAPS_LOCK: u8 = 4;

/// What an interface says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A boot keyboard or mouse; else what its report descriptor says.
    Keyboard,
    Mouse,
    Other,
    /// A wired Xbox 360 pad: no HID, its own reports.
    Xbox,
}

/// One input interface of a device: its interrupt IN endpoint (number,
/// packet size, interval), and how long its report descriptor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub kind: Kind,
    /// It speaks the boot protocol too, and must be told which.
    pub boot: bool,
    pub number: u8,
    pub endpoint: (u8, u32, u8),
    pub desc_len: u16,
    /// The HID version it says it follows.
    pub version: u16,
}

/// Input interfaces jinxed takes of one device: a keyboard's media keys, a
/// receiver's keyboard and mouse are apart.
pub const MAX_INTERFACES: usize = 4;

/// The input interfaces in configuration descriptor `desc`, each with its
/// first setting's endpoint; those without one are left out.
pub fn interfaces(desc: &[u8]) -> [Option<Interface>; MAX_INTERFACES] {
    let mut all = [None; MAX_INTERFACES];
    let mut n = 0;
    // The one being read: its kind, number and descriptor's length.
    let mut open: Option<Interface> = None;
    let mut at = 0;
    while let Some(d) = desc.get(at..).filter(|d| d.len() >= 2 && d[0] >= 2 && d.len() >= d[0] as usize) {
        let d = &d[..d[0] as usize];
        at += d.len();
        match d[1] {
            4 => {
                let kind = match d {
                    [_, _, _, 0, _, 3, 1, 1, ..] => Some(Kind::Keyboard),
                    [_, _, _, 0, _, 3, 1, 2, ..] => Some(Kind::Mouse),
                    [_, _, _, 0, _, 3, ..] => Some(Kind::Other),
                    [_, _, _, 0, _, 0xFF, 0x5D, 1, ..] => Some(Kind::Xbox),
                    _ => None,
                };
                let boot = d.len() > 6 && d[6] == 1;
                open = kind.map(|kind| Interface { kind, boot, number: d[2], endpoint: (0, 0, 0), desc_len: 0, version: 0 });
            }
            // The HID descriptor: the first of those it lists is the report's.
            0x21 if d.len() >= 9 && d[6] == 0x22 => {
                if let Some(i) = open.as_mut() {
                    i.desc_len = u16::from_le_bytes([d[7], d[8]]);
                    i.version = u16::from_le_bytes([d[2], d[3]]);
                }
            }
            5 if d.len() >= 7 && d[2] & 0x80 != 0 && d[2] & 0xF != 0 && d[3] & 3 == 3 && n < MAX_INTERFACES => {
                if let Some(mut i) = open.take() {
                    i.endpoint = (d[2] & 0xF, u16::from_le_bytes([d[4], d[5]]) as u32 & 0x7FF, d[6]);
                    if (1..=1024).contains(&i.endpoint.1) {
                        all[n] = Some(i);
                        n += 1;
                    }
                }
            }
            _ => {}
        }
    }
    all
}

/// Key repeat, as a PS/2 keyboard does it.
const REPEAT_AFTER: u64 = 500;
const REPEAT_EVERY: u64 = 33;

/// The fingers of one moment, which a device may tell of in several
/// reports, one after another.
struct Frame {
    fingers: [Contact; FINGERS],
    n: usize,
    /// Fingers it said there are, and those that came, lifted ones too.
    said: u32,
    came: u32,
    /// The device's own clock, and jinxed's, at the last whole one.
    clock: u32,
    now: u64,
}

/// One interface jinxed listens to. All zeros when new.
pub struct Input {
    layout: Layout,
    pub keys: bool,
    pub pointer: bool,
    /// It is a touchpad that says where its fingers are.
    pub touchpad: bool,
    /// The part of it that tells of several fingers: `PAD`, `TOUCH` or 0.
    fingers: u32,
    /// Its fingers say themselves if they are none.
    sure: bool,
    frame: Frame,
    touch: Touch,
    xbox: bool,
    /// The keys down, and the pointer's buttons, of each report id: a
    /// device may split them over several.
    down: [Keys; MAX_IDS],
    buttons: [u8; MAX_IDS],
    /// The last key pressed, and when it next repeats.
    held: Option<(u16, u64)>,
}

/// The parts of a device whose X and Y move the pointer: a mouse, a
/// pointer, a digitizer, a pen, a touch screen. A touchpad's fingers are
/// not places on the screen: those have a mouse part too.
fn is_pointer(app: u32) -> bool {
    matches!(app, 0x1_0001 | 0x1_0002 | 0xD_0001 | 0xD_0002 | TOUCH)
}

const TOUCH: u32 = 0xD_0004;
const PAD: u32 = 0xD_0005;
const CONFIDENCE: u32 = 0xD_0047;
const WIDTH: u32 = 0xD_0048;
const HEIGHT: u32 = 0xD_0049;
const CONTACT: u32 = 0xD_0051;
const MODE: u32 = 0xD_0052;
const COUNT: u32 = 0xD_0054;
const MOST: u32 = 0xD_0055;
const CLOCK: u32 = 0xD_0056;
const SURFACE_ON: u32 = 0xD_0057;
const BUTTONS_ON: u32 = 0xD_0058;
/// Wider than this, in hundredths of a mm, is no finger.
const PALM: i32 = 2500;
/// What a pad or a screen that does not say its size is taken for.
const PAD_SIZE: (i32, i32) = (10000, 6000);
const SCREEN_SIZE: (i32, i32) = (30000, 17000);

const X: u32 = 0x1_0030;
const Y: u32 = 0x1_0031;
const WHEEL: u32 = 0x1_0038;
const PAN: u32 = 0xC_0238;
const IN_RANGE: u32 = 0xD_0032;
const PRESSURE: u32 = 0xD_0030;
const TIP: u32 = 0xD_0042;
const BARREL: u32 = 0xD_0044;

impl Default for Input {
    fn default() -> Self {
        Self::new()
    }
}

impl Input {
    pub const fn new() -> Input {
        Input {
            layout: Layout::new(),
            keys: false,
            pointer: false,
            touchpad: false,
            fingers: 0,
            sure: false,
            frame: Frame { fingers: [Contact { id: 0, x: 0, y: 0, palm: false }; FINGERS], n: 0, said: 0, came: 0, clock: 0, now: 0 },
            touch: Touch::new(),
            xbox: false,
            down: [[0; 4]; MAX_IDS],
            buttons: [0; MAX_IDS],
            held: None,
        }
    }

    /// An interface of kind `kind` with report descriptor `desc` (empty:
    /// it gave none), in place. A gamepad takes `pad`. False if jinxed has no
    /// use for it.
    pub fn start(&mut self, kind: Kind, desc: &[u8], pad: Option<&mut Pad>, id: Id) -> bool {
        (self.down, self.buttons, self.held) = ([[0; 4]; MAX_IDS], [0; MAX_IDS], None);
        (self.keys, self.pointer, self.xbox) = (false, false, kind == Kind::Xbox);
        (self.touchpad, self.fingers, self.sure, self.touch) = (false, 0, false, Touch::new());
        (self.frame.n, self.frame.said, self.frame.came) = (0, 0, 0);
        if self.xbox {
            return pad.map(|p| p.xbox_360(id)).is_some();
        }
        if !self.layout.read(desc) {
            self.layout.read(match kind {
                Kind::Keyboard => BOOT_KEYBOARD,
                Kind::Mouse => BOOT_MOUSE,
                _ => return false,
            });
        }
        let l = &self.layout;
        for f in l.fields() {
            // A screen that knows one finger only is as a tablet is.
            let several = f.part > 1 && f.input || l.index(f, MOST).is_some();
            if f.app == PAD && l.index(f, X).is_some() || f.app == TOUCH && several && self.fingers == 0 {
                self.fingers = f.app;
            }
        }
        self.touchpad = self.fingers == PAD;
        self.pointer = self.fingers != 0;
        self.sure = l.fields().iter().any(|f| f.app == self.fingers && l.index(f, CONFIDENCE).is_some());
        for f in l.fields().iter().filter(|f| f.input) {
            self.pointer |= is_pointer(f.app) && l.index(f, X).is_some();
            self.keys |= !pad::is_pad(f.app) && l.usage(f, 0).is_some_and(|u| u >> 16 == 7 || u >> 16 == 0xC && (f.array || f.bits == 1));
        }
        let is_pad = pad.is_some_and(|p| l.fields().iter().any(|f| f.input && pad::is_pad(f.app)) && p.hid(id, l));
        self.keys || self.pointer || is_pad
    }

    /// Bytes of its longest report: what to listen for.
    pub fn longest(&self) -> usize {
        if self.xbox { 32 } else { self.layout.longest(true) }
    }

    /// A report came, at `now` ms. True if the gamepad changed.
    pub fn report(&mut self, report: &[u8], now: u64, pad: Option<&mut Pad>, out: &mut impl FnMut(Out)) -> bool {
        if self.xbox {
            return pad.is_some_and(|p| p.xbox_report(report, now));
        }
        let Some((id, data)) = self.layout.split(report) else { return false };
        let Some(place) = self.layout.place(id) else { return false };
        if self.keys {
            if let Some(keys) = self.keys_down(id, data) {
                self.change(place, keys, now, out);
            }
        }
        if self.fingers != 0 {
            self.touched(id, data, now, out);
        }
        if self.pointer {
            if let Some(p) = self.packet(place, id, data) {
                out(Out::Pointer(p));
            }
        }
        pad.is_some_and(|p| p.report(&self.layout, id, data, now))
    }

    /// The keys down in report `id`: None if it says too many are for it
    /// to tell which.
    fn keys_down(&self, id: u8, data: &[u8]) -> Option<Keys> {
        let mut keys = [0; 4];
        let mut add = |u: u32| {
            let code = match u >> 16 {
                7 => scancode(u8::try_from(u & 0xFFFF).unwrap_or(0)),
                0xC => media(u as u16),
                _ => 0,
            };
            if code != 0 {
                let (word, bit) = bit(code);
                keys[word] |= bit;
            }
        };
        for f in self.mine(id).filter(|f| !pad::is_pad(f.app) && (f.array || f.bits == 1)) {
            for i in 0..f.count as u32 {
                let Some(v) = f.value(data, i) else { break };
                if f.array {
                    let Some(u) = (f.min..=f.max).contains(&v).then(|| self.layout.usage(f, v.wrapping_sub(f.min) as u32)).flatten() else { continue };
                    if u == 0x7_0001 {
                        return None;
                    }
                    add(u);
                } else if v != 0 {
                    self.layout.usage(f, i).into_iter().for_each(&mut add);
                }
            }
        }
        Some(keys)
    }

    fn mine(&self, id: u8) -> impl Iterator<Item = &Field> {
        self.layout.fields().iter().filter(move |f| f.input && f.id == id)
    }

    /// Scancodes from the keys that were down to `keys`: releases first,
    /// and a modifier before the keys it changes.
    fn change(&mut self, place: usize, keys: Keys, now: u64, out: &mut impl FnMut(Out)) {
        let old = core::mem::replace(&mut self.down[place], keys);
        if old == keys {
            return;
        }
        let gone: Keys = core::array::from_fn(|i| old[i] & !keys[i]);
        let new: Keys = core::array::from_fn(|i| keys[i] & !old[i]);
        for down in [false, true] {
            for modifier in [true, false] {
                all(if down { new } else { gone }).filter(|&c| is_modifier(c) == modifier).for_each(|c| push_code(c, down, out));
            }
        }
        // PS/2 keyboards repeat by themselves; the last key pressed does.
        if let Some(c) = all(new).filter(|&c| !is_modifier(c) && c != CAPS && c != NUM).last() {
            self.held = Some((c, now + REPEAT_AFTER));
        } else if self.held.is_some_and(|(c, _)| keys[bit(c).0] & bit(c).1 == 0 && gone[bit(c).0] & bit(c).1 != 0) {
            self.held = None;
        }
    }

    /// The key held down, again if it is time, and what a finger comes to
    /// that does nothing: true if any was sent.
    pub fn repeat(&mut self, now: u64, out: &mut impl FnMut(Out)) -> bool {
        if self.fingers != 0 && self.touch.tick(now, &mut |p| out(Out::Pointer(p))) {
            return true;
        }
        match self.held {
            Some((c, at)) if now >= at => {
                push_code(c, true, out);
                self.held = Some((c, now + REPEAT_EVERY));
                true
            }
            _ => false,
        }
    }

    /// Lets go of every key and button: it stalled, or was taken out.
    pub fn release(&mut self, now: u64, out: &mut impl FnMut(Out)) {
        for place in 0..MAX_IDS {
            self.change(place, [0; 4], now, out);
        }
        self.held = None;
        if self.fingers != 0 {
            self.touch.release(&mut |p| out(Out::Pointer(p)));
            (self.frame.n, self.frame.said, self.frame.came) = (0, 0, 0);
        }
        if core::mem::replace(&mut self.buttons, [0; MAX_IDS]) != [0; MAX_IDS] {
            out(Out::Pointer(Packet::default()));
        }
    }

    /// What report `id` says of the fingers, if it does.
    fn touched(&mut self, id: u8, data: &[u8], now: u64, out: &mut impl FnMut(Out)) {
        let app = self.fingers;
        let l = &self.layout;
        let mine = || self.layout.fields().iter().filter(move |f| f.input && f.id == id && f.app == app);
        let find = |u: u32| mine().find_map(|f| l.index(f, u).and_then(|i| f.value(data, i)));
        let Some((fx, fy)) = mine().find(|f| l.index(f, X).is_some()).zip(mine().find(|f| l.index(f, Y).is_some())) else { return };
        let or = |size: u16, other: i32| if size == 0 { other } else { size as i32 };
        let usual = if app == PAD { PAD_SIZE } else { SCREEN_SIZE };
        let size = (or(fx.size, usual.0), or(fy.size, usual.1));

        let clock = find(CLOCK).map(|v| v as u32);
        let count = find(COUNT).map(|v| v.max(0) as u32);
        let frame = &mut self.frame;
        // Only the first report of a moment says how many there are; one
        // cut short is over when the clock goes on.
        let more = count == Some(0) && frame.came < frame.said && clock.is_none_or(|c| c == frame.clock);
        let dt = match clock.map(|c| c.wrapping_sub(frame.clock) & 0xFFFF) {
            Some(dt) if dt != 0 => dt,
            _ => (now.saturating_sub(frame.now) * 10).min(1000) as u32,
        };
        if !more {
            (frame.n, frame.came, frame.said) = (0, 0, count.unwrap_or(0));
        }
        // The fields of one finger are one after another.
        let mut part = None;
        for f in mine().filter(|f| f.part != 0 || count.is_none()) {
            if part == Some(f.part) || count.is_some() && frame.came >= frame.said {
                continue;
            }
            part = Some(f.part);
            let of = |u: u32| mine().filter(|g| g.part == f.part).find_map(|g| l.index(g, u).and_then(|i| g.value(data, i)).map(|v| (g, v)));
            let (Some((fx, x)), Some((fy, y))) = (of(X), of(Y)) else { continue };
            frame.came += 1;
            // It says so when a finger is lifted, too.
            if of(TIP).is_some_and(|(_, v)| v == 0) || frame.n == FINGERS {
                continue;
            }
            let wide = [WIDTH, HEIGHT].into_iter().filter_map(&of).map(|(f, v)| (f.scaled(v) as i64 * f.size as i64 / 0xFFFF) as i32).max();
            frame.fingers[frame.n] = Contact {
                id: of(CONTACT).map_or(f.part as u32, |(_, v)| v as u32),
                x: (fx.scaled(x) as i64 * size.0 as i64 / 0xFFFF) as i32,
                y: (fy.scaled(y) as i64 * size.1 as i64 / 0xFFFF) as i32,
                palm: if self.sure { of(CONFIDENCE).is_some_and(|(_, v)| v == 0) } else { wide.is_some_and(|w| w > PALM) },
            };
            frame.n += 1;
        }
        // A finger too many for one report is in the next.
        let whole = frame.came >= frame.said || part.is_none();
        frame.clock = clock.unwrap_or(0);
        if !whole {
            return;
        }
        frame.now = now;
        let fingers = &frame.fingers[..frame.n];
        let out = &mut |p| out(Out::Pointer(p));
        if app == PAD {
            let buttons = (0..3).fold(0, |b, n| b | (find(0x9_0001 + n).is_some_and(|v| v != 0) as u8) << n);
            self.touch.pad((fingers, size), buttons, now, dt, Taste::now(), out);
        } else {
            self.touch.screen(fingers, size, now, out);
        }
    }

    /// The `n`-th report (from 0) that makes a touchpad tell of its fingers,
    /// not be a mouse, and a screen tell of all of them: as `lights`.
    pub fn modes(&self, n: usize) -> Option<(u8, [u8; 8], usize)> {
        let l = &self.layout;
        // Input mode 3 is a touchpad's, 2 a screen's.
        let modes = [(MODE, if self.touchpad { 3 } else { 2 }), (SURFACE_ON, 1), (BUTTONS_ON, 1)];
        let set = |f: &Field| modes.iter().any(|&(u, _)| l.index(f, u).is_some());
        let features = || l.fields().iter().filter(|f| f.feature);
        let first = |f: &&Field| set(f) && features().find(|g| g.id == f.id && set(g)).is_some_and(|g| core::ptr::eq(g, *f));
        let id = features().filter(first).nth(n).filter(|_| self.fingers != 0)?;
        self.to_device(id, |u| modes.iter().find(|m| m.0 == u).map(|m| m.1))
    }

    /// The report field `f` is in, for the device: each usage in it that
    /// `value` gives one has it, the rest 0.
    fn to_device(&self, f: &Field, value: impl Fn(u32) -> Option<u32>) -> Option<(u8, [u8; 8], usize)> {
        let l = &self.layout;
        let mut b = [0u8; 8];
        let (len, start) = (l.len_of(f), l.has_ids() as usize);
        if len > b.len() {
            return None;
        }
        b[0] = f.id;
        for g in l.fields().iter().filter(|g| !g.input && g.feature == f.feature && g.id == f.id) {
            for i in 0..g.count.min(64) as u32 {
                if let Some(v) = l.usage(g, i).and_then(&value) {
                    g.put(&mut b[start..], i, v);
                }
            }
        }
        Some((f.id, b, len))
    }

    /// What report `id` says of the pointer, if it does.
    fn packet(&mut self, place: usize, id: u8, data: &[u8]) -> Option<Packet> {
        let l = &self.layout;
        // The first field with usage `u`: of a touch screen's fingers, the
        // first.
        let find = |u: u32| {
            self.mine(id).filter(|f| is_pointer(f.app) && f.app != self.fingers).find_map(|f| l.index(f, u).and_then(|i| f.value(data, i)).map(|v| (f, v)))
        };
        let on = |u: u32| find(u).map(|(_, v)| v != 0);
        // A pen that only says how hard it is pressed touches from a fifth on.
        let pressed = || find(PRESSURE).map(|(f, v)| f.scaled(v) > 0xFFFF / 5);
        let (tip, range) = (on(TIP).or_else(pressed), on(IN_RANGE));
        let mut buttons = 0u8;
        let mut any = tip.is_some();
        for n in 0..5 {
            if let Some(v) = on(0x9_0001 + n) {
                any = true;
                buttons |= (v as u8) << n;
            }
        }
        buttons |= (tip == Some(true)) as u8 | (on(BARREL) == Some(true)) as u8 * 2;
        let (x, y, wheel, pan) = (find(X), find(Y), find(WHEEL), find(PAN));
        if !any && x.is_none() && y.is_none() && wheel.is_none() && pan.is_none() {
            return None;
        }
        let small = |v: Option<(&Field, i32)>| v.map_or(0, |(_, v)| v.clamp(-127, 127) as i8);
        // USB's wheel is positive away from the user, jinxed's towards.
        let mut p = Packet { dz: -small(wheel), dh: small(pan), ..Packet::default() };
        match (x, y) {
            (Some((fx, x)), Some((fy, y))) if !fx.relative && !fy.relative => {
                // Where a finger or a pen that is not there would be is not
                // a place.
                let touch = fx.app == TOUCH;
                if tip == Some(true) || !touch && range != Some(false) {
                    p.at = Some((fx.scaled(x), fy.scaled(y)));
                }
            }
            _ => {
                let far = |v: Option<(&Field, i32)>| v.filter(|(f, _)| f.relative).map_or(0, |(_, v)| v.clamp(-0x7FFF, 0x7FFF) as i16);
                (p.dx, p.dy) = (far(x), far(y));
            }
        }
        if any {
            self.buttons[place] = buttons;
        }
        p.set_buttons(self.buttons.iter().fold(0, |a, b| a | b));
        Some(p)
    }

    /// The report that puts the lights of a keyboard to `on`
    /// (`CAPS_LOCK`...): its id, the bytes (the id first if it has one),
    /// and how many. None if it has none, or one of more than 8 bytes.
    pub fn lights(&self, on: u8) -> Option<(u8, [u8; 8], usize)> {
        const LIGHTS: [(u32, u8); 3] = [(0x8_0001, NUM_LOCK), (0x8_0002, CAPS_LOCK), (0x8_0003, SCROLL_LOCK)];
        let l = &self.layout;
        let lights = l.fields().iter().filter(|f| !f.input && !f.feature);
        let f = lights.filter(|_| self.keys).find(|f| LIGHTS.iter().any(|&(u, _)| l.index(f, u).is_some()))?;
        self.to_device(f, |u| LIGHTS.iter().find(|l| l.0 == u).map(|l| (on & l.1 != 0) as u32))
    }
}

#[cfg(test)]
pub(crate) mod tests;
